// SPDX-License-Identifier: Apache-2.0
// Product baseline: run tools/product-bench on the unmodified product Core in
// the RP2350 instruction model. Model evidence, never a hardware result.
//   node scripts/product/bench-model.mjs MEDIA_DIR SD_DIR OUT_DIR GROUPS [JSON]
//   GROUPS: letters of tools/product-bench (g s w c p q r n)
//   options: latencyUs, nextUs (card), programUs (busy after a write), programNextUs (the same inside CMD25), spc, fat, layout, psram ("spi" | "absent" | none)
// Wire time of both SPI buses is charged per byte at the programmed clock.
// Per test it adds what the bus saw: bytes, commands, address windows, DMA
// starts, card reads; the counters of the LCD stream in the Core; and where
// the CPU was, sampled once per microsecond of model time.
import { execFileSync, spawnSync } from "node:child_process";
import { cpSync, existsSync, openSync, mkdirSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { homedir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { panelHook, panelVerdict } from "./panel-check.mjs";

const here = dirname(fileURLToPath(import.meta.url)), repo = resolve(here, "../..");
const [mediaArg, sdArg, outArg, groups, json = "{}"] = process.argv.slice(2);
if (!groups) throw Error("usage: bench-model.mjs MEDIA_DIR SD_DIR OUT_DIR GROUPS [JSON]");
const media = resolve(mediaArg), out = resolve(outArg);
const options = { latencyUs: 500, nextUs: 100, spc: 64, fat: 16, layout: "contiguous", ...JSON.parse(json) };
const model = [process.env.M6_RP2350_MODEL, join(repo, "../phase5-rp2350js/dist/cjs")].find(p => p && existsSync(p));
if (!model) throw Error("set M6_RP2350_MODEL to the RP2350JS dist/cjs directory");
const chains = join(process.env.RUSTUP_HOME ?? join(homedir(), ".rustup"), "toolchains"), channel = /channel\s*=\s*"([^"]+)"/.exec(readFileSync(join(repo, "rust-toolchain.toml"), "utf8"))[1];
const bin = join(chains, readdirSync(chains).find(n => n.startsWith(channel + "-")), "lib/rustlib"), exe = process.platform === "win32" ? ".exe" : "";
const nmTool = readdirSync(bin).map(t => join(bin, t, "bin/llvm-nm" + exe)).find(existsSync);
rmSync(out, { recursive: true, force: true });
mkdirSync(out, { recursive: true });
cpSync(resolve(sdArg), join(out, "sd"), { recursive: true });
writeFileSync(join(out, "sd/data/BENCH.CFG"), groups);
const flash = join(out, "flash.bin"), nm = join(out, "core.nm");
execFileSync(process.execPath, [join(repo, "scripts/app15/product-model-image.mjs"), media, flash], { stdio: "ignore" });
writeFileSync(nm, execFileSync(nmTool, ["-S", "-C", join(media, "core.elf")], { maxBuffer: 1 << 26 }));

let s = readFileSync(join(repo, "scripts/app15/test-product-lifecycle.mjs"), "utf8").replaceAll("\r\n", "\n");
s = s.replace(/from "\.\.\/([^"]+)"/g, (_, f) => `from "${pathToFileURL(join(repo, "scripts", f))}"`);
const swap = (a, b) => { if (s.split(a).length !== 2) throw Error("patch does not fit: " + a); s = s.replace(a, () => b); };
swap("const [model, elf,", `import { writeFileSync } from "node:fs";
import { deflateSync, crc32 } from "node:zlib";
import { SprSd } from ${JSON.stringify(pathToFileURL(join(repo, "scripts/spr/spr-sd.mjs")).href)};
import psramPeer from ${JSON.stringify(pathToFileURL(join(repo, "scripts/psram-qpi-peer.cjs")).href)};
const opt = ${JSON.stringify(options)}, OUT = ${JSON.stringify(out)};
const [model, elf,`);
swap("new VirtualSd(chip, fat16(sdDir), { sharedBoard: true, writable: process.env.SD_WRITABLE === \"1\" })", "new SprSd(chip, fat16(sdDir), { writable: true, wire: true, latencyUs: opt.latencyUs, nextUs: opt.nextUs, programUs: opt.programUs, programNextUs: opt.programNextUs })");
swap("if (sd) sd.remove(); // inserted by the SD scenario", "if (sd) sd.insert();");
swap("chip.gpio[20].setInputValue(true); // Active-low card detect: no card yet.", `chip.gpio[20].setInputValue(true);
const psram = opt.psram ? psramPeer.attachPsram(chip, { present: opt.psram !== "absent" }) : undefined;`);
swap("spi.onTransmit = byte => {\n", `const bus = { bytes: 0, commands: 0, windows: 0, pixelBytes: 0, busyNs: 0 };
const lcdFire = () => spi.completeTransmit(0), lcdAlarm = chip.clock.createAlarm(Object.assign(lcdFire, { fire: lcdFire }));
spi.onTransmit = byte => {
  const dc = chip.gpio[14].outputValue, ns = 8e9 / (spi.clockFrequency || 75e6);
  bus.bytes++; bus.busyNs += ns; bus.hz = spi.clockFrequency;
  if (opt.panel) panel.byte(byte, dc);
  if (!dc) { bus.commands++; if (byte === 0x2c) bus.windows++; } else if (lcdWrite) bus.pixelBytes++;
`);
swap("let pixels = 0;\n", "const REPO = " + JSON.stringify(repo) + ";\n" + readFileSync(join(here, "panel.js"), "utf8") + "let pixels = 0;\n");
swap("  else if (lcdWrite) pixels++;\n  spi.completeTransmit(0);", "  else if (lcdWrite) pixels++;\n  lcdAlarm.schedule(ns);");
swap("const execute = cpu.executeInstruction.bind(cpu);", `const execute = cpu.executeInstruction.bind(cpu);
// Functions of the Core, sorted; everything else by region.
const functions = nm.map(l => /^([0-9a-f]{8}) ([0-9a-f]{8}) [tT] (.*)$/.exec(l)).filter(Boolean).map(m => [parseInt(m[1], 16) & ~1, parseInt(m[2], 16), m[3]]).filter(f => f[1]).sort((a, b) => a[0] - b[0]);
const nameCache = new Map();
function where(pc) {
  if (nameCache.has(pc)) return nameCache.get(pc);
  let lo = 0, hi = functions.length - 1, name;
  while (lo <= hi) { const m = lo + hi >> 1, f = functions[m]; if (pc < f[0]) hi = m - 1; else if (pc >= f[0] + f[1]) lo = m + 1; else { name = f[2]; break; } }
  name ??= pc < 0x8000 ? "(boot ROM)" : pc >= 0x20020000 && pc < 0x20028000 ? "(service XSV)" : pc >= 0x20028000 ? "(application)" : "(other)";
  nameCache.set(pc, name); return name;
}
const PROF = symbol(/::spi_stream::PROF$/), stream = () => [0, 1, 2, 3].map(i => chip.readUint32(PROF + 4 + i * 4));
let profRaw;
let win, sampleAt = 0;
const results = [];
function snap() {
  return { us: chip.clock.micros, ...bus, sdReads: sd.reads, sdRuns: sd.runs, sdBytes: sd.exchanges, sdWrites: sd.writes, stream: Array.from({ length: 7 }, (_, i) => chip.readUint32(PROF + i * 4)), instructions: probe.instructions,
    calls: { ...apiCount }, psram: psram && { ...psram.stats(), violations: psram.stats().violations.length } };
}
const apiCount = {};
function benchLog(text) {
  if (text.startsWith("BENCH> ")) { win = { name: text.slice(7).trim(), from: snap(), at: {} }; probe.feedGapMaxUs = 0; irq.max = 0; }
  else if (text.startsWith("BENCH< ") && win) {
    const a = win.from, b = snap(), d = k => b[k] - a[k], total = Object.values(win.at).reduce((x, y) => x + y, 0);
    const calls = {}; for (const k in b.calls) if (b.calls[k] !== (a.calls[k] ?? 0)) calls[k] = b.calls[k] - (a.calls[k] ?? 0);
    const top = Object.entries(win.at).sort((x, y) => y[1] - x[1]).slice(0, 24).map(([n, v]) => [n.replaceAll("littledors_", ""), +(100 * v / total).toFixed(1)]);
    const row = { test: win.name, line: text.trim(), us: Math.round(d("us")), lcdBytes: d("bytes"), pixelBytes: d("pixelBytes"), commands: d("commands"), windows: d("windows"), lcdWireUs: Math.round(d("busyNs") / 1000), lcdHz: b.hz,
      stream: b.stream.map((v, i) => v - a.stream[i] >>> 0), sdReads: d("sdReads"), sdRuns: d("sdRuns"), sdBytes: d("sdBytes"), sdWrites: d("sdWrites"), calls, feedGapUs: Math.round(probe.feedGapMaxUs), irqMaxUs: +irq.max.toFixed(1), top };
    if (psram) row.psram = Object.fromEntries(["reads", "writes", "bytesRead", "bytesWritten", "violations"].map(k => [k, b.psram[k] - a.psram[k]]).concat([["csByKind", b.psram.csByKind]]));
    if (opt.panel) row.panel = { compared: panel.compared, transfers: panel.transfers, wrong: panel.wrong.length, first: panel.wrong[0] };
    results.push(row); console.log(JSON.stringify(row)); win = undefined;
  } else if (/^BENCH/.test(text)) { results.push({ note: text.trim() }); console.log(text.trim()); }
}
// The longest time with interrupts masked (PRIMASK), in model time.
const irq = { max: 0, from: 0 };`);
swap("  const pc = cpu.PC;\n  probe.instructions++;", `  const pc = cpu.PC;
  probe.instructions++;
  if (win && chip.clock.micros >= sampleAt) { const n = where(pc); win.at[n] = (win.at[n] ?? 0) + Math.min(chip.clock.micros - (sampleAt - 1), 50); sampleAt = chip.clock.micros + 1; }
  { const masked = cpu.regs.primask ?? cpu.PM; if (masked && !irq.from) irq.from = chip.clock.micros; else if (!masked && irq.from) { irq.max = Math.max(irq.max, chip.clock.micros - irq.from); irq.from = 0; } }`);
swap("    const status = registers[0] | 0;\n    imeObserve(pendingApi, status);", `    const status = registers[0] | 0;
${options.panel ? panelHook.trimStart() : "imeObserve(pendingApi, status);"}
    if (session.path !== HOME) { const k = operation.toString(16); apiCount[k] = (apiCount[k] ?? 0) + 1; if (operation === 1 && length < 200) benchLog(readBytes(input, length).toString("latin1")); }`);
swap("  if (scenario === \"littwren\") yield* littwren();\n", `  if (scenario === "bench") {
    const start = sessions.length;
    yield* press(K.f2, "z"); yield* press(K.enter);
    // A benchmark that draws nothing leaves its text up until a key (Core, print-only apps).
    yield* usb.wait("benchmark end", () => results.some(r => r.note === "BENCH. end") || (session.path === HOME && since(start).length > 1));
    yield* settle(300);
    if (session.path !== HOME) yield* press(K.enter);
    yield* usb.wait("home after the benchmark", () => session.path === HOME && since(start).length > 1);
    const child = sessions[start];
    writeFileSync(OUT + "/result.json", JSON.stringify({ opt, results, pspUsed: child.pspTop - child.pspLow, guard: child.guardIntact, underruns: child.underruns, psram: psram?.stats(), arena: arenaFree(), ...probeReport() }, null, 1));
    assert.ok(results.some(r => r.note === "BENCH. end"), "benchmark did not finish");
  }
`);
if (options.panel) swap("const test = exercise();", "function* checked() { yield* exercise(); " + panelVerdict + " }\nconst test = checked();");
writeFileSync(join(out, "run.mjs"), s);
const t = Date.now();
const raw = openSync(join(out, "raw.txt"), "w"); // can be followed while it runs
const run = spawnSync(process.execPath, [join(out, "run.mjs"), model, join(media, "core.elf"), join(media, "system.lfs"), flash, nm, join(out, "sd"), "bench"], { stdio: ["ignore", raw, raw],
  env: { ...process.env, SD_CLUSTER_SECTORS: String(options.spc), SD_FAT: String(options.fat), SD_LAYOUT: options.layout } });
const text = readFileSync(join(out, "raw.txt"), "utf8").split(/\r?\n/).filter(l => !/Unimplemented|PLL write|^\{"beat"/.test(l)).join("\n");
const verdict = `bench ${groups} rc=${run.status} wall=${Math.round((Date.now() - t) / 1000)}s`;
writeFileSync(join(out, "log.txt"), text + `\n${verdict}\n`);
rmSync(flash, { force: true });
rmSync(join(out, "raw.txt"), { force: true });
rmSync(join(out, "sd"), { recursive: true, force: true });
console.log(verdict);
process.exitCode = run.status ?? 1;
