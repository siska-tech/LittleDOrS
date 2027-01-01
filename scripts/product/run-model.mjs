// SPDX-License-Identifier: Apache-2.0
// Product integration: run one scenario of a product medium in the RP2350
// instruction model. Model evidence, never a hardware result.
//   node scripts/product/run-model.mjs MEDIA_DIR SD_DIR|- OUT_DIR SCENARIO
//   MEDIA_DIR: core.elf system.lfs usbfile.extent imejp-sd.extent SHA256SUMS
//   LITTLEDORS_PRODUCT_VERSION overrides the expected console banner version (default 0.1.2).
//   SCENARIO: paths | littwren | sd | ime    (scripts/app15, unchanged)
//             screen-littwren | screen-command | screen-native | screen-demos | screen-memory   (screen.js)
//             ime-notes   (second half of ime: Notes, then no card. Needs a
//             card with /data/NOTE001.TXT, as ime does)
//             paths-sheet | paths-organizer   (parts 2-4 and 5 of paths; the
//             first needs a test medium with /data/report.csv)
//             game:/sd/bin/NAME.xap:INITIAL   (screen.js; card in from the start)
//             screen-boot (how long the home screen takes to appear; card in)
//             save-editor | save-notes | save-sheet | save-organizer |
//             save-settings | save-again (the card of save-settings) | save-sorcery | save-dirty | save-pull   (save.js; the
//             card of a run is left in OUT_DIR/card.img, and SD_DIR may be
//             such an image)
// The card is SprSd (scripts/spr): the Core reads runs of sectors with CMD18.
// "screen-*" adds a panel decoder: it rebuilds the GRAM of the LCD from the
// bytes on SPI1 and reads the terminal back cell by cell with the real font.
import { execFileSync, spawnSync } from "node:child_process";
import { existsSync, mkdirSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { homedir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { panelHook, panelVerdict } from "./panel-check.mjs";

const here = dirname(fileURLToPath(import.meta.url)), repo = resolve(here, "../..");
const [mediaArg, sdArg, outArg, scenario] = process.argv.slice(2);
if (!scenario) throw Error("usage: run-model.mjs MEDIA_DIR SD_DIR|- OUT_DIR SCENARIO");
const media = resolve(mediaArg), sd = sdArg === "-" ? "-" : resolve(sdArg), out = resolve(outArg);
const model = [process.env.M6_RP2350_MODEL, join(repo, "../phase5-rp2350js/dist/cjs"), join(repo, "target/phase5-rp2350js/dist/cjs")].find(p => p && existsSync(p));
if (!model) throw Error("set M6_RP2350_MODEL to the RP2350JS dist/cjs directory");
const chains = process.env.RUSTUP_HOME ?? join(homedir(), ".rustup"), channel = /channel\s*=\s*"([^"]+)"/.exec(readFileSync(join(repo, "rust-toolchain.toml"), "utf8"))[1];
const chain = readdirSync(join(chains, "toolchains")).find(n => n.startsWith(channel + "-"));
const bin = join(chains, "toolchains", chain, "lib/rustlib"), exe = process.platform === "win32" ? ".exe" : "";
const nmTool = readdirSync(bin).map(t => join(bin, t, "bin/llvm-nm" + exe)).find(existsSync);
if (!nmTool) throw Error("llvm-nm not found: rustup component add llvm-tools");
rmSync(out, { recursive: true, force: true });
mkdirSync(out, { recursive: true });
const flash = join(out, "flash.bin"), nm = join(out, "core.nm");
execFileSync(process.execPath, [join(repo, "scripts/app15/product-model-image.mjs"), media, flash], { stdio: "ignore" });
if (process.env.INSTALL_UF2) {
  // A used board: old data everywhere, then the installer file on top. The
  // file must bring everything that the start needs.
  const image = Buffer.alloc(4 << 20), uf2 = readFileSync(process.env.INSTALL_UF2);
  let x = 0x2545f491;
  for (let i = 0; i < image.length; i += 4) { x ^= x << 13; x ^= x >>> 17; x ^= x << 5; image.writeInt32LE(x | 0, i); }
  for (let p = 0; p < uf2.length; p += 512) uf2.copy(image, uf2.readUInt32LE(p + 12) - 0x10000000, p + 32, p + 288);
  writeFileSync(flash, image);
}
writeFileSync(nm, execFileSync(nmTool, ["-S", "-C", join(media, "core.elf")], { maxBuffer: 1 << 26 }));

let s = readFileSync(join(repo, "scripts/app15/test-product-lifecycle.mjs"), "utf8").replaceAll("\r\n", "\n");
s = s.replace(/from "\.\.\/([^"]+)"/g, (_, f) => `from "${pathToFileURL(join(repo, "scripts", f))}"`);
const swap = (a, b) => { if (s.split(a).length !== 2) throw Error("patch does not fit: " + a); s = s.replace(a, () => b); };
swap("const [model, elf,", `import { SprSd } from ${JSON.stringify(pathToFileURL(join(repo, "scripts/spr/spr-sd.mjs")).href)};
const [model, elf,`);
swap("new VirtualSd(chip, fat16(sdDir), {", "new SprSd(chip, fat16(sdDir), {");
if (process.env.INSTALL_UF2) swap('assert(snapshot.subarray(0, 0x40000).equals(chip.flash.subarray(0, 0x40000)), "FLASH does not hold the ELF");',
  'for (let i = 0; i < 0x40000; i++) assert(chip.flash[i] === 0xff || chip.flash[i] === snapshot[i], "FLASH does not hold the ELF");');
const [, gamePath, gameKey] = /^game:([^:]+):(.)$/.exec(scenario) ?? [];
const saving = scenario.startsWith("save-"), boot = scenario === "screen-boot";
if (saving) swap("new SprSd(chip, fat16(sdDir), {", "new SprSd(chip, sdDir.endsWith(\".img\") ? readFileSync(sdDir) : fat16(sdDir), {");
if (gamePath || saving || boot) swap("sharedBoard: true, writable: process.env.SD_WRITABLE === \"1\" }", "sharedBoard: true, writable: true, wire: true, latencyUs: Number(process.env.SD_LATENCY_US ?? 500), nextUs: 100, programUs: Number(process.env.SD_PROGRAM_US ?? 0), programNextUs: Number(process.env.SD_PROGRAM_NEXT_US ?? process.env.SD_PROGRAM_US ?? 0) }");
if (gamePath || saving || boot) swap("if (sd) sd.remove(); // inserted by the SD scenario", "if (sd) sd.insert();");
if (scenario.startsWith("screen-") || gamePath || saving) {
  swap("const [model, elf,", `import { writeFileSync } from "node:fs";
import { deflateSync, crc32 } from "node:zlib";
const OUT = ${JSON.stringify(out)}, REPO = ${JSON.stringify(repo)};
const [model, elf,`);
  swap("spi.onTransmit = byte => {\n", "spi.onTransmit = byte => {\n  panel.byte(byte, chip.gpio[14].outputValue);\n");
  swap("let pixels = 0;\n", readFileSync(join(here, "panel.js"), "utf8") + "let pixels = 0;\n");
  swap("    imeObserve(pendingApi, status);", panelHook);
  swap("const test = exercise();", "function* checked() { " + (scenario === "screen-status" ? "yield* startUp(); " : boot ? "yield* startTimes(); " : "") + "yield* exercise(); " + panelVerdict + " }\nconst test = checked();");
  swap("function* exercise() {", readFileSync(join(here, "screen.js"), "utf8") + readFileSync(join(here, "save.js"), "utf8") + "function* exercise() {");
  swap('  if (scenario === "littwren") yield* littwren();\n', '  if (scenario === "littwren") yield* littwren();\n  if (scenario.startsWith("screen-")) yield* screenScenario(scenario.slice(7));\n  if (scenario.startsWith("game:")) yield* gameScenario(scenario);\n  if (scenario.startsWith("save-")) { yield* saveScenario(scenario.slice(5)); writeFileSync(OUT + "/card.img", sd.image); }\n');
}
if (scenario === "ime-notes") {
  // The Editor still opens the engine once: Notes must get a new generation.
  const from = s.indexOf('  const pre = yield* romaji("nihongo");'), to = s.indexOf("  // Leave: Editor -> Files -> SM;");
  if (from < 0 || to < from) throw Error("ime scenario changed");
  s = s.slice(0, from) + s.slice(to);
}
const cut = (a, b) => {
  const from = s.indexOf(a), to = s.indexOf(b, from);
  if (from < 0 || to < from) throw Error("paths scenario changed");
  s = s.slice(0, from) + s.slice(to);
};
if (scenario.startsWith("paths-")) {
  cut("  // 1. SM -> Calc -> SM", scenario === "paths-sheet" ? "  // 2. SM -> Files -> SM" : "  // 5. Organizer -> Notes");
  if (scenario === "paths-organizer") swap("  // 5. Organizer -> Notes", "  let start;\n  // 5. Organizer -> Notes");
  else { swap("  // 2. SM -> Files -> SM", "  let start;\n  // 2. SM -> Files -> SM"); cut("  // 5. Organizer -> Notes", "  yield* littwren();\n}"); }
  swap("  yield* littwren();\n}", "}"); // the littwren scenario is its own run
}
writeFileSync(join(out, "run.mjs"), s);
const t = Date.now();
const run = spawnSync(process.execPath, [join(out, "run.mjs"), model, join(media, "core.elf"), join(media, "system.lfs"), flash, nm, sd, scenario === "ime-notes" ? "ime" : scenario.startsWith("paths-") ? "paths" : scenario], { encoding: "utf8", maxBuffer: 1 << 28,
  env: { ...process.env, ...(scenario.startsWith("ime") ? { SD_WRITABLE: "1" } : {}), ...(gamePath || saving || boot ? { SD_CLUSTER_SECTORS: process.env.SD_CLUSTER_SECTORS ?? "64" } : {}) } });
const text = (run.stdout + run.stderr).split(/\r?\n/).filter(l => !/Unimplemented|PLL write|^\{"beat"/.test(l)).join("\n");
const verdict = `${scenario} rc=${run.status} wall=${Math.round((Date.now() - t) / 1000)}s`;
writeFileSync(join(out, "log.txt"), text + `\n${verdict}\n`);
rmSync(flash, { force: true });
console.log(verdict);
process.exitCode = run.status ?? 1;
