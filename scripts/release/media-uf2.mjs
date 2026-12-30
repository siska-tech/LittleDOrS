#!/usr/bin/env node
// SPDX-License-Identifier: Apache-2.0
// One UF2 file with everything that belongs into the Flash, for the USB drive
// of the boot loader (hold BOOTSEL, copy the file).
//   node scripts/release/media-uf2.mjs MEDIA_DIR OUT.UF2
// Each 4 KiB sector is complete, so the boot loader never keeps old bytes in a
// sector that it writes. The result is read back and compared with the media.
import { readFileSync, writeFileSync } from "node:fs";
import { createHash } from "node:crypto";
const [dir, out] = process.argv.slice(2);
if (!dir || !out) throw Error("usage: media-uf2.mjs MEDIA_DIR OUT.UF2");
const PAGE = 256, SECTOR = 4096, FAMILY = 0xe48bff59, END = 0x10400000;
const file = name => readFileSync(`${dir}/${name}`);

/** UF2 -> Map(address -> page), refusing anything unusual. */
function pages(uf2) {
  const map = new Map();
  if (!uf2.length || uf2.length % 512) throw Error("not a UF2 file");
  for (let p = 0, i = 0; p < uf2.length; p += 512, i++) {
    const w = k => uf2.readUInt32LE(p + k * 4);
    if (w(0) !== 0x0a324655 || w(1) !== 0x9e5d5157 || uf2.readUInt32LE(p + 508) !== 0x0ab16f30 || w(2) !== 0x2000 || w(4) !== PAGE
      || w(5) !== i || w(6) !== uf2.length / 512 || w(7) !== FAMILY || w(3) % PAGE || map.has(w(3))) throw Error(`bad UF2 block ${i}`);
    map.set(w(3), uf2.subarray(p + 32, p + 32 + PAGE));
  }
  return map;
}

const core = pages(file("core.uf2"));
const parts = [["system.lfs", 0x10040000, 0x10280000], ["usbfile.extent", 0x10300000, 0x10340000], ["imejp-sd.extent", 0x10340000, 0x10380000]];
const flash = Buffer.alloc(END - 0x10000000, 0xff), used = new Set();
const put = (at, bytes) => {
  bytes.copy(flash, at - 0x10000000);
  for (let s = at - at % SECTOR; s < at + bytes.length; s += SECTOR) used.add(s);
};
for (const [at, bytes] of core) {
  if (at < 0x10000000 || at >= 0x10040000) throw Error("Core outside its range");
  put(at, bytes);
}
for (const [name, from, to] of parts) {
  const bytes = file(name);
  if (from + bytes.length > to) throw Error(`${name} is too long`);
  put(from, bytes);
}
const all = [...used].sort((a, b) => a - b).flatMap(s => Array.from({ length: SECTOR / PAGE }, (_, i) => s + i * PAGE));
writeFileSync(out, Buffer.concat(all.map((at, i) => {
  const block = Buffer.alloc(512);
  [0x0a324655, 0x9e5d5157, 0x2000, at, PAGE, i, all.length, FAMILY].forEach((v, k) => block.writeUInt32LE(v, k * 4));
  flash.copy(block, 32, at - 0x10000000, at - 0x10000000 + PAGE);
  block.writeUInt32LE(0x0ab16f30, 508);
  return block;
})));

// Read back: every media byte is there, everything else is erased Flash.
const written = pages(readFileSync(out)), image = Buffer.alloc(flash.length, 0xff);
for (const [at, bytes] of written) bytes.copy(image, at - 0x10000000);
for (const [at, bytes] of core) if (!image.subarray(at - 0x10000000, at - 0x10000000 + PAGE).equals(bytes)) throw Error("Core differs");
for (const [name, from] of parts) {
  const bytes = file(name);
  if (!image.subarray(from - 0x10000000, from - 0x10000000 + bytes.length).equals(bytes)) throw Error(`${name} differs`);
}
if (!image.equals(flash)) throw Error("image differs");
console.log(`${out}: ${all.length * 512} bytes, ${used.size} sectors, sha256 ${createHash("sha256").update(readFileSync(out)).digest("hex")}`);
