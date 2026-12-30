// Diagnostic for rp2350js 2.0.1, commit b0d4cd4494bf80ee5497934113276da66e73f954.
const fs = require('node:fs');
const path = require('node:path');

function loadFirmware(chip, elf, volume, withExtents = false) {
  const flashBase = 0x10000000;
  const firmwareBytes = 0x40000;
  const end = flashBase + firmwareBytes;
  const image = fs.readFileSync(elf);
  const littlefs = fs.readFileSync(volume);
  const validMedia = withExtents
    ? littlefs.length >= 448 * 4096 && littlefs.length % 4096 === 0 &&
      firmwareBytes + littlefs.length <= chip.flash.length
    : littlefs.length === 448 * 4096;
  if (image.length < 52 || image.readUInt32BE(0) !== 0x7f454c46 ||
      image[4] !== 1 || image[5] !== 1 || !validMedia) {
    throw new Error('Expected ELF32 little-endian and a raw legacy LittleFS volume');
  }
  chip.flash.fill(0xff);
  for (let index = 0; index < image.readUInt16LE(44); index++) {
    const header = image.readUInt32LE(28) + index * image.readUInt16LE(42);
    const offset = image.readUInt32LE(header + 4);
    const address = image.readUInt32LE(header + 12);
    const length = image.readUInt32LE(header + 16);
    if (image.readUInt32LE(header) !== 1 || length === 0) continue;
    if (address < flashBase || address + length > end || offset + length > image.length) {
      throw new Error('PT_LOAD outside firmware Flash or ELF file');
    }
    chip.flash.set(image.subarray(offset, offset + length), address - flashBase);
  }
  chip.flash.set(littlefs, firmwareBytes);
}

function bootModel(model, elf, volume, mode, withExtents = false) {
  const { RP2350 } = require(path.resolve(model));
  const chip = new RP2350({ coreArch: 'arm' });
  loadFirmware(chip, elf, volume, withExtents);
  const flashBase = 0x10000000;
  const end = flashBase + 0x40000;

  if (mode) {
    // Model 2.0.1 truncates FRCE_OFF to 17 bits. Embassy waits on PROC1 (bit 24).
    const psm = chip.psm;
    const read = psm.readUint32.bind(psm);
    const write = psm.writeUint32.bind(psm);
    let proc1Off = 0;
    psm.writeUint32 = (offset, value) => {
      if (offset === 4) proc1Off = value & (1 << 24);
      write(offset, value);
    };
    psm.readUint32 = offset => read(offset) | (offset === 4 ? proc1Off : 0);
  }
  if (mode === '--psm-and-sp') {
    // The model reloads the active SP when MSR writes the inactive bank.
    // Sync the live SP first so the reload cannot use a stale value.
    for (const core of [chip.core0, chip.core1]) {
      const execute = core.executeInstruction.bind(core);
      core.executeInstruction = () => {
        const pc = core.PC;
        if (pc >= flashBase && pc + 3 < end && (chip.readUint16(pc) & 0xfff0) === 0xf380) {
          const second = chip.readUint16(pc + 2);
          if (second === 0x8808 || second === 0x8809) core.regs.syncSpToBanked();
        }
        return execute();
      };
    }
  }

  return chip;
}

module.exports = { bootModel, loadFirmware };

if (require.main === module) {
  const [model, elf, volume, mode, ...extra] = process.argv.slice(2);
  if (!model || !elf || !volume || extra.length ||
      (mode && !['--psm', '--psm-and-sp'].includes(mode))) {
    throw new Error('usage: node diagnose-pico2-boot.cjs MODEL_CJS_DIR ELF LITTLEFS [--psm | --psm-and-sp]');
  }
  const chip = bootModel(model, elf, volume, mode);
  const markers = ['Pico 2\r\n', 'storage=mounted-ro\r\n', 'services=running=4\r\n',
    'Hello from Thumb\r\n', 'native=hello-ok'];
  let output = '';
  chip.uart[0].onByte = byte => { output += String.fromCharCode(byte); };
  const completed = () => markers.every(marker => output.includes(marker));
  try {
    for (let step = 0; step < 8_000_000 && !completed(); step++) chip.step();
  } finally {
    console.log(JSON.stringify({ mode: mode ?? 'unmodified', pc: chip.core0.PC.toString(16),
      cycles: chip.cycles, output, completed: completed() }));
  }
  if (!completed()) process.exitCode = 1;
}
