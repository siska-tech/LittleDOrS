// SPDX-License-Identifier: Apache-2.0
// Phase 3: files and checks of a TEST card for the hardware qualification.
//   node hwq-card.mjs prep  DIR           fill an EMPTY card (or folder)
//   node hwq-card.mjs check DIR [LABEL]   after a save, a pulled card or a power cut
// `check` only reads, apart from one line added to DIR-independent log hwq-card.log
// in the current folder. Run chkdsk separately. Never point it at a user's card.
import { createHash } from "node:crypto";
import { appendFileSync, existsSync, mkdirSync, readFileSync, readdirSync, statSync, writeFileSync } from "node:fs";
import { join } from "node:path";
const [mode, dir, label = ""] = process.argv.slice(2);
if (!["prep", "check"].includes(mode) || !dir) throw Error("usage: hwq-card.mjs prep|check DIR [LABEL]");
const sha = b => createHash("sha256").update(b).digest("hex");
const bytes = (name, n) => { const out = []; for (let i = 0; out.length * 32 < n; i++) out.push(createHash("sha256").update(name + ":" + i).digest()); return Buffer.concat(out).subarray(0, n); };
// 20 bystanders of many sizes, in the root, in /data and in a subfolder.
const others = Array.from({ length: 20 }, (_, i) => { const n = String(i).padStart(2, "0"); return [["", "data", "KEEP"][i % 3], `KEEP${n}.BIN`, [1, 511, 512, 513, 4096, 33000, 70001][i % 7]]; });
// CUT.TXT, about 15 KiB (the Editor takes 16): change only its first line on the device, then save.
const lines = Array.from({ length: 240 }, (_, i) => `line ${String(i + 1).padStart(3, "0")} ${sha("CUT" + i).slice(0, 54)}\n`);
const body = lines.join("");
if (mode === "prep") {
  const found = readdirSync(dir).filter(n => n !== "System Volume Information");
  if (found.length) throw Error(`${dir} is not empty (${found.slice(0, 5).join(", ")}): not a fresh test card, nothing written`);
  for (const [folder, name, size] of others) { if (folder) mkdirSync(join(dir, folder), { recursive: true }); writeFileSync(join(dir, folder, name), bytes(name, size)); }
  writeFileSync(join(dir, "data", "CUT.TXT"), "EDIT-000\n" + body);
  writeFileSync(join(dir, "HWQTEST.ID"), "LittleDOrS 0.1.0 hardware qualification test card\n");
  console.log(`prepared ${dir}: 20 files, data/CUT.TXT ${9 + body.length} B`);
} else {
  if (!existsSync(join(dir, "HWQTEST.ID"))) throw Error(`${dir} is not a prepared test card, nothing read`);
  const bad = others.filter(([f, n, s]) => { try { return !readFileSync(join(dir, f, n)).equals(bytes(n, s)); } catch { return true; } }).map(o => o[1]);
  const versions = {};
  for (const [k, p] of [["doc", "data/CUT.TXT"], ["bak", "data/BAK/CUT.TXT"], ["tmp", "data/TMP/CUT.TXT"]]) {
    try { const t = readFileSync(join(dir, p), "latin1").replaceAll("\r\n", "\n"), cut = t.indexOf("\n"); versions[k] = { first: t.slice(0, Math.min(cut, 40)), size: statSync(join(dir, p)).size, whole: t.slice(cut + 1) === body }; }
    catch (e) { versions[k] = e.code ?? String(e); }
  }
  const kept = Object.values(versions).some(v => v.whole), row = { time: new Date().toISOString(), label, result: kept && !bad.length ? "PASS" : "FAIL", versions, damaged: bad };
  appendFileSync("hwq-card.log", JSON.stringify(row) + "\n");
  console.log(JSON.stringify(row, null, 1));
  if (row.result !== "PASS") process.exitCode = 1;
}
