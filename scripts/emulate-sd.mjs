import assert from "node:assert/strict";

const sectorBytes = 512;

function crc16(bytes) {
  let crc = 0;
  for (const byte of bytes) {
    crc ^= byte << 8;
    for (let bit = 0; bit < 8; bit++) {
      crc = ((crc << 1) ^ ((crc & 0x8000) ? 0x1021 : 0)) & 0xffff;
    }
  }
  return crc;
}

function dataReply(bytes) {
  const crc = crc16(bytes);
  return [0, 0xfe, ...bytes, crc >> 8, crc & 0xff];
}

export class VirtualSd {
  constructor(chip, image, { writable = false, sharedBoard = false, detect = 20 } = {}) {
    this.chip = chip;
    this.detect = detect;
    this.image = image;
    this.writable = writable;
    this.writes = 0;
    this.reads = 0;
    this.exchanges = 0;
    this.readPhases = { command: 0, response: 0, token: 0, data: 0, crc: 0 };
    this.readsByLba = new Map();
    this.initializations = 0;
    this.idleClocks = 0;
    this.frame = [];
    this.reply = [];
    this.cursor = 0;
    this.online = true;
    chip.gpio[detect].setInputValue(false);
    // A timeout may deassert CS without sending the usual trailing clocks.
    chip.gpio[17].addListener?.(() => {
      if (chip.gpio[17].outputValue) this.resetExchange();
    });
    chip.spi[0].onTransmit = byte => chip.spi[0].completeTransmit(this.exchange(byte));
    if (!sharedBoard) chip.spi[1].onTransmit = () => { throw new Error("unexpected SD controller"); };
  }

  resetExchange() {
    this.frame = [];
    this.reply = [];
    this.cursor = 0;
    this.write = undefined;
  }

  remove() {
    this.online = false;
    this.resetExchange();
    this.chip.gpio[this.detect].setInputValue(true);
  }

  insert() {
    this.online = true;
    this.idleClocks = 0;
    this.chip.gpio[this.detect].setInputValue(false);
  }

  exchange(byte) {
    assert.ok(this.online, "SPI drove a removed card");
    this.exchanges++;
    if (this.chip.gpio[17].outputValue) {
      assert.equal(byte, 0xff);
      this.idleClocks += 8;
      this.resetExchange();
      return 0xff;
    }
    if (this.frame.length === 6) {
      if (this.write && this.cursor >= this.reply.length) {
        if (!this.write.data) {
          if (byte === (this.write.multiple ? 0xfc : 0xfe)) this.write.data = [];
          else if (byte === 0xfd && this.write.multiple) {
            this.write = undefined;
            this.reply = [0xff, 0, 0xff];
            this.cursor = 0;
          }
          else assert.equal(byte, 0xff);
          return 0xff;
        }
        this.write.data.push(byte);
        if (this.write.data.length === sectorBytes + 2) {
          assert.ok(this.write.offset + sectorBytes <= this.image.length, "write outside SD fixture");
          const block = Buffer.from(this.write.data);
          assert.equal(crc16(block.subarray(0, sectorBytes)), block.readUInt16BE(sectorBytes));
          block.copy(this.image, this.write.offset, 0, sectorBytes);
          this.write = this.write.multiple ? { offset: this.write.offset + sectorBytes, multiple: true } : undefined;
          this.writes++;
          this.reply = [0x05, 0, 0xff];
          this.cursor = 0;
        }
        return 0xff;
      }
      assert.equal(byte, 0xff);
      if (this.frame[0] === 0x51) {
        if (this.cursor === 0) this.readPhases.response++;
        else if (this.cursor === 1) this.readPhases.token++;
        else if (this.cursor < 2 + sectorBytes) this.readPhases.data++;
        else if (this.cursor < 4 + sectorBytes) this.readPhases.crc++;
      }
      return this.reply[this.cursor++] ?? 0xff;
    }
    if (this.frame.length === 0 && byte === 0xff) return 0xff;
    this.frame.push(byte);
    if (this.frame.length === 6) {
      const frame = Buffer.from(this.frame);
      const argument = frame.readUInt32BE(1);
      switch (frame[0]) {
        case 0x40:
          assert.ok(this.idleClocks >= 74);
          assert.equal(frame[5], 0x95);
          this.initializations++;
          this.reply = [1];
          break;
        case 0x48:
          assert.equal(argument, 0x1aa);
          assert.equal(frame[5], 0x87);
          this.reply = [1, 0, 0, 1, 0xaa];
          break;
        case 0x77:
          this.reply = [1];
          break;
        case 0x69:
          assert.equal(argument, 0x40000000);
          this.reply = [0];
          break;
        case 0x7a:
          this.reply = [0, 0xc0, 0x30, 0, 0];
          break;
        case 0x49: {
          const csd = Buffer.alloc(16);
          csd[0] = 0x40;
          // CSD 2.0: (C_SIZE + 1) x 1024 blocks. 64 MiB (C_SIZE 127, 131072
          // blocks) unless the image is larger (APP-20 cluster-size cards).
          const cSize = Math.max(127, Math.ceil(this.image.length / 512 / 1024) - 1);
          csd[7] = (cSize >> 16) & 0x3f;
          csd[8] = (cSize >> 8) & 0xff;
          csd[9] = cSize & 0xff;
          this.reply = dataReply(csd);
          break;
        }
        case 0x4d:
          this.reply = [0, 0];
          break;
        case 0x51: {
          const start = argument * sectorBytes;
          assert.ok(start + sectorBytes <= this.image.length, "read outside SD fixture");
          this.reads++;
          this.readPhases.command += this.frame.length;
          this.readsByLba.set(argument, (this.readsByLba.get(argument) ?? 0) + 1);
          this.reply = dataReply(this.image.subarray(start, start + sectorBytes));
          break;
        }
        case 0x59:
          this.runWrites = (this.runWrites ?? 0) + 1;
        case 0x58:
          assert.ok(this.writable, "write on read-only SD fixture");
          assert.ok((argument + 1) * sectorBytes <= this.image.length, "write outside SD fixture");
          this.write = { offset: argument * sectorBytes, multiple: frame[0] === 0x59 };
          this.reply = [0];
          break;
        default:
          throw new Error(`unexpected SD command ${frame.toString("hex")}`);
      }
    }
    return 0xff;
  }
}

export function fat32FromFat16(image) {
  const sourceRoot = (1 + image.readUInt16LE(22)) * sectorBytes;
  const source = image.subarray(sourceRoot + 512, sourceRoot + 512 + image.readUInt32LE(sourceRoot + 28));
  const sectors = 70_000;
  const reserved = 32;
  const fat = 548;
  const result = Buffer.alloc(sectors * sectorBytes);
  result[0] = 0xeb;
  result.writeUInt16LE(sectorBytes, 11);
  result[13] = 1;
  result.writeUInt16LE(reserved, 14);
  result[16] = 1;
  result[21] = 0xf8;
  result.writeUInt32LE(sectors, 32);
  result.writeUInt32LE(fat, 36);
  result.writeUInt32LE(2, 44);
  result.writeUInt16LE(0xaa55, 510);
  const fatStart = reserved * sectorBytes;
  for (const [index, entry] of [0x0ffffff8, 0x0fffffff, 0x0fffffff].entries()) {
    result.writeUInt32LE(entry, fatStart + index * 4);
  }
  const count = Math.ceil(source.length / sectorBytes);
  for (let index = 0; index < count; index++) {
    result.writeUInt32LE(index === count - 1 ? 0x0fffffff : index + 4, fatStart + (index + 3) * 4);
  }
  const root = (reserved + fat) * sectorBytes;
  image.copy(result, root, sourceRoot, sourceRoot + 32);
  result.writeUInt16LE(3, root + 26);
  source.copy(result, root + sectorBytes);
  return result;
}
