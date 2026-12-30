#!/usr/bin/env node
// SPDX-License-Identifier: Apache-2.0
// The licence texts of every Rust crate that the product may contain, from the
// crates' own files. Reads the cargo cache only; fails when a text is missing.
//   node scripts/release/third-party-licenses.mjs OUT.TXT
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { existsSync, readdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
const root = resolve(dirname(fileURLToPath(import.meta.url)), "../..");
const core = readFileSync(join(root, "scripts/app16/build-product-media.sh"), "utf8").match(/^features=(\S+)/m)[1];
const parts = [
  ["Core", "boards/pico2/Cargo.toml", "thumbv8m.main-none-eabi", ["--features", core]],
  ["Applications", "apps/xap/Cargo.toml", "thumbv6m-none-eabi", []],
  ["USB file service", "sdk/usbfile/Cargo.toml", "thumbv8m.main-none-eabi", []],
];
const crates = new Map();
for (const [part, manifest, target, more] of parts) {
  const cargo = a => execFileSync("cargo", [...a, "--locked", "--offline", "--manifest-path", join(root, manifest)], { encoding: "utf8", maxBuffer: 1 << 28 });
  const all = new Map(JSON.parse(cargo(["metadata", "--format-version", "1", ...more])).packages.map(p => [`${p.name} v${p.version}`, p]));
  for (const line of new Set(cargo(["tree", "-e", "normal", "--prefix", "none", "-f", "{p}", "--target", target, ...more]).split(/\r?\n/))) {
    const name = line.split(" ").slice(0, 2).join(" ");
    if (!name) continue;
    const p = all.get(name); if (!p) throw Error(`not in the metadata: ${name}`);
    if (!p.source && !/[\\/]vendor[\\/]/.test(p.manifest_path)) continue; // this repository, Apache-2.0
    if (!crates.has(name)) crates.set(name, { p, parts: new Set() });
    crates.get(name).parts.add(part);
  }
}
const texts = new Map(), missing = [];
let out = "Rust crates in LittleDOrS and their licences\n\n";
for (const [name, { p, parts }] of [...crates].sort((a, b) => a[0] < b[0] ? -1 : 1)) {
  let dir = dirname(p.manifest_path), files = [];
  for (let up = 0; up < 3 && !files.length; up++, dir = dirname(dir)) if (existsSync(dir)) {
    files = readdirSync(dir).filter(f => /^(licen[cs]e|copying|notice|copyright|third-party|unlicense)/i.test(f) && !/\.(rs|toml)$/.test(f)).map(f => join(dir, f));
    if (/[\\/]registry[\\/]/.test(dir)) break;
  }
  // Texts that the package leaves out, taken from its repository.
  const extra = join(root, "licenses/crates", `${p.name}.txt`);
  if (!files.length && existsSync(extra)) files = [extra];
  const ids = [];
  for (const f of files) {
    let text; try { text = readFileSync(f, "utf8").replaceAll("\r\n", "\n").trimEnd(); } catch { continue; }
    const id = createHash("sha256").update(text).digest("hex").slice(0, 8);
    texts.set(id, text); ids.push(id);
  }
  if (!ids.length) missing.push(`${name} (${p.license}, ${p.repository})`);
  out += `${name}\n  licence: ${p.license ?? "see text"}\n  in: ${[...parts].join(", ")}\n  source: ${p.repository ?? "-"}\n  texts: ${ids.join(" ") || "none in the package; used under Apache-2.0, see LICENSE"}\n`;
}
for (const [id, text] of [...texts].sort()) out += `\n${"=".repeat(20)} ${id} ${"=".repeat(20)}\n${text}\n`;
writeFileSync(process.argv[2], out);
console.log(`${crates.size} crates, ${texts.size} texts`);
// Without a text of its own, a crate that may be used under Apache-2.0 is: the
// text is LICENSE. Anything else needs a file in licenses/crates.
const open = missing.filter(m => !/Apache-2\.0/.test(m));
if (missing.length) console.log(`no text in the package, used under Apache-2.0:\n  ${missing.filter(m => !open.includes(m)).join("\n  ")}`);
if (open.length) { console.error(`TEXT MISSING:\n  ${open.join("\n  ")}`); process.exit(1); }
