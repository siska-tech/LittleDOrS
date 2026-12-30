#!/usr/bin/env node
// SPDX-License-Identifier: Apache-2.0
// The two downloads of a release, from a finished build of this source tree:
//   node scripts/release/make-packages.mjs MEDIA_DIR IME_CLP OUT_DIR
// Before: scripts/app16/build-product.sh MEDIA_DIR, sdk/examples/build.sh,
// demos/overdrive/build.sh, games/littlevanguard/build.sh and games/littlesorcery/build.sh. The same input gives the
// same files. Nothing is sent anywhere.
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { existsSync, mkdirSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { dirname, join, relative, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { crc32, deflateRawSync } from "node:zlib";

const VERSION = "0.1.0", root = resolve(dirname(fileURLToPath(import.meta.url)), "../.."), [media, clp, outArg] = process.argv.slice(2);
if (!outArg || existsSync(outArg)) throw Error("usage: make-packages.mjs MEDIA_DIR IME_CLP NEW_OUT_DIR");
const out = resolve(outArg), at = f => join(root, f), sha = b => createHash("sha256").update(b).digest("hex");
mkdirSync(out, { recursive: true });

/** A zip file with a fixed date; names that end in "/" are folders. */
function zip(entries) {
  const parts = [], central = []; let offset = 0;
  for (const [name, bytes] of [...entries].sort((a, b) => a[0] < b[0] ? -1 : 1)) {
    const n = Buffer.from(name), folder = name.endsWith("/"), packed = folder ? Buffer.alloc(0) : deflateRawSync(bytes, { level: 9 });
    const mode = folder ? 0o40755 : /\.sh$|\/rustc-stable$|\/littledors-pack$/.test(name) ? 0o100755 : 0o100644, h = Buffer.alloc(26);
    [20, 0x800, folder ? 0 : 8, 0, (2026 - 1980) << 9 | 12 << 5 | 30].forEach((v, i) => h.writeUInt16LE(v, i * 2));
    h.writeUInt32LE(folder ? 0 : crc32(bytes), 10); h.writeUInt32LE(packed.length, 14); h.writeUInt32LE(folder ? 0 : bytes.length, 18); h.writeUInt16LE(n.length, 22);
    parts.push(Buffer.from("PK\x03\x04"), h, n, packed);
    const tail = Buffer.alloc(14); tail.writeUInt32LE((mode << 16 | (folder ? 16 : 0)) >>> 0, 6); tail.writeUInt32LE(offset, 10);
    central.push(Buffer.from("PK\x01\x02"), Buffer.from([20, 3]), h, tail, n);
    offset += 30 + n.length + packed.length;
  }
  const dir = Buffer.concat(central), end = Buffer.alloc(18);
  end.writeUInt16LE(entries.size, 4); end.writeUInt16LE(entries.size, 6); end.writeUInt32LE(dir.length, 8); end.writeUInt32LE(offset, 12);
  return Buffer.concat([...parts, dir, Buffer.from("PK\x05\x06"), end]);
}
function pack(name, files) {
  const sums = [...files].filter(([n]) => !n.endsWith("/")).map(([n, b]) => `${sha(b)}  ${n}\n`).sort((a, b) => a.slice(66) < b.slice(66) ? -1 : 1).join("");
  files.set("SHA256SUMS", Buffer.from(sums));
  const bytes = zip(new Map([...files].map(([n, b]) => [`${name}/${n}`, b])));
  writeFileSync(join(out, name + ".zip"), bytes);
  console.log(`${name}.zip: ${files.size} files, ${bytes.length} bytes`);
  return `${sha(bytes)}  ${name}.zip\n`;
}
const walk = dir => readdirSync(dir, { withFileTypes: true }).flatMap(e => e.isDirectory()
  ? ["target", ".git"].includes(e.name) ? [] : walk(join(dir, e.name)) : e.name.endsWith(".log") ? [] : [join(dir, e.name)]);
const add = (files, to, from) => files.set(to, readFileSync(from));
const tree = (files, to, from) => { for (const f of walk(from)) add(files, to + relative(from, f).replaceAll("\\", "/"), f); };

// The media must be what its own list says.
for (const line of readFileSync(join(media, "SHA256SUMS"), "utf8").trim().split(/\r?\n/)) {
  const [hash, file] = line.split(/\s+\*?/);
  if (sha(readFileSync(join(media, file))) !== hash) throw Error(file + " is damaged");
}
const PARTS = ["core.uf2", "system.lfs", "usbfile.extent", "imejp-sd.extent"], uf2 = `littledors-${VERSION}-picocalc-rp2350.uf2`;
execFileSync(process.execPath, [at("scripts/release/media-uf2.mjs"), media, join(out, uf2)], { stdio: "inherit" });
execFileSync(process.execPath, [at("scripts/release/third-party-licenses.mjs"), join(out, "RUST-CRATES.txt")], { stdio: "inherit" });

const legal = files => {
  add(files, "LICENSE", at("LICENSE")); add(files, "NOTICE", at("NOTICE")); add(files, "THIRD-PARTY-NOTICES.md", at("THIRD-PARTY-NOTICES.md")); add(files, "NOTICE-MEGADEMO.md", at("NOTICE-MEGADEMO.md"));
  add(files, "licenses/RUST-CRATES.txt", join(out, "RUST-CRATES.txt")); tree(files, "licenses/", at("licenses"));
};
const XAI = { OVRDRIVE: "demos/overdrive/", LVANG: "games/littlevanguard/", LSORCERY: "games/littlesorcery/" };
const NAMES = ["OVRDRIVE", "LVANG", "LSORCERY", "STARS", "DRAWING", "INPUT", "AUDIO", "STORAGE"];

// ---- Runtime Package ----
const run = new Map();
add(run, uf2, join(out, uf2));
for (const n of NAMES) { add(run, `sd/bin/${n}.XAP`, at(`target/examples/${n}.XAP`)); add(run, `sd/bin/${n}.xai`, at((XAI[n] ?? "sdk/examples/xai/") + n + ".xai")); }
for (const f of ["scenarios", "lang"]) tree(run, `sd/${f}/`, at("target/examples/lsorcery/" + f));
add(run, "sd/assets/LVAUDIO.PAK", at("games/littlevanguard/assets/audio/LVAUDIO.PAK"));
add(run, "sd/ime.clp", clp);
run.set("sd/data/", Buffer.alloc(0));
for (const f of PARTS) add(run, "parts/" + f, join(media, f));
for (const f of ["INSTALL", "RECOVERY", "MANUAL", "KNOWN-LIMITATIONS"]) for (const d of ["", "ja/"]) add(run, `docs/${d}${f}.md`, at(`docs/${d}${f}.md`));
add(run, "docs/TEST-RESULTS.md", at("docs/TEST-RESULTS.md"));
add(run, "CHANGELOG.md", at("CHANGELOG.md"));
legal(run);
for (const f of ["fonts/NOTICE.md", "fonts/OFL-1.1.txt"]) add(run, "licenses/" + f, at("sdk/template/assets/phase9/" + f.slice(6)));
add(run, "licenses/imejp/NOTICE.md", at("sdk/template/assets/phase9/imejp/NOTICE.md"));
for (const f of ["KOTOOS-LICENSE-MIT", "ZEPTOFORTH-LICENSE-MIT"]) add(run, "licenses/" + f + ".txt", at("sdk/template/" + f));
for (const d of ["littlecore-littlefs-0.2.0-rc.2", "littlefs2-rust-0.1.1", "starry-fatfs-0.4.1-preview.2", "embassy-rp-0.10.0", "littlecore-float-0.1.0", "littlecore-pow5-0.1.0"]) {
  const texts = walk(at("vendor/" + d)).filter(f => /LICEN[CS]E|COPYING|NOTICE/i.test(relative(at("vendor/" + d), f)));
  if (!texts.length) throw Error("no licence text in vendor/" + d);
  for (const f of texts) add(run, `licenses/vendor/${d}/${relative(at("vendor/" + d), f).replaceAll("\\", "/")}`, f);
}
const hash = f => sha(readFileSync(join(media, f)));
run.set("VERSION.txt", Buffer.from(`LittleDOrS ${VERSION}, PicoCalc with Raspberry Pi Pico 2 (RP2350, 4 MiB)

${uf2}   everything for the internal Flash: copy it to the RP2350 drive
sd/       the content of the SD card
parts/    the same Flash content as single files, for picotool
docs/     begin with INSTALL.md, in Japanese docs/ja/INSTALL.md
licenses/ and THIRD-PARTY-NOTICES.md   the works of others

Flash:
  0x10000000  core.uf2         ${hash("core.uf2")}
  0x10040000  system.lfs       ${hash("system.lfs")}
  0x10300000  usbfile.extent   ${hash("usbfile.extent")}
  0x10340000  imejp-sd.extent  ${hash("imejp-sd.extent")}
`));

// ---- Developer SDK: this source tree, the built samples, media for the model ----
const sdk = new Map();
tree(sdk, "", root);
for (const f of walk(at("target/examples")).filter(f => /[\\/][A-Z]+\.XAP$/.test(f) && dirname(f) === at("target/examples"))) add(sdk, "prebuilt/examples/" + relative(at("target/examples"), f), f);
for (const f of [...PARTS, "core.elf"]) add(sdk, "prebuilt/media/" + f, join(media, f));
sdk.set("prebuilt/media/SHA256SUMS", Buffer.from([...PARTS, "core.elf"].map(f => `${hash(f)}  ${f}\n`).join("")));
const exe = process.platform === "win32" ? ".exe" : "";
add(sdk, `prebuilt/${process.platform}-${process.arch}/littledors-pack${exe}`, at(`target/release/littledors-pack${exe}`));
tree(sdk, "prebuilt/examples/lsorcery/", at("target/examples/lsorcery"));
add(sdk, "licenses/RUST-CRATES.txt", join(out, "RUST-CRATES.txt"));

const sums = pack(`littledors-${VERSION}-runtime`, run) + pack(`littledors-${VERSION}-sdk`, sdk) + `${sha(readFileSync(join(out, uf2)))}  ${uf2}\n`;
writeFileSync(join(out, "SHA256SUMS"), sums);
rmSync(join(out, "RUST-CRATES.txt"));
