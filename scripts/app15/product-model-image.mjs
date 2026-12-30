// SPDX-License-Identifier: Apache-2.0
// APP-15/17: the 4 MiB Flash image the RP2350 instruction model boots, from
// an APP-16 product media directory (core.elf, system.lfs, usbfile.extent,
// imejp-sd.extent, SHA256SUMS). Same loader and slot checks as
// scripts/stage4d-model-image.mjs bundle; only the media length differs
// (the product window holds the full face.ldf). Host only; nothing is flashed.
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { loadFirmware } from "../diagnose-pico2-boot.cjs";

const [directory, output, media = "system.lfs"] = process.argv.slice(2);
assert(directory && output, "usage: node product-model-image.mjs DIRECTORY OUTPUT [MEDIA]");
const sha256 = bytes => createHash("sha256").update(bytes).digest("hex");
const hashes = new Map(readFileSync(join(directory, "SHA256SUMS"), "utf8").trim().split(/\r?\n/)
  .map(line => line.split(/\s+/, 2).reverse().map(part => part.replace(/^\*/, ""))));
function checked(name) {
  const bytes = readFileSync(join(directory, name));
  if (hashes.has(name)) assert.equal(sha256(bytes), hashes.get(name), name + " SHA-256");
  return bytes;
}
checked("core.elf");
const lfs = checked(media);
// Core 0x0-0x40000; media up to the window end (0x280000), below slot 4.
assert(lfs.length > 0 && 0x40000 + lfs.length <= 0x280000, "media length");
const loaded = { flash: Buffer.alloc(4 * 1024 * 1024) };
loadFirmware(loaded, join(directory, "core.elf"), join(directory, media), true);
for (const [name, offset, length] of [
  ["usbfile.extent", 0x300000, 0x2000],
  ["imejp-sd.extent", 0x340000, 0xf000],
]) {
  const extent = checked(name);
  assert.equal(extent.length, length, name);
  assert.equal(extent.readUInt32LE(16), 0x10000000 + offset, name + " address");
  loaded.flash.set(extent, offset);
}
writeFileSync(output, loaded.flash, { flag: "wx" });
console.log(JSON.stringify({ output, sha256: sha256(loaded.flash), media, mediaBytes: lfs.length }));
