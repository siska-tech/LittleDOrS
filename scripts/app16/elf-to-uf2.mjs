#!/usr/bin/env node
// SPDX-License-Identifier: Apache-2.0
// The loaded segments of an RP2350 Core as UF2 (family RP2350 ARM-S).
//   node scripts/app16/elf-to-uf2.mjs CORE.ELF CORE.UF2
import { readFileSync, writeFileSync } from "node:fs";
const elf = readFileSync(process.argv[2]), PAGE = 256, FAMILY = 0xe48bff59;
if (elf.readUInt32BE(0) !== 0x7f454c46 || elf[4] !== 1 || elf[5] !== 1) throw Error("not a 32-bit little-endian ELF");
const pages = new Map(), table = elf.readUInt32LE(28), entry = elf.readUInt16LE(42), count = elf.readUInt16LE(44);
for (let i = 0; i < count; i++) {
  const p = table + i * entry, from = elf.readUInt32LE(p + 4), at = elf.readUInt32LE(p + 12), size = elf.readUInt32LE(p + 16);
  if (elf.readUInt32LE(p) !== 1 || !size) continue; // PT_LOAD with bytes in the file
  if (at < 0x10000000 || at + size > 0x10400000) throw Error(`segment outside the Flash: 0x${at.toString(16)}`);
  for (let k = 0; k < size; k++) {
    const page = (at + k) - (at + k) % PAGE;
    if (!pages.has(page)) pages.set(page, Buffer.alloc(PAGE));
    pages.get(page)[(at + k) % PAGE] = elf[from + k];
  }
}
const all = [...pages].sort((a, b) => a[0] - b[0]);
if (!all.length) throw Error("nothing to load");
writeFileSync(process.argv[3], Buffer.concat(all.map(([page, bytes], i) => {
  const block = Buffer.alloc(512);
  [0x0a324655, 0x9e5d5157, 0x2000, page, PAGE, i, all.length, FAMILY].forEach((v, k) => block.writeUInt32LE(v, k * 4));
  bytes.copy(block, 32); block.writeUInt32LE(0x0ab16f30, 508);
  return block;
})));
