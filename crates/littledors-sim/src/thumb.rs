use littledors_runtime::Loaded;

const API: u32 = 0xffff_0000;
const DISPATCH: u32 = API + 9;
const RETURN: u32 = API + 13;

#[derive(Debug, PartialEq, Eq)]
pub enum Fault {
    Address,
    Instruction(u16),
    Timeout,
    Stack,
}

pub struct Cpu<'a> {
    memory: &'a mut [u8],
    image: Loaded,
    code_bytes: usize,
    registers: [u32; 16],
    negative: bool,
    zero: bool,
    carry: bool,
}

impl<'a> Cpu<'a> {
    pub fn invoke(
        memory: &'a mut [u8],
        image: Loaded,
        code_bytes: usize,
        context: u32,
        operation: u32,
        argument: u32,
        mut dispatch: impl FnMut(u32, u32, &[u8]) -> i32,
    ) -> Result<i32, Fault> {
        let mut cpu = Self {
            memory,
            image,
            code_bytes,
            registers: [0; 16],
            negative: false,
            zero: false,
            carry: false,
        };
        cpu.registers[..4].copy_from_slice(&[API, context, operation, argument]);
        cpu.registers[13] = image.stack_top;
        cpu.registers[14] = RETURN;
        cpu.registers[15] = image.entry & !1;
        let mut lowest_sp = image.stack_top;
        for step in 1..=100_000 {
            let pc = cpu.registers[15];
            let opcode = cpu.instruction(pc)?;
            crate::trace::emit(format_args!("insn {context:08x} {pc:08x} {opcode:04x}"));
            cpu.registers[15] = pc + 2;
            let target = cpu.step(pc, opcode)?;
            let sp = cpu.registers[13];
            lowest_sp = lowest_sp.min(sp);
            if sp > image.stack_top
                || sp < image.stack_bottom + littledors_runtime::STACK_GUARD_BYTES as u32
            {
                return Err(Fault::Stack);
            }
            if let Some(target) = target {
                match target {
                    RETURN => {
                        if sp != image.stack_top {
                            return Err(Fault::Stack);
                        }
                        crate::trace::emit(format_args!(
                            "exit {context:08x} {operation} ticks={step} stack={}",
                            image.stack_top - lowest_sp
                        ));
                        return Ok(cpu.registers[0] as i32);
                    }
                    DISPATCH => {
                        let stack = cpu.registers[13];
                        if stack & 7 != 0
                            || cpu.read_word(stack)? != 0
                            || cpu.read_word(stack + 4)? != 0
                        {
                            return Err(Fault::Address);
                        }
                        let [context, operation, address, length] =
                            cpu.registers[..4].try_into().unwrap();
                        let input = cpu.slice(address, length as usize)?;
                        if !image.allows_buffer(address as usize, length as usize, false) {
                            return Err(Fault::Address);
                        }
                        crate::trace::emit(format_args!(
                            "abi {context:08x} {operation:08x} {length}"
                        ));
                        cpu.registers[0] = dispatch(context, operation, input) as u32;
                        cpu.registers[15] = cpu.registers[14] & !1;
                    }
                    target if target & 1 == 1 => cpu.registers[15] = target & !1,
                    _ => return Err(Fault::Address),
                }
            }
        }
        Err(Fault::Timeout)
    }

    fn offset(&self, address: u32) -> Result<usize, Fault> {
        address
            .checked_sub(self.image.base)
            .map(|offset| offset as usize)
            .ok_or(Fault::Address)
    }

    fn instruction(&self, address: u32) -> Result<u16, Fault> {
        let offset = self.offset(address)?;
        if offset & 1 != 0
            || offset
                .checked_add(2)
                .is_none_or(|end| end > self.code_bytes)
        {
            return Err(Fault::Address);
        }
        Ok(u16::from_le_bytes(
            self.slice(address, 2)?.try_into().unwrap(),
        ))
    }

    fn slice(&self, address: u32, len: usize) -> Result<&[u8], Fault> {
        if len == 0 {
            return Ok(&[]);
        }
        let offset = self.offset(address)?;
        self.memory
            .get(offset..offset.checked_add(len).ok_or(Fault::Address)?)
            .ok_or(Fault::Address)
    }

    fn read_word(&self, address: u32) -> Result<u32, Fault> {
        crate::trace::emit(format_args!("read {address:08x} 4"));
        if address == API + 4 {
            return Ok(DISPATCH);
        }
        if address & 3 != 0 {
            return Err(Fault::Address);
        }
        Ok(u32::from_le_bytes(
            self.slice(address, 4)?.try_into().unwrap(),
        ))
    }

    fn read_small(&self, address: u32, width: usize) -> Result<u32, Fault> {
        if !address.is_multiple_of(width as u32) {
            return Err(Fault::Address);
        }
        let header = [8, 0, littledors_sdk::ABI_MAJOR, littledors_sdk::ABI_MINOR];
        let bytes = if let Some(bytes) = address
            .checked_sub(API)
            .and_then(|offset| header.get(offset as usize..offset as usize + width))
        {
            bytes
        } else {
            self.slice(address, width)?
        };
        crate::trace::emit(format_args!("read {address:08x} {width}"));
        let mut value = [0; 4];
        value[..width].copy_from_slice(bytes);
        Ok(u32::from_le_bytes(value))
    }

    fn set_nz(&mut self, value: u32) {
        self.negative = value & 0x8000_0000 != 0;
        self.zero = value == 0;
    }

    fn subtract(&mut self, left: u32, right: u32) -> u32 {
        let (value, borrow) = left.overflowing_sub(right);
        self.carry = !borrow;
        self.set_nz(value);
        value
    }

    fn write_word(&mut self, address: u32, value: u32) -> Result<(), Fault> {
        crate::trace::emit(format_args!("write {address:08x} 4 {value:08x}"));
        self.write_data(address, &value.to_le_bytes())
    }

    fn write_data(&mut self, address: u32, bytes: &[u8]) -> Result<(), Fault> {
        let offset = self.offset(address)?;
        if !self
            .image
            .allows_buffer(address as usize, bytes.len(), true)
            || !address.is_multiple_of(bytes.len() as u32)
        {
            return Err(Fault::Address);
        }
        self.memory
            .get_mut(offset..offset.checked_add(bytes.len()).ok_or(Fault::Address)?)
            .ok_or(Fault::Address)?
            .copy_from_slice(bytes);
        Ok(())
    }

    fn step(&mut self, pc: u32, opcode: u16) -> Result<Option<u32>, Fault> {
        let low = usize::from(opcode & 7);
        let middle = usize::from((opcode >> 3) & 7);
        let rd = usize::from((opcode >> 8) & 7);
        let imm8 = u32::from(opcode & 255);
        match opcode {
            0x0000..=0x07ff => {
                let shift = (opcode >> 6) & 31;
                let value = self.registers[middle];
                if shift != 0 {
                    self.carry = (value >> (32 - shift)) & 1 != 0;
                }
                self.registers[low] = value << shift;
                self.set_nz(self.registers[low]);
            }
            0x0800..=0x0fff => {
                let shift = u32::from((opcode >> 6) & 31);
                let shift = if shift == 0 { 32 } else { shift };
                let value = self.registers[middle];
                self.carry = (value >> (shift - 1)) & 1 != 0;
                self.registers[low] = value.checked_shr(shift).unwrap_or(0);
                self.set_nz(self.registers[low]);
            }
            0x1800..=0x1fff => {
                let operand = usize::from((opcode >> 6) & 7);
                let right = if opcode & 0x0400 != 0 {
                    operand as u32
                } else {
                    self.registers[operand]
                };
                let left = self.registers[middle];
                self.registers[low] = if opcode & 0x0200 != 0 {
                    self.subtract(left, right)
                } else {
                    let (value, carry) = left.overflowing_add(right);
                    self.carry = carry;
                    self.set_nz(value);
                    value
                };
            }
            0x2000..=0x27ff => {
                self.registers[rd] = imm8;
                self.set_nz(imm8);
            }
            0x2800..=0x2fff => {
                self.subtract(self.registers[rd], imm8);
            }
            0x3000..=0x37ff => {
                let (value, carry) = self.registers[rd].overflowing_add(imm8);
                self.registers[rd] = value;
                self.carry = carry;
                self.set_nz(value);
            }
            0x4000..=0x407f | 0x4140..=0x417f | 0x4380..=0x43ff => {
                let left = self.registers[low];
                let right = self.registers[middle];
                let value = match opcode & 0xffc0 {
                    0x4000 => left & right,
                    0x4040 => left ^ right,
                    0x4140 => {
                        let sum = u64::from(left) + u64::from(right) + u64::from(self.carry);
                        self.carry = sum > u64::from(u32::MAX);
                        sum as u32
                    }
                    0x4380 => left & !right,
                    _ => !right,
                };
                self.registers[low] = value;
                self.set_nz(value);
            }
            0x4240..=0x427f => {
                self.registers[low] = self.subtract(0, self.registers[middle]);
            }
            0x4280..=0x42bf => {
                self.subtract(self.registers[low], self.registers[middle]);
            }
            0x4478..=0x447f => {
                // PIC uses ADD Rdn, PC with a literal displacement. Unlike
                // a literal load, the PC operand here is not word-aligned.
                self.registers[low] = self.registers[low].wrapping_add(pc + 4);
            }
            0x4600..=0x46ff => {
                let target = usize::from((opcode & 7) | ((opcode >> 4) & 8));
                let source = usize::from((opcode >> 3) & 15);
                if target >= 13 || source == 15 {
                    return Err(Fault::Instruction(opcode));
                }
                self.registers[target] = self.registers[source];
            }
            0x4700..=0x47ff if low == 0 => {
                let source = usize::from((opcode >> 3) & 15);
                let target = self.registers[source];
                if opcode & 128 != 0 {
                    self.registers[14] = (pc + 2) | 1;
                }
                return Ok(Some(target));
            }
            0x4800..=0x4fff => self.registers[rd] = self.read_word(((pc + 4) & !3) + imm8 * 4)?,
            0x5400..=0x55ff | 0x5c00..=0x5dff => {
                let offset = self.registers[usize::from((opcode >> 6) & 7)];
                let address = self.registers[middle].wrapping_add(offset);
                if opcode & 0x0800 != 0 {
                    self.registers[low] = self.read_small(address, 1)?;
                } else {
                    let value = self.registers[low] as u8;
                    crate::trace::emit(format_args!("write {address:08x} 1 {value:02x}"));
                    self.write_data(address, &[value])?;
                }
            }
            0x6000..=0x6fff => {
                let address =
                    self.registers[middle].wrapping_add(u32::from((opcode >> 6) & 31) * 4);
                if opcode & 0x0800 != 0 {
                    self.registers[low] = self.read_word(address)?;
                } else {
                    self.write_word(address, self.registers[low])?;
                }
            }
            0x7000..=0x8fff => {
                let width = if opcode & 0x8000 == 0 { 1 } else { 2 };
                let address =
                    self.registers[middle].wrapping_add(u32::from((opcode >> 6) & 31) * width);
                if opcode & 0x0800 != 0 {
                    self.registers[low] = self.read_small(address, width as usize)?;
                } else {
                    let value = self.registers[low];
                    crate::trace::emit(format_args!("write {address:08x} {width} {value:08x}"));
                    self.write_data(address, &value.to_le_bytes()[..width as usize])?;
                }
            }
            0x9000..=0x9fff => {
                let address = self.registers[13].wrapping_add(imm8 * 4);
                if opcode & 0x0800 != 0 {
                    self.registers[rd] = self.read_word(address)?;
                } else {
                    self.write_word(address, self.registers[rd])?;
                }
            }
            0xa000..=0xa7ff => self.registers[rd] = ((pc + 4) & !3) + imm8 * 4,
            0xa800..=0xafff => self.registers[rd] = self.registers[13].wrapping_add(imm8 * 4),
            0xb000..=0xb0ff => {
                let amount = (imm8 & 127) * 4;
                self.registers[13] = if imm8 & 128 == 0 {
                    self.registers[13].checked_add(amount)
                } else {
                    self.registers[13].checked_sub(amount)
                }
                .ok_or(Fault::Address)?;
            }
            0xb2c0..=0xb2ff => self.registers[low] = self.registers[middle] & 0xff,
            0xb400..=0xb5ff => {
                let mask = u32::from(opcode & 0x01ff);
                for register in (0..=8).rev().filter(|&reg| mask & (1 << reg) != 0) {
                    self.registers[13] = self.registers[13].checked_sub(4).ok_or(Fault::Address)?;
                    self.write_word(
                        self.registers[13],
                        self.registers[if register == 8 { 14 } else { register }],
                    )?;
                }
            }
            0xbc00..=0xbdff => {
                let mask = u32::from(opcode & 0x01ff);
                for register in (0..=8).filter(|&reg| mask & (1 << reg) != 0) {
                    let value = self.read_word(self.registers[13])?;
                    self.registers[13] = self.registers[13].checked_add(4).ok_or(Fault::Address)?;
                    if register == 8 {
                        return Ok(Some(value));
                    }
                    self.registers[register] = value;
                }
            }
            0xd000..=0xd5ff | 0xd800..=0xd9ff => {
                let condition = match (opcode >> 8) & 15 {
                    0 => self.zero,
                    1 => !self.zero,
                    2 => self.carry,
                    3 => !self.carry,
                    4 => self.negative,
                    5 => !self.negative,
                    8 => self.carry && !self.zero,
                    _ => !self.carry || self.zero,
                };
                if condition {
                    self.registers[15] = (pc + 4).wrapping_add_signed(i32::from(imm8 as i8) * 2);
                }
            }
            0xf000..=0xf7ff => {
                let tail = self.instruction(pc + 2)?;
                if tail & 0xd000 != 0xd000 {
                    return Err(Fault::Instruction(opcode));
                }
                let sign = u32::from((opcode >> 10) & 1);
                let i1 = 1 ^ (u32::from((tail >> 13) & 1) ^ sign);
                let i2 = 1 ^ (u32::from((tail >> 11) & 1) ^ sign);
                let encoded = (sign << 24)
                    | (i1 << 23)
                    | (i2 << 22)
                    | (u32::from(opcode & 0x03ff) << 12)
                    | (u32::from(tail & 0x07ff) << 1);
                let displacement = ((encoded << 7) as i32) >> 7;
                self.registers[14] = (pc + 4) | 1;
                self.registers[15] = (pc + 4).wrapping_add_signed(displacement);
            }
            0xe000..=0xe7ff => {
                let displacement = i32::from(((opcode << 5) as i16) >> 4);
                self.registers[15] = (pc + 4).wrapping_add_signed(displacement);
            }
            0xbf00 => {}
            _ => return Err(Fault::Instruction(opcode)),
        }
        Ok(None)
    }
}
