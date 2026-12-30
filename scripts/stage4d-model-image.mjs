// SPDX-License-Identifier: Apache-2.0
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { loadFirmware } from "./diagnose-pico2-boot.cjs";

const [profile, ...args] = process.argv.slice(2);
const coreLimit = 0x40000;
const mediaLimit = 0x25b000;
const flashBytes = 4 * 1024 * 1024;
const sha256 = bytes => createHash("sha256").update(bytes).digest("hex");

if (profile === "bundle") {
  const [directory, output] = args;
  assert(args.length === 2, "usage: node stage4d-model-image.mjs bundle DIRECTORY OUTPUT");
  const hashes = new Map(readFileSync(join(directory, "SHA256SUMS"), "utf8").trim().split(/\r?\n/)
    .map(line => line.split(/\s+/, 2).reverse()));
  function checked(name) {
    const bytes = readFileSync(join(directory, name));
    assert.equal(sha256(bytes), hashes.get(name), name + " SHA-256");
    return bytes;
  }
  checked("core.elf");
  assert.equal(checked("system.lfs").length, mediaLimit - coreLimit);
  const loaded = { flash: Buffer.alloc(flashBytes) };
  loadFirmware(loaded, join(directory, "core.elf"), join(directory, "system.lfs"), true);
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
  process.exit(0);
}

const [elf, media, template, output] = args;
const frozen = {
  ldj1: "ec2ed4c8af7a4f5ae750245dd3ba2c7c93e849765f474a3a7419c6752c580b5a",
  "sd-b1": "2b7058b8b59a9608ead88762ef470e79b4502d9e8aebbc6e35be0d5dc9f92af1",
};
assert(frozen[profile] && elf && media && template && output,
  "usage: node stage4d-model-image.mjs ldj1|sd-b1 CORE MEDIA FROZEN_FLASH OUTPUT");
const image = readFileSync(template);
assert.equal(image.length, flashBytes);
assert.equal(sha256(image), frozen[profile]);
assert.equal(readFileSync(media).length, mediaLimit - coreLimit);
const loaded = { flash: Buffer.alloc(image.length) };
loadFirmware(loaded, elf, media, true);
image.set(loaded.flash.subarray(0, mediaLimit));
writeFileSync(output, image, { flag: "wx" });