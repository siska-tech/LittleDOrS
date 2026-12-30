// SPDX-License-Identifier: Apache-2.0
// Read only: how far the Core got in a cluster that a stopped write left behind.
//   node hwq-lost.mjs \\.\E: OUT.json      (FAT16/FAT32 volume, not a whole disk)
// Lists allocated chains that no directory entry names is chkdsk's work; here
// the last allocated clusters are shown with the zeroed sectors of each.
import { closeSync, openSync, readSync, writeFileSync } from "node:fs";
const [dev, out] = process.argv.slice(2), fd = openSync(dev, "r");
const read = (lba, n) => { const b = Buffer.alloc(n * 512); for (let i = 0; i < n; i += 128) readSync(fd, b, i * 512, Math.min(128, n - i) * 512, (lba + i) * 512); return b; };
const b = read(0, 1), spc = b[13], rs = b.readUInt16LE(14), nf = b[16], f16 = b.readUInt16LE(22), fs = f16 || b.readUInt32LE(36), root = b.readUInt16LE(17) * 32 / 512;
const data = rs + nf * fs + root, total = b.readUInt16LE(19) || b.readUInt32LE(32), count = Math.floor((total - data) / spc), is32 = !f16;
const w = is32 ? 4 : 2, fat = read(rs, Math.min(fs, 256)), fat2 = read(rs + fs, Math.min(fs, 256)), get = (t, c) => is32 ? t.readUInt32LE(c * 4) & 0xfffffff : t.readUInt16LE(c * 2);
const n = Math.min(count + 2, fat.length / w), used = []; for (let c = 2; c < n; c++) if (get(fat, c)) used.push(c);
const info = is32 ? read(b.readUInt16LE(48), 1) : null;
const rows = used.slice(-6).map(c => { const s = read(data + (c - 2) * spc, spc); return { cluster: c, next: get(fat, c).toString(16), sectorsAllZero: Array.from({ length: spc }, (_, i) => s.subarray(i * 512, i * 512 + 512).every(x => !x) ? "0" : "x").join("") }; });
const r = { device: dev, fat: is32 ? 32 : 16, spc, reserved: rs, sectorsPerFat: fs, clusters: count, dirtyByte: b[is32 ? 0x41 : 0x25], fat1: get(fat, 1).toString(16), fatsEqual: fat.equals(fat2), firstDifference: fat.equals(fat2) ? null : fat.findIndex((x, i) => x !== fat2[i]) / w | 0, usedClusters: used.length, freeHint: info?.readUInt32LE(488), nextHint: info?.readUInt32LE(492), last: rows };
closeSync(fd); writeFileSync(out, JSON.stringify(r, null, 1)); console.log(JSON.stringify(r, null, 1));
