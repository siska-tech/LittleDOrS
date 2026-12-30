// SPDX-License-Identifier: Apache-2.0
export function correctModelLocalSev(chip) {
  // rp2350js 2.0.1 sends SEV only to the sibling. Wake the local Embassy
  // executor when it reaches WFE after yielding to its own waker.
  for (const core of [chip.core0, chip.core1]) {
    const signalSibling = core.fireSEV.bind(core);
    core.fireSEV = () => {
      core.eventRegistered = true;
      signalSibling();
    };
  }
}

export function correctModelSbcs(core, chip) {
  const execute = core.executeInstruction.bind(core);
  core.executeInstruction = () => {
    const pc = core.PC;
    const regs = core.regs;
    if (pc < 0x10000000 || pc >= 0x10040000 || regs.itState || regs.C) return execute();
    const first = chip.readUint16(pc);
    const second = chip.readUint16(pc + 2);
    const register = (first & 0xfff0) === 0xeb70 && (second & 0xf0f0) === 0 &&
      (regs.r[second & 15] >>> 0) === 0xffffffff;
    const immediate = (first & 0xfff0) === 0xf170 && (second & 0xf0ff) === 0x30ff;
    if (!register && !immediate) return execute();
    // rp2350js 2.0.1 truncates the subtrahend of unshifted SBCS.W before
    // comparing carry. With C clear and Rm = 0xffffffff, unsigned subtraction
    // borrows from bit 32 and signed subtraction is by zero.
    const cycles = execute();
    if (core.PC === pc + 4 && cycles < 12) {
      regs.C = false;
      regs.V = false;
    }
    return cycles;
  };
}

export function correctModelThumbAddPc(core, chip) {
  const execute = core.executeInstruction.bind(core);
  core.executeInstruction = () => {
    const pc = core.PC;
    const regs = core.regs;
    if (pc < 0x20020000 || pc >= 0x20080000 || regs.itState) return execute();
    const opcode = chip.readUint16(pc);
    if ((opcode & 0xff87) === 0x4487) {
      const source = (opcode >> 3) & 15;
      if (source === 15) return execute();
      // Thumb ADD PC, Rm uses the unaligned instruction address plus four.
      // rp2350js aligns that operand, sending halfword-aligned jump tables
      // two bytes early when the ADD is at address 2 modulo 4.
      const target = ((pc + 4 + regs.r[source]) & ~1) >>> 0;
      const cycles = execute();
      // A pending exception can take this turn without executing the ADD.
      if (cycles === 2) core.PC = target;
      return cycles;
    }
    if ((opcode & 0xfff8) !== 0x4478) return execute();
    // rp2350js 2.0.1 uses the next halfword for this PC operand.
    // Thumb ADD Rdn, PC reads the instruction address plus four.
    const dest = opcode & 7;
    const value = (regs.r[dest] + pc + 4) >>> 0;
    const cycles = execute();
    if (cycles === 1 && core.PC === pc + 2) regs.r[dest] = value;
    return cycles;
  };
}

export function correctModelByteExclusive(core, chip) {
  const execute = core.executeInstruction.bind(core);
  core.executeInstruction = () => {
    const pc = core.PC;
    if (pc < 0x10000000 || pc >= 0x10040000) return execute();
    const first = chip.readUint16(pc);
    if ((first & 0xfff0) !== 0xe8c0 || (chip.readUint16(pc + 2) & 0x0ff0) !== 0x0fc0) {
      return execute();
    }
    const address = core.regs.r[first & 15] >>> 0;
    if (address < 0x20000000 || address >= 0x20080000) return execute();
    // Match the existing KAGURA model's STLEXB width correction. Keep the
    // original model's instruction execution and exclusive status.
    const write = chip.writeUint32;
    chip.writeUint32 = (target, value) => target === address
      ? chip.writeUint8(target, value & 255)
      : write.call(chip, target, value);
    try {
      return execute();
    } finally {
      chip.writeUint32 = write;
    }
  };
}

export function correctModelDmaPacing(chip) {
  const dma = chip.dma;
  const getTimer = dma.getTimer.bind(dma);
  dma.getTimer = request => {
    if (request < 0x3b || request > 0x3e) return getTimer(request);
    const fraction = dma.readUint32(0x440 + (request - 0x3b) * 4);
    const x = fraction >>> 16;
    const y = fraction & 0xffff;
    // The register specifies X requests per Y system-clock cycles.
    // getTimer returns the period in microseconds, not the request rate.
    return x && y ? (y / x) * (1e6 / chip.clkSys) : 0;
  };
}
