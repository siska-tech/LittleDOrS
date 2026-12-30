use std::{env, fs, path::Path};

use littledors_runtime::{
    COMPRESSED_MAGIC, COMPRESSED_PREFIX, HEADER, Kind, LoadPlan, Module, checksum,
};
use littledors_sdk::{ABI_MAJOR, ABI_MINOR};

fn get<const N: usize>(bytes: &[u8], offset: usize) -> Result<[u8; N], String> {
    bytes
        .get(offset..offset.checked_add(N).ok_or("ELF overflow")?)
        .ok_or_else(|| "truncated ELF".to_string())?
        .try_into()
        .map_err(|_| "ELF width".to_string())
}

fn u16_at(bytes: &[u8], offset: usize) -> Result<u16, String> {
    Ok(u16::from_le_bytes(get(bytes, offset)?))
}

fn u32_at(bytes: &[u8], offset: usize) -> Result<u32, String> {
    Ok(u32::from_le_bytes(get(bytes, offset)?))
}

fn put(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn uleb(bytes: &mut &[u8]) -> Option<u32> {
    let mut value = 0;
    for shift in (0..32).step_by(7) {
        let (&byte, tail) = bytes.split_first()?;
        *bytes = tail;
        let digit = u32::from(byte & 127);
        if digit > u32::MAX >> shift {
            return None;
        }
        value |= digit << shift;
        if byte & 128 == 0 {
            return Some(value);
        }
    }
    None
}

fn cstring<'a>(bytes: &mut &'a [u8]) -> Option<&'a [u8]> {
    let length = bytes.iter().position(|&byte| byte == 0)?;
    let (value, tail) = bytes.split_at(length);
    *bytes = &tail[1..];
    Some(value)
}

fn thumb_v6m_attributes(bytes: &[u8]) -> Option<bool> {
    let mut vendors = bytes.strip_prefix(b"A")?;
    while !vendors.is_empty() {
        let length = u32_at(vendors, 0).ok()? as usize;
        let (vendor, tail) = vendors.split_at_checked(length)?;
        vendors = tail;
        let mut record = vendor.get(4..)?;
        if cstring(&mut record)? != b"aeabi" {
            continue;
        }
        while !record.is_empty() {
            let start = record;
            let scope = uleb(&mut record)?;
            let header = start.len() - record.len();
            let length = u32_at(record, 0).ok()? as usize;
            let mut tags = record.get(4..length.checked_sub(header)?)?;
            record = start.get(length..)?;
            if scope != 1 {
                continue;
            }
            let mut architecture = None;
            let mut profile = None;
            let mut arm = 0;
            let mut thumb = None;
            while !tags.is_empty() {
                let tag = uleb(&mut tags)?;
                match tag {
                    4 | 5 | 67 => {
                        cstring(&mut tags)?;
                    }
                    32 => {
                        uleb(&mut tags)?;
                        cstring(&mut tags)?;
                    }
                    65 => return None, // Nested compatibility attributes are unsupported.
                    tag if tag >= 32 && tag & 1 != 0 => {
                        cstring(&mut tags)?;
                    }
                    tag => {
                        let value = uleb(&mut tags)?;
                        match tag {
                            6 => architecture = Some(value),
                            7 => profile = Some(value),
                            8 => arm = value,
                            9 => thumb = Some(value),
                            _ => {}
                        }
                    }
                }
            }
            return Some(
                matches!(architecture, Some(11 | 12))
                    && profile == Some(77)
                    && arm == 0
                    && thumb == Some(1),
            );
        }
    }
    None
}

fn pack(
    elf: &[u8],
    kind: Kind,
    stack: u32,
    relocatable: bool,
    xip_ram: Option<(u32, u32, Option<&str>, Option<u32>)>,
) -> Result<Vec<u8>, String> {
    if get::<7>(elf, 0)? != *b"\x7fELF\x01\x01\x01"
        || u16_at(elf, 16)? != 2
        || u16_at(elf, 18)? != 40
        || u16_at(elf, 46)? != 40
        || u32_at(elf, 36)? >> 24 != 5
    {
        return Err("expected linked EABI5 ARM ELF32 little-endian".into());
    }
    let entry = u32_at(elf, 24)?;
    if entry & 1 == 0 {
        return Err("ELF entry lacks Thumb bit".into());
    }
    let section_table = u32_at(elf, 32)? as usize;
    let section_count = usize::from(u16_at(elf, 48)?);
    let strings_index = usize::from(u16_at(elf, 50)?);
    if strings_index >= section_count {
        return Err("bad string section index".into());
    }
    let section = |index: usize| {
        let start = section_table
            .checked_add(40 * index)
            .ok_or("ELF table overflow")?;
        let end = start.checked_add(40).ok_or("ELF table overflow")?;
        elf.get(start..end).ok_or("ELF table outside file")
    };
    let contents = |section: &[u8]| {
        let start = u32_at(section, 16)? as usize;
        let end = start
            .checked_add(u32_at(section, 20)? as usize)
            .ok_or("ELF section overflow")?;
        elf.get(start..end)
            .ok_or_else(|| "ELF section outside file".to_string())
    };
    let strings = contents(section(strings_index)?)?;
    let mut sections = [None; 5];
    let mut attributes_verified = false;
    for index in 0..section_count {
        let header = section(index)?;
        let ty = u32_at(header, 4)?;
        if matches!(ty, 4 | 9) {
            return Err("unresolved ELF relocation section".into());
        }
        let mut suffix = strings
            .get(u32_at(header, 0)? as usize..)
            .ok_or("bad section name")?;
        let name = cstring(&mut suffix).ok_or("bad section name")?;
        if name == b".ARM.attributes" {
            if attributes_verified || thumb_v6m_attributes(contents(header)?) != Some(true) {
                return Err("expected Cortex-M0+ compatible Thumb-1 ELF attributes".into());
            }
            attributes_verified = true;
        }
        if u32_at(header, 8)? & 2 == 0 || u32_at(header, 20)? == 0 {
            continue;
        }
        let (index, expected_type) = match name {
            b".text" => (0, 1),
            b".rodata" => (1, 1),
            b".data" => (2, 1),
            b".bss" => (3, 8),
            b".hot" if xip_ram.is_some_and(|(_, _, mode, _)| mode.is_some()) => (4, 1),
            _ => {
                return Err(format!(
                    "unexpected allocated section {}",
                    String::from_utf8_lossy(name)
                ));
            }
        };
        if relocatable && u32_at(header, 32)? > 8 {
            return Err("relocatable section requires more than 8-byte alignment".into());
        }
        if ty != expected_type || sections[index].replace(header).is_some() {
            return Err("invalid or repeated ELF section".into());
        }
    }
    if !attributes_verified {
        return Err("missing .ARM.attributes".into());
    }
    let base = u32_at(sections[0].ok_or("missing .text")?, 12)?;
    if let Some((ram_base, ram, hybrid, dynamic_slot)) = xip_ram {
        let flash = base
            .checked_sub(HEADER as u32)
            .ok_or("bad XIP link address")?;
        let mut output = vec![0; HEADER];
        output[..8].copy_from_slice(b"LDX1\x01\x00\x40\x00");
        if dynamic_slot.is_some() {
            output[4] = 2;
        }
        if hybrid.is_some() {
            output[..4].copy_from_slice(littledors_runtime::xip::HYBRID_MAGIC);
        }
        output[8..12].copy_from_slice(&[1, kind as u8, ABI_MAJOR, ABI_MINOR]);
        put(&mut output, 16, flash);
        put(&mut output, 20, entry);
        put(&mut output, 40, stack);
        put(&mut output, 48, dynamic_slot.unwrap_or(ram_base));
        let mut expected = base;
        let mut ram_offset = HEADER;
        for index in [0, 1, 4, 2, 3] {
            if index == 4 {
                expected = ram_base;
                ram_offset = output.len();
            }
            let Some(section) = sections[index] else {
                continue;
            };
            let flags = u32_at(section, 8)?;
            let alignment = u32_at(section, 32)?.max(1);
            if flags & 7 != [6, 2, 3, 3, 6][index]
                || u32_at(section, 12)? != expected
                || !alignment.is_power_of_two()
                || !expected.is_multiple_of(alignment)
            {
                return Err("XIP ELF section flags or linked address disagree with layout".into());
            }
            let bytes = u32_at(section, 20)?;
            let length_field = [24, 28, 32, 36, 52][index];
            put(&mut output, length_field, bytes);
            if index != 3 {
                output.extend_from_slice(contents(section)?);
            }
            expected = expected
                .checked_add(bytes)
                .ok_or("XIP ELF section overflow")?;
            if index == 2 {
                expected = expected
                    .checked_add(3)
                    .ok_or("XIP data alignment overflow")?
                    & !3;
            }
        }
        let data_bytes = u32_at(&output, 32)?;
        let bss_bytes = u32_at(&output, 36)?;
        let hot_bytes = u32_at(&output, 52)?;
        if let Some(mode) = hybrid {
            let block = match mode {
                "raw" => None,
                "lz4" | "auto" => Some(encode_lz4_block(&output[ram_offset..])),
                _ => return Err("expected Hybrid mode raw, lz4 or auto".into()),
            };
            if let Some(block) = block
                && (mode == "lz4" || block.len() < output.len() - ram_offset)
            {
                output[12] = 1;
                output.truncate(ram_offset);
                output.extend_from_slice(&block);
            }
        }
        let minimum = data_bytes
            .checked_add(hot_bytes)
            .and_then(|initialized| initialized.checked_next_multiple_of(4))
            .and_then(|data| data.checked_add(bss_bytes))
            .and_then(|initialized| initialized.checked_next_multiple_of(8))
            .and_then(|initialized| initialized.checked_add(stack))
            .ok_or("XIP RAM size overflow")?;
        put(&mut output, 44, if ram == 0 { minimum } else { ram });
        let length = u32::try_from(output.len()).map_err(|_| "XIP package too large")?;
        put(&mut output, 56, length);
        let crc = checksum(&output);
        put(&mut output, 60, crc);
        output.resize(
            output
                .len()
                .next_multiple_of(littledors_runtime::xip::SECTOR_BYTES as usize),
            0xff,
        );
        let plan = littledors_runtime::xip::Plan::inspect(
            &output,
            flash,
            littledors_storage::flash_layout::PICO2_FLASH_BYTES,
            kind,
        )
        .map_err(|error| format!("XIP package: {error:?}"))?;
        plan.load(&mut vec![0; plan.ram_bytes()], ram_base)
            .map_err(|error| format!("XIP SRAM image: {error:?}"))?;
        return Ok(output);
    }
    let mut output = vec![0; HEADER];
    output[..8].copy_from_slice(b"LDM1\x01\x00\x40\x00");
    output[8..12].copy_from_slice(&[1, kind as u8, ABI_MAJOR, ABI_MINOR]);
    put(&mut output, 16, base);
    put(
        &mut output,
        20,
        (entry & !1).checked_sub(base).ok_or("bad entry")?,
    );
    let mut bss = 0;
    for (index, section) in sections.iter().enumerate() {
        if let Some(section) = section {
            if u32_at(section, 12)?.checked_sub(base) != Some((output.len() - HEADER) as u32) {
                return Err("ELF layout disagrees with LDM1 section alignment".into());
            }
            let size = u32_at(section, 20)?;
            put(&mut output, 24 + index * 4, size);
            if index == 3 {
                bss = size;
            } else {
                output.extend_from_slice(contents(section)?);
                output.resize(output.len().next_multiple_of(4), 0);
            }
        }
    }
    let ram = ((output.len() - HEADER) as u32)
        .checked_add(bss)
        .and_then(|size| size.checked_add(7))
        .and_then(|size| (size & !7).checked_add(stack))
        .ok_or("module too large")?;
    put(&mut output, 40, stack);
    put(&mut output, 44, ram);
    let length = output.len() as u32;
    put(&mut output, 56, length);
    let crc = checksum(&output);
    put(&mut output, 60, crc);
    Module::parse(&output).map_err(|error| format!("{error:?}"))?;
    Ok(output)
}

fn pack_relocatable(
    primary: &[u8],
    alternate: &[u8],
    kind: Kind,
    stack: u32,
    ram: u32,
) -> Result<Vec<u8>, String> {
    let mut output = pack(primary, kind, stack, true, None)?;
    let other = pack(alternate, kind, stack, true, None)?;
    let module = Module::parse(&output).map_err(|e| format!("{e:?}"))?;
    let alternate = Module::parse(&other).map_err(|e| format!("{e:?}"))?;
    if module.base == alternate.base
        || output[20..48] != other[20..48]
        || ram < module.ram as u32
        || !ram.is_multiple_of(8)
        || alternate.base.checked_add(ram).is_none()
    {
        return Err(
            "relocation requires equivalent links at distinct bases and sufficient aligned RAM"
                .into(),
        );
    }
    let data = HEADER + module.data.start..HEADER + module.data.end;
    if output[HEADER..data.start] != other[HEADER..data.start]
        || output[data.end..] != other[data.end..]
    {
        return Err("relinking changed bytes outside writable data".into());
    }
    let mut relocations = Vec::new();
    for (index, (a, b)) in output[data.clone()]
        .chunks(4)
        .zip(other[data.clone()].chunks(4))
        .enumerate()
    {
        if a == b {
            continue;
        }
        let (Ok(a), Ok(b)) = (<[u8; 4]>::try_from(a), <[u8; 4]>::try_from(b)) else {
            return Err("unaligned relocation".into());
        };
        let left = u32::from_le_bytes(a).checked_sub(module.base);
        let right = u32::from_le_bytes(b).checked_sub(alternate.base);
        if left.is_none() || left != right {
            return Err("changed data is not an equivalent base-relative word".into());
        }
        relocations.push((data.start - HEADER + index * 4) as u32);
    }
    put(&mut output, 12, littledors_runtime::RELOCATABLE);
    put(&mut output, 44, ram);
    if !relocations.is_empty() {
        let table_start = output.len() as u32;
        put(&mut output, 48, table_start);
        put(&mut output, 52, (relocations.len() * 4) as u32);
        for offset in relocations {
            output.extend_from_slice(&offset.to_le_bytes());
        }
    }
    let length = output.len() as u32;
    put(&mut output, 56, length);
    let crc = checksum(&output);
    put(&mut output, 60, crc);
    Module::parse(&output).map_err(|error| format!("{error:?}"))?;
    Ok(output)
}

fn kind_argument(kind: &str) -> Result<Kind, String> {
    match kind {
        "app" => Ok(Kind::App),
        "service" => Ok(Kind::Service),
        _ => Err("kind must be app or service".into()),
    }
}

const LZ4_MIN_MATCH: usize = 4;
const LZ4_LAST_LITERALS: usize = 5;
const LZ4_LAST_MATCH_LIMIT: usize = 12;
const LZ4_HASH_BITS: usize = 12;

fn emit_length(block: &mut Vec<u8>, length: usize) {
    if let Some(extension) = length.checked_sub(15) {
        block.extend(std::iter::repeat_n(255, extension / 255));
        block.push((extension % 255) as u8);
    }
}

fn emit_sequence(block: &mut Vec<u8>, literals: &[u8], back_reference: Option<(u16, usize)>) {
    let match_length = back_reference.map_or(0, |(_, length)| length - LZ4_MIN_MATCH);
    block.push(((literals.len().min(15) as u8) << 4) | match_length.min(15) as u8);
    emit_length(block, literals.len());
    block.extend_from_slice(literals);
    if let Some((offset, _)) = back_reference {
        block.extend_from_slice(&offset.to_le_bytes());
        emit_length(block, match_length);
    }
}

fn encode_lz4_block(image: &[u8]) -> Vec<u8> {
    let mut previous = vec![usize::MAX; 1 << LZ4_HASH_BITS];
    let mut block = Vec::new();
    let mut anchor = 0;
    let mut position = 0;
    // The last match starts at least 12 bytes from the end and leaves at
    // least five final literals. Short inputs use a literal-only sequence.
    while image.len() - position >= LZ4_LAST_MATCH_LIMIT {
        let prefix = word_at_position(image, position);
        let slot = (u32::from_le_bytes(prefix).wrapping_mul(2_654_435_761) >> (32 - LZ4_HASH_BITS))
            as usize;
        let candidate = std::mem::replace(&mut previous[slot], position);
        let Some(offset) = position
            .checked_sub(candidate)
            .and_then(|distance| u16::try_from(distance).ok())
        else {
            position += 1;
            continue;
        };
        if word_at_position(image, candidate) != prefix {
            position += 1;
            continue;
        }
        let mut end = position + LZ4_MIN_MATCH;
        let limit = image.len() - LZ4_LAST_LITERALS;
        while end < limit && image[end] == image[end - usize::from(offset)] {
            end += 1;
        }
        emit_sequence(
            &mut block,
            &image[anchor..position],
            Some((offset, end - position)),
        );
        anchor = end;
        position = end;
    }
    emit_sequence(&mut block, &image[anchor..], None);
    block
}

fn word_at_position(image: &[u8], position: usize) -> [u8; LZ4_MIN_MATCH] {
    image[position..position + LZ4_MIN_MATCH]
        .try_into()
        .unwrap()
}

fn compress_module(raw: &[u8], automatic: bool) -> Result<Vec<u8>, String> {
    let module = Module::parse(raw).map_err(|error| format!("{error:?}"))?;
    let image_end = HEADER + module.data.end.next_multiple_of(4);
    let block = encode_lz4_block(&raw[HEADER..image_end]);
    let block_len = u32::try_from(block.len()).map_err(|_| "compressed image too large")?;
    let mut output = Vec::new();
    // Version 1, LZ4 raw block, RAM placement, reserved byte.
    output.extend_from_slice(COMPRESSED_MAGIC);
    output.extend_from_slice(&[1, 1, 0, 0]);
    output.extend_from_slice(&block_len.to_le_bytes());
    output.extend_from_slice(&raw[..HEADER]);
    output.extend_from_slice(&block);
    output.extend_from_slice(&raw[image_end..]);
    let validation = LoadPlan::inspect_compressed(
        output[..COMPRESSED_PREFIX].try_into().unwrap(),
        raw[..HEADER].try_into().unwrap(),
        output.len(),
    );
    match validation {
        Ok(_) if automatic && output.len() >= raw.len() => return Ok(raw.to_vec()),
        Err(littledors_runtime::Error::NoMemory) if automatic => return Ok(raw.to_vec()),
        result => result.map_err(|error| format!("compressed package: {error:?}"))?,
    };
    Ok(output)
}

fn run() -> Result<(), String> {
    let args: Vec<_> = env::args().skip(1).collect();
    match args.as_slice() {
        [command, file] if command == "inspect" => {
            let bytes = fs::read(file).map_err(|e| e.to_string())?;
            let module = Module::parse(&bytes).map_err(|e| format!("{e:?}"))?;
            println!(
                "{:?} base={:#010x} entry=+{:#x} code={} rodata={} data={} bss={} stack={} ram={} relocatable={} heap={}",
                module.kind,
                module.base,
                module.entry,
                module.code.len(),
                module.rodata.len(),
                module.data.len(),
                module.bss,
                module.stack,
                module.ram,
                module.relocatable,
                module.ram
                    - module.stack
                    - (module.data.end.next_multiple_of(4) + module.bss).next_multiple_of(8)
            );
        }
        [command, kind, elf, output, stack] if command == "pack" => {
            let kind = kind_argument(kind)?;
            let stack = stack.parse().map_err(|_| "bad stack size")?;
            let bytes = pack(
                &fs::read(elf).map_err(|e| e.to_string())?,
                kind,
                stack,
                false,
                None,
            )?;
            fs::write(Path::new(output), bytes).map_err(|e| e.to_string())?;
        }
        [command, args @ ..] if command == "pack-xip" || command == "pack-hybrid" => {
            let (mode, args) = if command == "pack-hybrid" {
                let (mode, args) = args.split_first().ok_or("missing Hybrid mode")?;
                (Some(mode.as_str()), args)
            } else {
                (None, args)
            };
            let [kind, elf, output, stack, ram_base, ram_bytes] = args else {
                return Err("invalid XIP or Hybrid pack arguments".into());
            };
            let ram_base = u32::from_str_radix(ram_base.trim_start_matches("0x"), 16)
                .map_err(|_| "bad hexadecimal RAM base")?;
            let ram_bytes = ram_bytes.parse().map_err(|_| "bad RAM size")?;
            let bytes = pack(
                &fs::read(elf).map_err(|error| error.to_string())?,
                kind_argument(kind)?,
                stack.parse().map_err(|_| "bad stack size")?,
                false,
                Some((ram_base, ram_bytes, mode, None)),
            )?;
            fs::write(output, bytes).map_err(|error| error.to_string())?;
        }
        [
            command,
            mode,
            kind,
            primary,
            alternate,
            output,
            stack,
            slot,
            alt_base,
            ram,
        ] if command == "pack-dynamic-xip" => {
            let number = |value: &str| {
                u32::from_str_radix(value.trim_start_matches("0x"), 16)
                    .map_err(|_| "bad hexadecimal SRAM address")
            };
            let slot = number(slot)?;
            let alt_base = number(alt_base)?;
            if slot == alt_base || !alt_base.is_multiple_of(8) {
                return Err("two distinct aligned SRAM link addresses required".into());
            }
            let mode = (mode != "xip").then_some(mode.as_str());
            let kind = kind_argument(kind)?;
            let stack = stack.parse().map_err(|_| "bad stack size")?;
            let ram = ram.parse().map_err(|_| "bad RAM size")?;
            let link = |file, base| {
                pack(
                    &fs::read(file).map_err(|error| error.to_string())?,
                    kind,
                    stack,
                    true,
                    Some((base, ram, mode, Some(slot))),
                )
            };
            let bytes = link(primary, slot)?;
            if bytes != link(alternate, alt_base)? {
                return Err("XIP or RAM payload changes with SRAM link address".into());
            }
            fs::write(output, bytes).map_err(|error| error.to_string())?;
        }
        [command, file, output] if command == "compress" => {
            let raw = fs::read(file).map_err(|error| error.to_string())?;
            let compressed = compress_module(&raw, false)?;
            fs::write(output, compressed).map_err(|error| error.to_string())?;
        }
        [command, mode, file, output] if command == "select" => {
            let raw = fs::read(file).map_err(|error| error.to_string())?;
            let package = match mode.as_str() {
                "raw" => {
                    Module::parse(&raw).map_err(|error| format!("{error:?}"))?;
                    raw
                }
                "lz4" => compress_module(&raw, false)?,
                "auto" => compress_module(&raw, true)?,
                _ => return Err("expected package mode raw, lz4 or auto".into()),
            };
            fs::write(output, package).map_err(|error| error.to_string())?;
        }
        [command, kind, primary, alternate, output, stack, ram]
            if command == "pack-relocatable" =>
        {
            let input = |path| fs::read(path).map_err(|e| e.to_string());
            let bytes = pack_relocatable(
                &input(primary)?,
                &input(alternate)?,
                kind_argument(kind)?,
                stack.parse().map_err(|_| "bad stack size")?,
                ram.parse().map_err(|_| "bad RAM size")?,
            )?;
            fs::write(output, bytes).map_err(|e| e.to_string())?;
        }
        _ => {
            return Err(
                "usage: littledors-pack inspect MODULE | pack app|service ELF MODULE STACK_BYTES | pack-relocatable app|service ELF ALT_ELF MODULE STACK_BYTES RAM_BYTES | compress RAW_LDM1 OUTPUT | select raw|lz4|auto RAW_LDM1 OUTPUT | pack-xip app|service ELF EXTENT STACK_BYTES RAM_BASE_HEX RAM_BYTES | pack-hybrid raw|lz4|auto app|service ELF EXTENT STACK_BYTES RAM_BASE_HEX RAM_BYTES | pack-dynamic-xip xip|raw|lz4|auto app|service ELF ALT_ELF EXTENT STACK_BYTES SLOT_HEX ALT_RAM_BASE_HEX RAM_BYTES"
                    .into(),
            );
        }
    }
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("{error}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lz4_encodes_short_input_as_one_literal_sequence() {
        assert_eq!(encode_lz4_block(b""), [0]);
        assert_eq!(encode_lz4_block(b"abcdefgh"), b"\x80abcdefgh");
    }

    #[test]
    fn lz4_handles_overlap_extensions_and_final_literals() {
        assert_eq!(
            encode_lz4_block(&[b'a'; 300]),
            b"\x1fa\x01\x00\xff\x14\x50aaaaa"
        );
        let literals: Vec<u8> = (0..=255).collect();
        let block = encode_lz4_block(&literals);
        assert_eq!(&block[..2], &[0xf0, 241]);
        assert_eq!(&block[2..], literals);
    }
    #[test]
    fn decoder_matches_upstream_lib_lz4_block() {
        // LZ4_compress_default of the input below.
        let block = b"\xaf0123456789\x0a\x00\xff\x55\x15A\x68\x01\x0f\x0a\x00\x2a\xa0TAIL012345";
        let expected = [
            b"0123456789".repeat(36),
            b"012345678A".repeat(8),
            b"TAIL012345".to_vec(),
        ]
        .concat();
        for window in [1, 3, 512] {
            let mut output = vec![0; expected.len()];
            let mut unread = block.as_slice();
            littledors_runtime::lz4::decode(
                block.len(),
                &mut output,
                &mut vec![0; window],
                |out| {
                    let (source, remaining) = unread.split_at(out.len());
                    out.copy_from_slice(source);
                    unread = remaining;
                    Ok(())
                },
            )
            .unwrap();
            assert_eq!(output, expected);
            assert!(unread.is_empty());
        }
    }
}
