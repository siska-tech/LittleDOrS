// Derive the 6×13 LittleDO Text face from the audited 8×16 LDF1 asset.
import { createHash } from 'node:crypto';
import { readFileSync, writeFileSync } from 'node:fs';

const [source, destination] = process.argv.slice(2);
if (!source || !destination) {
  throw Error('usage: make-compact-ldf1.mjs SOURCE OUTPUT');
}
const data = readFileSync(source);
const expected = '2b5764ac613f117e447662c131e346d62023f7ee79d572977d2e1c7a367ffd10';
if (createHash('sha256').update(data).digest('hex') !== expected) {
  throw Error('unexpected LittleDO Text standard face');
}
const face = Buffer.from(data);
face.set([6, 13, 11], 6);
for (let bitmap = 28; bitmap < data.length; bitmap += 36) {
  const scaled = new Uint16Array(16);
  for (let y = 0; y < 16; y++) {
    const row = data.readUInt16BE(bitmap + y * 2);
    // Keep both rows below the new baseline. OR preserves isolated marks.
    const targetRow = y < 14 ? Math.floor(y * 11 / 14) : y - 3;
    for (let x = 0; x < 16; x++) {
      if (row & (0x8000 >> x)) {
        scaled[targetRow] |= 0x8000 >> Math.floor(x * 3 / 4);
      }
    }
  }
  for (let y = 0; y < scaled.length; y++) {
    face.writeUInt16BE(scaled[y], bitmap + y * 2);
  }
}
writeFileSync(destination, face);
