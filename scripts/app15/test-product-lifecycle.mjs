// SPDX-License-Identifier: Apache-2.0
// APP-15/17: the product media on the lifecycle Core in the RP2350
// instruction model (RP2350JS + the existing model corrections). HOME starts
// the System Manager; keys are injected at the same raw keyboard boundary as
// scripts/test-stage4a-rp2350.mjs (from which the boot, correction, session
// and resource code is reused). An optional FAT16 card is built from the
// APP-16 SD kit. Model evidence only: no hardware result is implied.
//
// usage: node scripts/app15/test-product-lifecycle.mjs MODEL ELF MEDIA FLASH LLVM_NM SD_DIR|- [SCENARIO]
//   SCENARIO: all (default) | paths | sd
import assert from "node:assert/strict";
import { readFileSync, readdirSync, statSync } from "node:fs";
import { join } from "node:path";
import { bootModel } from "../diagnose-pico2-boot.cjs";
import { UsbDeviceTest } from "../emulate-usb-device.mjs";
import { VirtualSd } from "../emulate-sd.mjs";
import {
  correctModelByteExclusive, correctModelDmaPacing, correctModelLocalSev,
  correctModelSbcs, correctModelThumbAddPc,
} from "../rp2350-maintenance-model.mjs";

const [model, elf, volume, flashPath, symbolPath, sdDir = "-", scenario = "all"] = process.argv.slice(2);
assert(model && elf && volume && flashPath && symbolPath,
  "usage: node test-product-lifecycle.mjs MODEL ELF MEDIA FLASH LLVM_NM SD_DIR|- [all|paths|sd]");
const snapshot = readFileSync(flashPath);
assert.equal(snapshot.length, 4 * 1024 * 1024);
const media = readFileSync(volume);
assert(media.equals(snapshot.subarray(0x40000, 0x40000 + media.length)), "FLASH does not hold MEDIA");

const chip = bootModel(model, elf, volume, "--psm-and-sp", true);
assert(snapshot.subarray(0, 0x40000).equals(chip.flash.subarray(0, 0x40000)), "FLASH does not hold the ELF");
chip.flash.set(snapshot);
const cpu = chip.core0;
correctModelSbcs(cpu, chip);
correctModelThumbAddPc(cpu, chip);
correctModelByteExclusive(cpu, chip);
correctModelLocalSev(chip);
correctModelDmaPacing(chip);
chip.watchdog.timer.frequency = 1_000_000;
// PicoCalc V2.0: the detect switch is GPIO 22 (boards/picocalc/PRODUCT.IO.SYS).
// GPIO 20 is the PSRAM CS there; it stays high, so a medium that names it
// never sees a card. SD_DETECT_GPIO=20 is for media made before that fix.
const sdDetect = Number(process.env.SD_DETECT_GPIO ?? 22);
chip.gpio[sdDetect].setInputValue(true);
chip.gpio[20].setInputValue(true); // Active-low card detect: no card yet.
const readDone = chip.usbCtrl.endpointReadDone.bind(chip.usbCtrl);
chip.usbCtrl.endpointReadDone = (ep, bytes) => readDone(ep, bytes, bytes.length);
const usb = new UsbDeviceTest(chip, null);
let reset = false;
chip.watchdog.onWatchdogTrigger = () => { reset = true; };

// ---- SD card: FAT16 superfloppy from the SD kit (8.3 names) ----
// The SD Association formatter uses 32 KiB clusters for 256 MB-32 GB cards.
// The shared VirtualSd reports 64 MiB (CSD), and FAT16 needs >= 4085 clusters,
// so the default here is 8 KiB (16 sectors): four times smaller than a
// standard card, a conservative case for FAT chain walks. SD_CLUSTER_SECTORS=1
// keeps the former 512 B-cluster fixture, where the Core's stateless path read
// re-walks a long FAT chain on every call (APP-17 finding, REQ-08).
const clusterSectors = Number(process.env.SD_CLUSTER_SECTORS ?? 16);
// APP-20: SD_FAT=32 builds FAT32 (>= 65525 clusters); SD_LAYOUT=interleave
// allocates the files of the kit one cluster at a time in turn, so every
// file is fragmented. The card is as large as the geometry needs (the
// virtual CSD follows the image size).
const fatBits = Number(process.env.SD_FAT ?? 16);
const layout = process.env.SD_LAYOUT ?? "contiguous";
function fat16(root) {
  const spc = clusterSectors;
  assert([1, 2, 4, 8, 16, 32, 64].includes(spc), "SD_CLUSTER_SECTORS");
  assert([16, 32].includes(fatBits) && ["contiguous", "interleave"].includes(layout), "SD_FAT / SD_LAYOUT");
  const fat32 = fatBits === 32;
  const clusters = fat32 ? 65600 : spc === 1 ? 8090 : 4200; // FAT16 4085..65524, FAT32 >= 65525
  const width = fat32 ? 4 : 2;
  const fatStart = fat32 ? 32 : 1, fatSectors = Math.ceil((clusters + 2) * width / 512);
  const rootStart = fatStart + 2 * fatSectors, dataStart = rootStart + (fat32 ? 0 : 32);
  const sectors = dataStart + clusters * spc;
  const bytes = Buffer.alloc(sectors * 512);
  bytes.set([0xeb, 0x3c, 0x90]);
  bytes.write("MSDOS5.0", 3);
  bytes.writeUInt16LE(512, 11);
  bytes[13] = spc;
  bytes.writeUInt16LE(fatStart, 14);
  bytes[16] = 2;
  bytes[21] = 0xf8;
  if (fat32) {
    bytes.writeUInt32LE(sectors, 32);
    bytes.writeUInt32LE(fatSectors, 36);
    bytes.writeUInt32LE(2, 44); // root directory cluster
    bytes[64] = 0x80;
    bytes[66] = 0x29;
    bytes.write("APP20 SDKIT", 71);
    bytes.write("FAT32   ", 82);
  } else {
    bytes.writeUInt16LE(512, 17);
    if (sectors < 0x10000) bytes.writeUInt16LE(sectors, 19); else bytes.writeUInt32LE(sectors, 32);
    bytes.writeUInt16LE(fatSectors, 22);
    bytes[36] = 0x80;
    bytes[38] = 0x29;
    bytes.write("APP16 SDKIT", 43);
    bytes.write("FAT16   ", 54);
  }
  bytes.writeUInt16LE(0xaa55, 510);
  const eoc = fat32 ? 0x0fffffff : 0xffff;
  const fat = [fat32 ? 0x0ffffff8 : 0xfff8, eoc];
  let next = 2;
  const sector = cluster => dataStart + (cluster - 2) * spc;
  function alloc() { return next++; }
  function link(list) { list.forEach((c, i) => { fat[c] = i === list.length - 1 ? eoc : list[i + 1]; }); return list[0]; }
  function name83(name) {
    const [stem, ext = "", more] = name.toUpperCase().split(".");
    return more === undefined && stem.length <= 8 && ext.length <= 3 && /^[A-Z0-9_-]+$/.test(stem + ext) ? stem.padEnd(8) + ext.padEnd(3) : null;
  }
  // A name that does not fit gets a short alias and VFAT entries before it,
  // the last part of the name first, as a computer writes them.
  function longName(name, n, slotAt) {
    const parts = name.toUpperCase().split("."), ext = parts.length > 1 ? parts.pop() : "";
    const alias = (parts.join("").replace(/[^A-Z0-9_-]/g, "_").slice(0, 6) + "~" + n).padEnd(8) + ext.slice(0, 3).padEnd(3);
    let sum = 0;
    for (const c of Buffer.from(alias)) sum = ((sum & 1) << 7) + (sum >> 1) + c & 0xff;
    const count = Math.ceil(name.length / 13);
    for (let i = 0; i < count; i++) {
      const at = slotAt(i), part = count - i;
      bytes[at] = part | (i ? 0 : 0x40); bytes[at + 11] = 0x0f; bytes[at + 13] = sum;
      [1, 3, 5, 7, 9, 14, 16, 18, 20, 22, 24, 28, 30].forEach((o, k) => {
        const p = (part - 1) * 13 + k;
        bytes.writeUInt16LE(p < name.length ? name.charCodeAt(p) : p === name.length ? 0 : 0xffff, at + o);
      });
    }
    return [alias, count];
  }
  function entry(at, name, attr, cluster, size) {
    bytes.write(name, at, "ascii");
    bytes[at + 11] = attr;
    bytes.writeUInt16LE(cluster >>> 16, at + 20);
    bytes.writeUInt16LE(cluster & 0xffff, at + 26);
    bytes.writeUInt32LE(size, at + 28);
  }
  // Pass 1: directories get one cluster each; files are queued.
  const files = [];
  function directory(path, at, parent) {
    const names = readdirSync(path).sort();
    let used = parent === undefined ? 0 : 2, aliases = 0;
    names.forEach(name => {
      const full = join(path, name);
      let short = name83(name);
      if (!short) { const first = used, [alias, count] = longName(name, ++aliases, i => at(first + i)); short = alias; used += count; }
      const slot = at(used++);
      if (statSync(full).isDirectory()) {
        const cluster = link([alloc()]);
        entry(slot, short, 0x10, cluster, 0);
        const base = sector(cluster) * 512;
        entry(base, ".          ", 0x10, cluster, 0);
        entry(base + 32, "..         ", 0x10, parent ?? 0, 0);
        directory(full, index => base + index * 32, cluster);
      } else {
        const data = readFileSync(full);
        files.push({ slot, name: short, data, need: Math.max(1, Math.ceil(data.length / (512 * spc))), list: [] });
      }
    });
  }
  let rootAt;
  if (fat32) {
    const rootCluster = link([alloc()]);
    assert.equal(rootCluster, 2);
    rootAt = index => sector(2) * 512 + index * 32;
  } else {
    rootAt = index => rootStart * 512 + index * 32;
  }
  directory(root, rootAt);
  // Pass 2: data clusters, contiguous per file or interleaved across files.
  if (layout === "interleave") {
    for (let open = files.filter(f => f.list.length < f.need); open.length; open = files.filter(f => f.list.length < f.need)) {
      for (const f of open) f.list.push(alloc());
    }
  } else {
    for (const f of files) for (let i = 0; i < f.need; i++) f.list.push(alloc());
  }
  for (const f of files) {
    entry(f.slot, f.name, 0x20, link(f.list), f.data.length);
    f.list.forEach((c, i) => f.data.copy(bytes, sector(c) * 512, i * 512 * spc, Math.min(f.data.length, (i + 1) * 512 * spc)));
  }
  assert(next - 2 <= clusters, "SD kit larger than the fixture");
  for (const start of [fatStart, fatStart + fatSectors]) {
    fat.forEach((value, cluster) => {
      if (fat32) bytes.writeUInt32LE(value ?? 0, start * 512 + cluster * 4);
      else bytes.writeUInt16LE(value ?? 0, start * 512 + cluster * 2);
    });
  }
  return bytes;
}
const sd = sdDir === "-" ? null : new VirtualSd(chip, fat16(sdDir), { sharedBoard: true, writable: process.env.SD_WRITABLE === "1" });
if (sd && sd.detect === 20) { chip.gpio[20].setInputValue(true); sd.detect = sdDetect; }
if (sd) sd.remove(); // inserted by the SD scenario

// ---- LCD, audio, input observation (as test-stage4a-rp2350.mjs) ----
let pixels = 0;
let lcdWrite = false;
const spi = chip.spi[1];
spi.onTransmit = byte => {
  if (!chip.gpio[14].outputValue) lcdWrite = byte === 0x2c;
  else if (lcdWrite) pixels++;
  spi.completeTransmit(0);
};
let samples = 0, nonSilent = 0;
const pwm = chip.pwm;
const writePwm = pwm.writeUint32.bind(pwm);
pwm.writeUint32 = (offset, value) => {
  if (offset === 5 * 0x14 + 0x0c) {
    samples++;
    if (value !== 0x007d007d) nonSilent++;
  }
  return writePwm(offset, value);
};

const nm = readFileSync(symbolPath, "utf8").split(/\r?\n/);
function symbol(pattern) {
  const row = nm.find(line => pattern.test(line));
  assert(row, "Missing ELF symbol " + pattern);
  return Number.parseInt(row, 16);
}
const symbols = {
  rawKey: symbol(/::picocalc_console::raw_key$/),
  foregroundStart: symbol(/::interactive::Session>::start$/),
  foregroundCall: symbol(/::interactive::Session>::call$/),
  invokeReturn: symbol(/::thumb_entry::enter$/) + 0x36,
  invoke: symbol(/::thumb_entry::invoke$/),
  appDispatch: symbol(/::native_probe::dispatch_on_msp$/),
  vfsRetire: symbol(/::vfs_abi::try_retire$/),
  vfsVolume: symbol(/::storage::VOLUME$/),
  xipLeases: symbol(/::capsule::XIP_LEASES$/),
  arena: symbol(/::load_arena::ARENA$/),
  arenaStart: symbol(/ __ld_general_start$/),
  arenaEnd: symbol(/ __ld_expanded_shell_start$/),
  mirror: symbol(/::display_abi::mirror$/),
};
assert.equal(chip.readUint16(symbols.invokeReturn - 2), 0x47a0, "unexpected PSP trampoline");

// VFS open-file slot: 0x230 B up to APP-19, 0x240 B with the REQ-08 read
// cursor (APP-20), told apart by the size of storage::VOLUME when the symbol
// file has sizes (llvm-nm -S). The owner is the slot's last word but four.
const vfsSlotBytes = (() => {
  if (process.env.LITTLEDORS_VFS_SLOT_BYTES) return Number(process.env.LITTLEDORS_VFS_SLOT_BYTES);
  const fields = nm.find(line => /::storage::VOLUME$/.test(line))?.split(/\s+/) ?? [];
  const size = fields.length >= 4 ? Number.parseInt(fields[1], 16) : undefined;
  assert(size === undefined || size === 4088 || size === 4152, "unknown VFS layout: VOLUME " + size);
  return size === 4152 ? 0x240 : 0x230;
})();
function resources() {
  const handles = [];
  for (let slot = 0; slot < 4; slot++) {
    const address = symbols.vfsVolume + 8 + slot * vfsSlotBytes;
    if (chip.readUint32(address) !== 2) handles.push({ slot, owner: chip.readUint32(address + vfsSlotBytes - 0x14) });
  }
  const leases = [];
  for (let slot = 0; slot < 6; slot++) {
    const address = symbols.xipLeases + 4 + slot * 8;
    if (chip.readUint32(address) === 1) {
      const value = chip.readUint32(address + 4);
      leases.push({ slot, bytes: value & 0x7fffffff, isolated: (value >>> 31) === 1 });
    }
  }
  return { handles, leases };
}
function arenaFree() {
  // 9 entries, or 10 in a Core whose SD IME borrows a dictionary cache.
  const entries = chip.readUint32(symbols.arena + 0x94) === symbols.arenaStart ? 9 : 10;
  const tail = symbols.arena + 4 + entries * 16;
  let previous = chip.readUint32(tail);
  const end = chip.readUint32(tail + 4);
  const count = chip.readUint32(tail + 8);
  assert(previous === symbols.arenaStart && end === symbols.arenaEnd && count <= entries, "unexpected Arena ledger");
  let total = 0, largest = 0;
  const live = [];
  for (let index = 0; index < count; index++) {
    const entry = symbols.arena + 4 + index * 16;
    const start = chip.readUint32(entry + 4);
    const limit = chip.readUint32(entry + 8);
    assert.equal(chip.readUint32(entry), 1, "live Arena allocation");
    live.push(limit - start);
    total += start - previous;
    largest = Math.max(largest, start - previous);
    previous = limit;
  }
  return { total: total + end - previous, largest: Math.max(largest, end - previous), live };
}

// ---- foreground sessions and key injection ----
const registers = cpu.regs.r;
let session, pendingCall, pendingApi, pendingRetire;
const sessions = [];
let keys = [];
let keysAfter = 0;
const execute = cpu.executeInstruction.bind(cpu);
// APP-20 probes: instructions, the lowest MSP, and the longest gap between
// watchdog feeds (the longest the Core ran without returning to its loop).
const probe = { instructions: 0, mspLow: 0xffffffff, feedGapMaxUs: 0, lastFeedUs: 0, feeds: 0 };
const mspTop = 0x20020000;
const writeWatchdog = chip.watchdog.writeUint32.bind(chip.watchdog);
chip.watchdog.writeUint32 = (offset, value) => {
  if (offset === 0x04) {
    const now = chip.clock.micros;
    if (probe.feeds++) probe.feedGapMaxUs = Math.max(probe.feedGapMaxUs, now - probe.lastFeedUs);
    probe.lastFeedUs = now;
  }
  return writeWatchdog(offset, value);
};
function probeWindow() {
  probe.instructions = 0;
  probe.mspLow = 0xffffffff;
  probe.feedGapMaxUs = 0;
  probe.feeds = 0;
}
function probeReport() {
  return { instructions: probe.instructions, mspUsed: probe.mspLow === 0xffffffff ? undefined : mspTop - probe.mspLow,
    feedGapMaxUs: Math.round(probe.feedGapMaxUs), feeds: probe.feeds };
}
cpu.executeInstruction = () => {
  const pc = cpu.PC;
  probe.instructions++;
  if (!cpu.regs.activeSpIsPsp()) {
    const sp = registers[13] >>> 0;
    if (sp < probe.mspLow && sp > 0x20000000) probe.mspLow = sp;
  }
  if (pc === symbols.rawKey) {
    registers[0] = registers[1] = 0;
    const key = keys[0];
    if (key && session?.init === 0 && chip.clock.micros >= keysAfter) {
      keys.shift();
      registers[0] = key.connect ? 1 : (key.native ? key.up ? 0x08000003 : 0x09000003 : 0x11000003) | (key.modifiers << 16) | (key.code << 8);
      registers[1] = Number(Boolean(key.cancel));
      keysAfter = chip.clock.micros + (key.delay ?? 120_000);
    }
    cpu.PC = registers[14] & ~1;
    return 1;
  }
  if (pc === symbols.foregroundStart) {
    const address = registers[1] >>> 0;
    const length = registers[2];
    assert(length > 0 && length < 256, "unexpected foreground path length");
    const path = Buffer.from(Array.from({ length }, (_, i) => chip.readUint8(address + i))).toString();
    session = { path, calls: {}, counts: {}, text: "", presents: 0, apiErrors: [], pspLow: 0xffffffff, startedUs: chip.clock.micros,
      startPixels: pixels, sdReads: sd?.reads ?? 0 };
    sessions.push(session);
  } else if (pc === symbols.foregroundCall && session) {
    pendingCall = { op: registers[1], returnPc: registers[14] & ~1 };
    session.counts[pendingCall.op] = (session.counts[pendingCall.op] ?? 0) + 1;
  } else if (pendingCall && pc === symbols.invoke && pendingCall.stackBottom === undefined) {
    pendingCall.stackBottom = chip.readUint32(registers[0] + 0x14);
    session.pspTop = chip.readUint32(registers[0] + 0x10);
  } else if (pendingCall && pc === symbols.invokeReturn) {
    session.pspLow = Math.min(session.pspLow, registers[13] >>> 0);
  } else if (pendingCall?.returnPc === pc) {
    if (pendingCall.op === 0) {
      session.init = registers[0] | 0;
      session.initUs = chip.clock.micros - session.startedUs;
    }
    if (pendingCall.stackBottom !== undefined) {
      session.guardIntact = chip.sram.subarray(pendingCall.stackBottom - 0x20000000,
        pendingCall.stackBottom - 0x20000000 + 32).every(value => value === 0xa5);
    }
    if (session.inject !== undefined && pendingCall.op === 3) {
      // Fault injection (abnormal exit): this EVENT reports the given error.
      session.injected = { op: 3, real: registers[0] | 0, reported: session.inject };
      registers[0] = session.inject >>> 0;
      session.inject = undefined;
    }
    session.calls[pendingCall.op] = registers[0] | 0;
    pendingCall = undefined;
  }
  if (pc === symbols.appDispatch && session) {
    pendingApi = { returnPc: registers[14] & ~1, operation: registers[1] >>> 0, input: registers[2] >>> 0,
      length: registers[3] >>> 0, output: chip.readUint32(registers[13]) };
    if (pendingCall) session.pspLow = Math.min(session.pspLow, registers[13] >>> 0);
  } else if (pendingApi?.returnPc === pc) {
    const { operation, input, length } = pendingApi;
    const status = registers[0] | 0;
    imeObserve(pendingApi, status);
    if (status === 0 && operation === 0x140000 && chip.readUint8(input + 2) === 3) {
      session.underruns = Math.max(session.underruns ?? 0, chip.readUint32(pendingApi.output + 20));
    }
    if (status === 0 && operation === 0x120000 && chip.readUint8(input + 2) === 3) {
      if (session.presents === 0) session.firstFrameUs = chip.clock.micros - session.startedUs;
      session.presents++;
    }
    if ((operation >>> 16) === 0x11) { const k = operation.toString(16) + ":" + status; session.inputOps ??= {}; session.inputOps[k] = (session.inputOps[k] ?? 0) + 1; }
    if (status < 0 && status !== -3 && session.apiErrors.length < 64) {
      const request = Array.from({ length: Math.min(length, 24) }, (_, i) => chip.readUint8(input + i));
      session.apiErrors.push({ operation: operation.toString(16), status, request: Buffer.from(request).toString("hex") });
    }
    pendingApi = undefined;
  }
  if (pc === symbols.mirror && session) {
    // display_abi::mirror(console, text, reset): the text the display shows.
    const address = registers[1] >>> 0, length = registers[2] >>> 0;
    if (length <= 4096) {
      session.text += Buffer.from(Array.from({ length }, (_, i) => chip.readUint8(address + i))).toString("latin1");
    }
    if (registers[3] & 1) session.clears = (session.clears ?? 0) + 1;
  }
  if (pc === symbols.vfsRetire && session) {
    pendingRetire = registers[14] & ~1;
  } else if (pc === pendingRetire) {
    session.vfsRetired = (registers[0] & 0xff) === 0xff;
    pendingRetire = undefined;
  }
  return execute();
};

const key = (code, modifiers = 0, delay) => ({ code: typeof code === "string" ? code.charCodeAt(0) : code, modifiers, delay });
const K = { enter: 13, esc: 0xb1, f2: 0x82, f6: 0x86, right: 0xb7, bs: 0x08 };
const HOME = "/bin/launcher.xap";

function* settle(ms) {
  const until = chip.clock.micros + ms * 1000;
  yield* usb.wait("settle " + ms + " ms", () => chip.clock.micros >= until);
}
function* ready(path, needFrame = true) {
  yield* usb.wait(path + " ready", () => session?.path === path &&
    (session.init < 0 || session.init === 0 && (!needFrame || session.presents > 0)));
  assert.equal(session.init, 0, path + " INIT failed: " + JSON.stringify(session));
  yield* settle(300);
}
function* press(...codes) {
  keys.push(...codes.map(code => typeof code === "object" ? code : key(code)));
  yield* usb.wait("keys delivered", () => keys.length === 0);
  yield* settle(250);
}
function* type(text) { yield* press(...[...text]); }
/** Esc until the foreground app is `to` (an app may need one Esc per level). */
function* leave(from, to, max = 4) {
  for (let i = 0; i < max && session.path === from; i++) {
    yield* press(K.esc);
    yield* settle(600);
  }
  yield* ready(to);
}
/** Leave the Editor or Notes with unsaved text: the product volumes are
 *  read-only, so the unsaved-changes question is answered y (discard). */
function* leaveDiscard(from, to, max = 4) {
  for (let i = 0; i < max && session.path === from; i++) {
    yield* press(K.esc);
    yield* settle(600);
    if (session.path === from) {
      yield* press("y");
      yield* settle(600);
    }
  }
  yield* ready(to);
}
function* pick(initial) {
  yield* press(K.f2, initial);
}

const evidence = { paths: [], sd: [], failures: [] };
let baseline;
function record(label, child, extra = {}) {
  const home = session;
  assert.equal(home.path, HOME);
  assert.equal(child.calls[5], 0, label + ": DEINIT");
  assert.ok(child.vfsRetired, label + ": VFS owner retired");
  assert.ok(child.guardIntact !== false, label + ": PSP guard");
  const now = { resources: resources(), arena: arenaFree() };
  assert.deepEqual(now.resources, baseline.resources, label + ": handle or lease left behind");
  assert.equal(now.arena.total, baseline.arena.total, label + ": Arena not fully reclaimed");
  const row = {
    label, child: child.path, initUs: child.initUs, firstFrameUs: child.firstFrameUs, presents: child.presents,
    psp: child.pspTop && child.pspLow !== 0xffffffff ? child.pspTop - child.pspLow : undefined,
    apiErrors: child.apiErrors, arenaAfter: now.arena, resources: now.resources, ...extra,
  };
  console.log(JSON.stringify(row));
  return row;
}
function since(start) { return sessions.slice(start); }

// ---- APP-21 (S-12): the real IMJP/IMVI services of the product media and
// the frozen CLP1 on SD, driven from the standard Text Editor and Notes.
// Text ABI records are read from POLL and counted at ACK (the frame layout
// of scripts/stage4c-ime-model.mjs: kind at 2, sequence at 8, length at
// 12, offset at 14, body from 20; kind 1 is a commit).
const IME = 0x150010;
const IMEOP = { SELECT: IME + 2, OPEN: IME + 5, SUBMIT: IME + 6, POLL: IME + 7, ACK: IME + 8, CAPS: IME + 0x20, EXTEND: IME + 0x21 };
const ime = { records: new Map(), acked: [], openings: [], selects: [], caps: [], extends: [], errors: [] };
function readBytes(address, length) {
  return Buffer.from(Array.from({ length }, (_, i) => chip.readUint8(address + i)));
}
/** Addresses in the 520 KiB SRAM where the UTF-8 bytes of text occur. */
function sramFind(text) {
  const needle = Buffer.from(text, "utf8"), found = [];
  const base = 0x20000000, size = 0x82000;
  const ram = Buffer.from(Array.from({ length: size }, (_, i) => chip.readUint8(base + i)));
  for (let at = ram.indexOf(needle); at >= 0 && found.length < 8; at = ram.indexOf(needle, at + 1)) found.push(base + at);
  return found;
}
function imeObserve({ operation, input, length, output }, status) {
  if (operation < IME || operation > IME + 0x21) return;
  if (status < 0 && status !== -3 && ime.errors.length < 32) ime.errors.push({ op: (operation - IME).toString(16), status, path: session?.path });
  if (operation === IMEOP.CAPS && status === 16) ime.caps.push({ sd: (chip.readUint8(output + 8) & 32) !== 0, path: session?.path });
  if (operation === IMEOP.SELECT && status === 0) ime.selects.push({ engine: chip.readUint32(input + 4), path: session?.path });
  if (operation === IMEOP.OPEN && status === 4) ime.openings.push({ generation: chip.readUint32(input + 4), path: session?.path });
  if (operation === IMEOP.EXTEND && status >= 0) ime.extends.push(chip.readUint8(input + 17));
  if (operation === IMEOP.POLL && status >= 20) {
    const frame = readBytes(output, status);
    const sequence = frame.readUInt32LE(8), offset = frame.readUInt16LE(14);
    let record = ime.records.get(sequence);
    if (offset === 0 || !record) {
      record = { kind: frame[2], sequence, body: Buffer.alloc(frame.readUInt16LE(12)) };
      ime.records.set(sequence, record);
    }
    frame.copy(record.body, offset, 20);
  }
  if (operation === IMEOP.ACK && status === 0) {
    const record = ime.records.get(chip.readUint32(input + 12));
    if (record) ime.acked.push({ kind: record.kind, text: record.body.toString(), path: session?.path });
  }
}

/** FAT16 root file read from the live card image (the editor's save). */
function fat16File(image, name) {
  const spc = image[13], reserved = image.readUInt16LE(14), fats = image[16];
  const rootEntries = image.readUInt16LE(17), fatSectors = image.readUInt16LE(22);
  const fatAt = reserved * 512, root = (reserved + fats * fatSectors) * 512;
  const data = root + rootEntries * 32;
  for (let i = 0; i < rootEntries; i++) {
    const at = root + i * 32;
    if (image[at] === 0) break;
    if (image.toString("latin1", at, at + 11) !== name || image[at] === 0xe5) continue;
    let cluster = image.readUInt16LE(at + 26), size = image.readUInt32LE(at + 28);
    const out = [];
    for (let guard = 0; size > 0 && cluster >= 2 && cluster < 0xfff8 && guard < 65536; guard++) {
      const start = data + (cluster - 2) * spc * 512, n = Math.min(size, spc * 512);
      out.push(image.subarray(start, start + n));
      size -= n;
      cluster = image.readUInt16LE(fatAt + cluster * 2);
    }
    return Buffer.concat(out);
  }
  return null;
}

const CTRL = 1;
function* keyAck(code, modifiers = 0, label = String(code)) {
  const before = ime.acked.length;
  keys.push(key(code, modifiers, 0));
  const until = chip.clock.micros + 6_000_000;
  yield* usb.wait("IME ACK after " + label, () => ime.acked.length > before || chip.clock.micros >= until);
  assert.ok(ime.acked.length > before, "no IME record after " + label + " " + JSON.stringify(ime.errors.slice(-4)));
  return ime.acked.at(-1);
}
function* romaji(text) { let last; for (const ch of text) last = yield* keyAck(ch); return last; }
function* imeOpen(label, wantSd) {
  const before = ime.openings.length;
  yield* press(key(" ", CTRL));
  const until = chip.clock.micros + 10_000_000;
  yield* usb.wait(label + " IMJP OPEN", () => ime.openings.length > before || chip.clock.micros >= until);
  assert.ok(ime.openings.length > before, label + ": IMJP did not open " + JSON.stringify(ime.errors.slice(-4)));
  if (wantSd !== undefined) assert.equal(ime.caps.at(-1)?.sd, wantSd, label + ": SD engine " + wantSd);
  return ime.openings.at(-1);
}
const commits = () => ime.acked.filter(r => r.kind === 1).map(r => r.text);

function* imeScenario() {
  assert(sd && sd.writable, "the IME scenario needs SD_DIR and SD_WRITABLE=1");
  sd.insert();
  yield* settle(1500);
  const result = { steps: [] };
  const step = (name, verdict, detail = {}) => { result.steps.push({ name, verdict, ...detail }); console.log(JSON.stringify({ ime: name, verdict, ...detail })); };
  // Files -> /sd/MEMO.TXT -> Text Editor.
  let start = sessions.length;
  yield* pick("f");
  yield* press(K.enter);
  yield* ready("/bin/files.xap");
  yield* type("sd");
  yield* press(K.enter);
  yield* type("memo");
  yield* press(K.enter);
  yield* ready("/bin/edit.xap");
  const editor = session;
  const original = fat16File(sd.image, "MEMO    TXT").toString();
  // Japanese on the SD dictionary: preedit, conversion, commit.
  const g1 = yield* imeOpen("Editor", true);
  const pre = yield* romaji("nihongo");
  const conv = yield* keyAck(" ", 0, "convert");
  const c1 = yield* keyAck(K.enter, 0, "commit");
  assert.equal(c1.kind, 1);
  assert.equal(c1.text, "日本語");
  step("Japanese preedit/convert/commit (SD CLP1)", "PASS", { preedit: pre.text, conversion: conv.text, commit: c1.text, generation: g1.generation });
  // Clause operations (extensions the engine reported), then cancel with Esc.
  yield* romaji("ashitanoasarenrakusuru");
  const whole = yield* keyAck(" ", 0, "convert clauses");
  const nextClause = yield* keyAck("f", CTRL, "next clause");
  const widen = yield* keyAck("u", CTRL, "widen");
  const narrow = yield* keyAck("n", CTRL, "narrow");
  const prevClause = yield* keyAck("b", CTRL, "previous clause");
  step("Clause move/widen/narrow", widen.text !== narrow.text || nextClause.text !== whole.text ? "PASS" : "PARTIAL",
    { whole: whole.text, nextClause: nextClause.text, widen: widen.text, narrow: narrow.text, prevClause: prevClause.text });
  // Partial commit (CommitPrefix), then commit the rest.
  const commitsBefore = commits().length;
  yield* keyAck("p", CTRL, "partial commit");
  yield* settle(600);
  const prefix = commits().slice(commitsBefore);
  const rest = yield* keyAck(K.enter, 0, "commit rest");
  step("Partial commit", prefix.length >= 1 && rest.kind === 1 ? "PASS" : "FAIL", { prefix, rest: rest.text });
  // Kanji panel: one-kanji candidates, move, commit.
  yield* romaji("kou");
  const panel = yield* keyAck("k", CTRL, "kanji panel");
  const panelNext = yield* keyAck(" ", 0, "panel next");
  const panelCommit = yield* keyAck(K.enter, 0, "panel commit");
  step("Kanji panel", [...panel.text].length === 1 && [...panelCommit.text].length === 1 ? "PASS" : "FAIL",
    { panel: panel.text, next: panelNext.text, commit: panelCommit.text });
  // Undo: the last commit (the panel kanji) is one undo unit.
  yield* press(key("z", CTRL));
  yield* settle(500);
  // Esc cancels a conversion back to the reading, a second Esc drops it.
  yield* romaji("ka");
  yield* keyAck(" ", 0, "convert ka");
  yield* press(K.esc);
  yield* settle(400);
  yield* press(K.esc);
  yield* settle(400);
  // Vietnamese Telex (IMVI), then direct input.
  const vBefore = ime.openings.length;
  yield* press(key("v", CTRL));
  const vUntil = chip.clock.micros + 10_000_000;
  yield* usb.wait("IMVI OPEN", () => ime.openings.length > vBefore || chip.clock.micros >= vUntil);
  yield* keyAck("a");
  yield* keyAck("w");
  const viet = yield* keyAck(K.enter, 0, "commit telex");
  step("Vietnamese Telex (IMVI)", viet.text === "ă" ? "PASS" : "FAIL", { commit: viet.text });
  yield* press(key("v", CTRL)); // back to direct input
  yield* settle(400);
  yield* type("Ab");
  // The document: the Editor's text buffer is searched for in the model's
  // SRAM (the commits, the Undo of the panel kanji, the direct input, then
  // the original text after the cursor at 0).
  yield* settle(600);
  const typed = c1.text + prefix.join("") + rest.text + viet.text + "Ab";
  const expected = typed + original;
  const document = sramFind(expected), withPanel = sramFind(c1.text + prefix.join("") + rest.text + panelCommit.text + viet.text + "Ab" + original);
  step("Commit in document, Undo, Direct", document.length > 0 && withPanel.length === 0 ? "PASS" : "FAIL",
    { expected, found: document.map(x => x.toString(16)), panelStillThere: withPanel.length > 0 });
  // Save: the product volumes are read-only (legacy-ro-mount; standard apps
  // do not write SD). The Editor refuses and the file is not changed.
  const writes0 = sd.writes;
  yield* press(key("s", CTRL));
  yield* settle(4000);
  const saved = fat16File(sd.image, "MEMO    TXT")?.toString();
  step("Save on a read-only product volume", sd.writes === writes0 && saved === original ? "PASS" : "FAIL",
    { sdWrites: sd.writes - writes0, file: saved });
  yield* press(K.esc); // dismiss the read-only message
  yield* settle(400);
  // Leave: Editor -> Files -> SM; the IME owner's leases and handles are gone.
  yield* leaveDiscard("/bin/edit.xap", "/bin/files.xap");
  assert.equal(editor.calls[5], 0, "Editor DEINIT");
  yield* leave("/bin/files.xap", HOME);
  const afterEditor = { resources: resources(), arena: arenaFree() };
  step("IME resources after the Editor", JSON.stringify(afterEditor.resources) === JSON.stringify(baseline.resources)
    && afterEditor.arena.total === baseline.arena.total ? "PASS" : "FAIL", afterEditor);
  // Notes from the Organizer: a new focus generation, the same engine choice.
  start = sessions.length;
  yield* pick("o");
  yield* press(K.enter);
  yield* ready("/bin/organizer.xap");
  yield* press(K.f6);
  yield* ready("/bin/notes.xap");
  // Notes keeps its notes in /sd/data: the card carries NOTE001.TXT there.
  // Enter opens it from the list.
  yield* settle(600);
  yield* press(K.enter);
  yield* settle(800);
  const g2 = yield* imeOpen("Notes", true);
  yield* romaji("ka");
  const ka = yield* keyAck(K.enter, 0, "commit ka");
  step("Notes, new generation after an app switch", ka.text === "か" && g2.generation !== g1.generation ? "PASS" : "FAIL",
    { commit: ka.text, generations: [g1.generation, g2.generation] });
  yield* leaveDiscard("/bin/notes.xap", "/bin/organizer.xap");
  yield* leave("/bin/organizer.xap", HOME);
  // SD dictionary missing: the card is pulled, IMJP falls back to LDJ1.
  sd.remove();
  yield* settle(1500);
  yield* pick("t");
  yield* press(K.enter);
  yield* ready("/bin/edit.xap");
  // SD_BACKED is the engine's recovery capability, not "the SD dictionary is
  // in use": it is recorded, not asserted. The evidence of the fallback is the
  // conversion with the card out and no SD sector read during it.
  const g3 = yield* imeOpen("Editor without SD");
  const reads3 = sd.reads;
  yield* romaji("nihongo");
  const conv3 = yield* keyAck(" ", 0, "convert (LDJ1)");
  const ldj = yield* keyAck(K.enter, 0, "commit (LDJ1)");
  step("SD dictionary missing: LDJ1 fallback", ldj.text === "日本語" && sd.reads === reads3 ? "PASS" : "FAIL",
    { conversion: conv3.text, commit: ldj.text, generation: g3.generation, sdReads: sd.reads - reads3, sdBackedCap: ime.caps.at(-1)?.sd });
  yield* leaveDiscard("/bin/edit.xap", HOME);
  const end = { resources: resources(), arena: arenaFree() };
  step("IME resources at the end", JSON.stringify(end.resources) === JSON.stringify(baseline.resources)
    && end.arena.total === baseline.arena.total ? "PASS" : "FAIL", end);
  result.openings = ime.openings;
  result.caps = ime.caps;
  result.errors = ime.errors;
  result.extends = ime.extends;
  for (const s of result.steps) if (s.verdict === "FAIL") evidence.failures.push({ label: "S-12 " + s.name, ...s });
  evidence.ime = result;
}


function* paths() {
  // 1. SM -> Calc -> SM
  let start = sessions.length;
  yield* pick("c");
  yield* press(K.enter);
  yield* ready("/bin/calc.xap");
  yield* type("2+3");
  yield* press(K.enter);
  yield* leave("/bin/calc.xap", HOME);
  evidence.paths.push(record("SM->Calc->SM", since(start)[0]));

  // 2. SM -> Files -> SM, 3. Files -> Editor -> Files
  start = sessions.length;
  yield* pick("f");
  yield* press(K.enter);
  yield* ready("/bin/files.xap");
  yield* type("docs");
  yield* press(K.enter);
  yield* type("readme");
  yield* press(K.enter);
  yield* ready("/bin/edit.xap");
  const editor = session;
  yield* leaveDiscard("/bin/edit.xap", "/bin/files.xap");
  assert.equal(editor.calls[5], 0, "Editor DEINIT");
  evidence.paths.push({ label: "Files->Editor->Files", child: editor.path, initUs: editor.initUs,
    firstFrameUs: editor.firstFrameUs, presents: editor.presents, vfsRetired: editor.vfsRetired,
    psp: editor.pspTop - editor.pspLow, resources: resources(), arena: arenaFree() });
  console.log(JSON.stringify(evidence.paths.at(-1)));

  // 4. Files -> Sheet -> Files (model fixture /data/report.csv)
  // Files may restore the "readme" filter: Backspace deletes filter text first,
  // then goes to the parent; at / it is a no-op (Esc would exit Files instead).
  yield* press(...Array(7).fill(K.bs)); // /docs -> /
  yield* settle(400);
  yield* type("data");
  yield* press(K.enter);
  yield* type("report");
  yield* press(K.enter);
  yield* ready("/bin/sheet.xap");
  const sheet = session;
  yield* leave("/bin/sheet.xap", "/bin/files.xap");
  assert.equal(sheet.calls[5], 0, "Sheet DEINIT");
  evidence.paths.push({ label: "Files->Sheet->Files", child: sheet.path, initUs: sheet.initUs,
    firstFrameUs: sheet.firstFrameUs, presents: sheet.presents, vfsRetired: sheet.vfsRetired,
    psp: sheet.pspTop - sheet.pspLow, resources: resources(), arena: arenaFree() });
  console.log(JSON.stringify(evidence.paths.at(-1)));
  const files = since(start)[0];
  yield* leave("/bin/files.xap", HOME);
  evidence.paths.push(record("SM->Files->SM", files));

  // 5. Organizer -> Notes -> Organizer
  start = sessions.length;
  yield* pick("o");
  yield* press(K.enter);
  yield* ready("/bin/organizer.xap");
  yield* press(K.f6);
  yield* ready("/bin/notes.xap");
  const notes = session;
  yield* leaveDiscard("/bin/notes.xap", "/bin/organizer.xap");
  assert.equal(notes.calls[5], 0, "Notes DEINIT");
  evidence.paths.push({ label: "Organizer->Notes->Organizer", child: notes.path, initUs: notes.initUs,
    firstFrameUs: notes.firstFrameUs, presents: notes.presents, vfsRetired: notes.vfsRetired,
    psp: notes.pspTop - notes.pspLow, resources: resources(), arena: arenaFree() });
  console.log(JSON.stringify(evidence.paths.at(-1)));
  const organizer = since(start)[0];
  yield* leave("/bin/organizer.xap", HOME);
  evidence.paths.push(record("SM->Organizer->SM", organizer));

  yield* littwren();
}

// 6. SM -> Littwren -> SM. Littwren is the existing RUNWAIT picker: its STEP
// and EVENT return foreground::SUSPENDED, the lifecycle slot continues it in
// the Shell RUNWAIT supervisor loop (APP-19, REQ-09), POLL_EVENT lets it read
// the local keyboard through the input ABI, and its LOG text is mirrored to
// the display. F2 is the Apps grid, where a letter focuses the next tile with
// that initial.
const LW = "/bin/littwren.xap";
const menus = s => (s.text.match(/q Shell\n/g) ?? []).length;
function* textWait(s, pattern, label, ms = 8000) {
  const until = chip.clock.micros + ms * 1000;
  yield* usb.wait(label, () => pattern.test(s.text) || chip.clock.micros >= until || s !== session);
  assert.match(s.text, pattern, label + " (display text " + JSON.stringify(s.text.slice(-200)) + ")");
}
function* menuAgain(s, before, label) {
  const until = chip.clock.micros + 8_000_000;
  yield* usb.wait(label + " menu", () => menus(s) > before || chip.clock.micros >= until || s !== session);
  assert.ok(menus(s) > before, label + ": picker menu not shown again (presents " + s.presents + ", text " + JSON.stringify(s.text.slice(-300)) + ", input " + JSON.stringify(s.inputOps) + ")");
  assert.doesNotMatch(s.text.slice(-400), /Application ended with an error|recovery=/, label);
}
/** Idle share of model time and EVENT turns over `ms` (busy-loop check). */
function* idleWindow(s, ms) {
  const t0 = chip.clock.micros, i0 = idleNs, e0 = s.counts[3] ?? 0, s0 = s.counts[2] ?? 0;
  yield* settle(ms);
  const us = chip.clock.micros - t0;
  return { ms: Math.round(us / 1000), idle: +(idleNs / 1000 / us - i0 / 1000 / us).toFixed(3),
    events: (s.counts[3] ?? 0) - e0, steps: (s.counts[2] ?? 0) - s0 };
}
function* openLittwren(label) {
  const start = sessions.length;
  yield* pick("l");
  yield* press(K.enter);
  yield* usb.wait(label + ": Littwren session", () => since(start).some(x => x.path === LW && x.init !== undefined));
  const lw = since(start).find(x => x.path === LW);
  assert.equal(lw.init, 0, label + ": Littwren INIT");
  yield* textWait(lw, /1 Calculator.*2 File Browser.*3 Console.*q Shell\n/s, label + ": picker menu");
  assert.equal(lw.calls[2], 0x102, label + ": first STEP suspends");
  assert.ok(lw.clears >= 1, label + ": terminal cleared on entry");
  return lw;
}
function finished(label, lw, extra = {}) {
  assert.equal(lw.counts[5], 1, label + ": exactly one DEINIT");
  return record(label, lw, { stepStatus: lw.calls[2], stop: lw.calls[4], stops: lw.counts[4] ?? 0,
    events: lw.counts[3] ?? 0, steps: lw.counts[2] ?? 0, guardIntact: lw.guardIntact, ...extra });
}

/** Press until done() holds, waiting 3 model s each time; returns the
 *  attempt count and model ms per attempt (a lost key shows as attempts > 1). */
function* pressUntil(k, done, label, tries = 3) {
  const attempts = [];
  for (let i = 0; i < tries; i++) {
    const t0 = chip.clock.micros, until = t0 + 3_000_000;
    yield* press(k);
    yield* usb.wait(label, () => done() || chip.clock.micros >= until);
    attempts.push(Math.round((chip.clock.micros - t0) / 1000));
    if (done()) return { attempts: attempts.length, ms: attempts };
  }
  assert.fail(label + ": no effect after " + tries + " presses");
}

function* littwren() {
  // Normal use: menu, every picker program, waits and resume, then q.
  const lw = yield* openLittwren("SM->Littwren->SM");
  const pixelsMenu = pixels - lw.startPixels;
  assert.ok(pixelsMenu > 0, "picker menu drew no pixels");
  const idleMenu = yield* idleWindow(lw, 2000);
  const programs = [];
  // 1 Calculator (GUI): 12+3= then Esc returns to the picker.
  let before = menus(lw), presents = lw.presents, px = pixels;
  yield* press("1");
  yield* usb.wait("Calculator frame", () => lw.presents > presents || lw !== session);
  yield* type("12+3=");
  yield* press(K.esc);
  yield* menuAgain(lw, before, "Calculator");
  programs.push({ program: "Calculator", presents: lw.presents - presents, pixels: pixels - px });
  // 2 File Browser (GUI): Enter, then Esc.
  before = menus(lw); presents = lw.presents; px = pixels;
  yield* press("2");
  yield* usb.wait("File Browser frame", () => lw.presents > presents || lw !== session);
  yield* press(K.enter);
  yield* press(K.esc);
  yield* menuAgain(lw, before, "File Browser");
  programs.push({ program: "File Browser", presents: lw.presents - presents, pixels: pixels - px });
  // 3 Console: m (memory), q back to the picker.
  before = menus(lw);
  yield* press("3");
  yield* settle(600);
  yield* press("m");
  yield* textWait(lw, /SRAM arena free \d+ B, largest \d+ B/, "Console memory line");
  yield* press("q");
  yield* menuAgain(lw, before, "Console");
  programs.push({ program: "Console", text: lw.text.match(/SRAM arena free \d+ B, largest \d+ B/)[0] });
  // 4 Timer: a native timer wait while suspended.
  before = menus(lw);
  const timerAt = chip.clock.micros, e0 = lw.counts[3] ?? 0;
  yield* press("4");
  yield* textWait(lw, /Timer complete/, "Timer complete", 15000);
  const timerMs = Math.round((chip.clock.micros - timerAt) / 1000);
  yield* menuAgain(lw, before, "Timer");
  programs.push({ program: "Timer", modelMs: timerMs, events: (lw.counts[3] ?? 0) - e0 });
  // 5 TextField (GUI): pressed at once after the Timer's menu. The field
  // draws on input (Stage 4A drives it as the one burst "5x\r"), x then
  // Enter echoes the text, and Esc closes it back to the picker.
  before = menus(lw); presents = lw.presents;
  const field = /TextField: Tab Direct/;
  const fieldPress = yield* pressUntil("5", () => field.test(lw.text.slice(-200)), "TextField prompt");
  yield* press("x");
  const fieldUntil = chip.clock.micros + 8_000_000;
  yield* usb.wait("TextField frame", () => lw.presents > presents || chip.clock.micros >= fieldUntil || lw !== session);
  yield* press(K.enter);
  yield* textWait(lw, /\nx\n$/, "TextField echo");
  yield* press(K.esc);
  yield* menuAgain(lw, before, "TextField");
  assert.ok(lw.presents > presents, "TextField drew no frame");
  programs.push({ program: "TextField", presents: lw.presents - presents, firstKeyAfterTimer: fieldPress });
  // q: Littwren finishes (status 0) and the manager comes back.
  yield* press("q");
  yield* ready(HOME);
  assert.equal(lw.calls[2] === 0 || lw.calls[3] === 0, true, "Littwren exit status 0");
  const normal = finished("SM->Littwren->SM", lw, { pixelsMenu, idleMenu, programs });
  assert.equal(normal.stops, 0, "a completed Littwren is not stopped");
  evidence.paths.push(normal);

  // Cancel: Ctrl+C at the picker stops Littwren (STOP, DEINIT once).
  const c = yield* openLittwren("Littwren cancel");
  yield* press({ ...key(3), cancel: true });
  yield* ready(HOME);
  assert.equal(c.counts[4], 1, "cancel: one STOP");
  assert.ok([0, 0x103].includes(c.calls[4]), "cancel: STOP status");
  evidence.paths.push(finished("SM->Littwren(Ctrl+C)->SM", c));

  // Abnormal exit: the next EVENT reports IO (-6); the Core retires it.
  const a = yield* openLittwren("Littwren abnormal exit");
  a.inject = -6;
  yield* usb.wait("injected EVENT", () => a.injected || a !== session);
  yield* ready(HOME);
  assert.ok(a.injected, "abnormal: EVENT error injected");
  assert.equal(a.counts[4], 1, "abnormal: one STOP");
  evidence.paths.push(finished("SM->Littwren(EVENT -6)->SM", a, { injected: a.injected }));

  // Shell RUNWAIT regression on the same Core: System view (F4) Command tile
  // leaves for the command line on the terminal, which runs RUNWAIT /bin/littwren.xap.
  const start = sessions.length;
  const manager = session;
  yield* press(0x84, "c");
  yield* press(K.enter);
  yield* usb.wait("command line", () => manager.calls[5] !== undefined);
  yield* settle(1000);
  yield* type("RUNWAIT /bin/littwren.xap");
  yield* press(K.enter);
  yield* usb.wait("RUNWAIT Littwren", () => since(start).some(x => x.path === LW && x.init !== undefined));
  const r = since(start).find(x => x.path === LW);
  yield* textWait(r, /1 Calculator.*q Shell\n/s, "Shell RUNWAIT picker menu");
  before = menus(r);
  // The first key after the keyboard handoff can be drained (input_abi:
  // no event crosses an ownership change), so the press is measured.
  const timerPress = yield* pressUntil("4", () => /Waiting for LittleDO/.test(r.text), "Shell RUNWAIT 4");
  yield* textWait(r, /Timer complete/, "Shell RUNWAIT timer", 15000);
  yield* menuAgain(r, before, "Shell RUNWAIT timer");
  const quitPress = yield* pressUntil("q", () => r.calls[5] !== undefined, "Shell RUNWAIT q");
  yield* settle(1000);
  assert.equal(r.counts[5], 1, "Shell RUNWAIT: one DEINIT");
  assert.ok(r.vfsRetired, "Shell RUNWAIT: VFS retired");
  const shellRow = { label: "Shell RUNWAIT /bin/littwren.xap", child: r.path, init: r.init, stepStatus: r.calls[2],
    deinit: r.calls[5], stops: r.counts[4] ?? 0, events: r.counts[3] ?? 0, managerDeinit: manager.calls[5], firstKeyAfterTimer: quitPress, firstKeyAtStart: timerPress,
    resources: resources(), arena: arenaFree() };
  assert.deepEqual(shellRow.resources, baseline.resources, "Shell RUNWAIT left resources");
  yield* type("HOME");
  yield* press(K.enter);
  yield* ready(HOME);
  shellRow.arenaAtHome = arenaFree();
  assert.equal(shellRow.arenaAtHome.total, baseline.arena.total, "Arena after Shell RUNWAIT");
  console.log(JSON.stringify(shellRow));
  evidence.paths.push(shellRow);
}

function* sdScenario() {
  assert(sd, "the SD scenario needs SD_DIR");
  // Card inserted while the System Manager runs; it rescans on its next start.
  sd.insert();
  yield* settle(1500);
  let start = sessions.length;
  yield* pick("c");
  yield* press(K.enter);
  yield* ready("/bin/calc.xap");
  yield* leave("/bin/calc.xap", HOME);
  const reads0 = sd.reads, exchanges0 = sd.exchanges, samples0 = samples, nonSilent0 = nonSilent, pixels0 = pixels;
  const bytes0 = sd.exchanges;
  probeWindow();
  start = sessions.length;
  yield* pick("b");
  yield* press(K.enter);
  let traceAt = 0;
  yield* usb.wait("Border Guard from SD", () => {
    if (process.env.TRACE_SD && chip.clock.micros >= traceAt) {
      traceAt = chip.clock.micros + 100_000;
      console.log("trace", JSON.stringify({ ms: Math.round(chip.clock.micros / 1000), reads: sd.reads,
        exchanges: sd.exchanges, inits: sd.initializations, path: session?.path, init: session?.init,
        presents: session?.presents, pc: cpu.PC.toString(16) }));
    }
    return session?.path === "/sd/bin/border.xap" && (session.init < 0 || session.presents > 1);
  });
  assert.equal(session.init, 0, "Border INIT");
  const border = session;
  const loadedReads = sd.reads - reads0;
  const loadProbe = probeReport();
  const loadSpiBytes = sd.exchanges - bytes0;
  yield* press(" ");
  yield* settle(3000);
  const playedPixels = pixels - pixels0;
  yield* press(K.esc);
  yield* ready(HOME);
  evidence.sd.push(record("SM->Border(SD)->SM", border, {
    clusterSectors, fat: fatBits, layout, sdReads: loadedReads, sdReadsTotal: sd.reads - reads0, spiExchanges: sd.exchanges - exchanges0,
    pixels: playedPixels, pwmSamples: samples - samples0, nonSilent: nonSilent - nonSilent0,
    load: { ...loadProbe, spiBytes: loadSpiBytes }, run: probeReport(), underruns: border.underruns,
  }));
  assert(nonSilent - nonSilent0 > 0, "Border Guard produced no audio");

  // Card pulled while the manager shows Border Guard: the launch fails safely.
  yield* pick("b");
  sd.remove();
  yield* settle(500);
  start = sessions.length;
  yield* press(K.enter);
  yield* settle(3000);
  yield* ready(HOME);
  const after = since(start);
  evidence.sd.push({ label: "card pulled before launch", sessions: after.map(s => ({ path: s.path, init: s.init })),
    resources: resources(), arena: arenaFree() });
  console.log(JSON.stringify(evidence.sd.at(-1)));
  assert.deepEqual(resources(), baseline.resources);
  assert.equal(arenaFree().total, baseline.arena.total);
  // Reinserted: found again on the next start of the manager.
  sd.insert();
  yield* settle(1500);
  yield* pick("c");
  yield* press(K.enter);
  yield* ready("/bin/calc.xap");
  yield* leave("/bin/calc.xap", HOME);
  yield* pick("b");
  yield* press(K.enter);
  yield* usb.wait("Border Guard after reinsertion", () => session?.path === "/sd/bin/border.xap" && session.presents > 1);
  const again = session;
  yield* press(K.esc);
  yield* ready(HOME);
  evidence.sd.push(record("reinserted: SM->Border(SD)->SM", again));
}

function* exercise() {
  yield* ready(HOME);
  baseline = { resources: resources(), arena: arenaFree() };
  console.log(JSON.stringify({ home: session, baseline }));
  if (scenario === "all" || scenario === "paths") yield* paths();
  if (scenario === "littwren") yield* littwren();
  if (scenario === "ime") yield* imeScenario();
  if (scenario === "all" || scenario === "sd") yield* sdScenario();
}

let idleNs = 0;
let nextBeat = 0;
const test = exercise();
let complete = false;
const deadline = Date.now() + Number(process.env.LITTLEDORS_MODEL_WALL_MS ?? 3_600_000);
const stepBudget = Number(process.env.LITTLEDORS_MODEL_STEPS ?? 40_000_000_000);
try {
  for (let steps = 0; steps < stepBudget; steps++) {
    if ((steps & 1023) === 0 && Date.now() >= deadline) break;
    if ((steps & 0xfffff) === 0 && Date.now() >= nextBeat) {
      nextBeat = Date.now() + 30_000;
      console.error(JSON.stringify({ beat: usb.stage, ms: Math.round(chip.clock.micros / 1000), path: session?.path,
        counts: session?.counts, text: session?.text?.slice(-60) }));
    }
    if (reset) assert.fail("unexpected watchdog reset");
    if (test.next().done) { complete = true; break; }
    const idle = cpu.waiting && chip.core1.waiting && !chip.pioActiveSmCount ? chip.clock.nanosToNextAlarm : 0;
    if (idle > 1000) {
      idleNs += idle;
      const cycles = Math.floor(idle * chip.clkSys / 1e9);
      cpu.cycles += cycles;
      chip.core1.cycles += cycles;
      chip.stepThings(cycles);
    } else {
      chip.step();
    }
  }
  assert.ok(complete, "model timed out at " + usb.stage);
  console.log(JSON.stringify({ result: evidence.failures.length ? "FAIL (model)" : "PASS (model)", scenario, sessions: sessions.map(s => s.path), evidence }));
  if (evidence.failures.length) process.exitCode = 1;
} finally {
  console.log(JSON.stringify({ stage: usb.stage, micros: chip.clock.micros, pc: cpu.PC.toString(16), reset,
    session: session && { path: session.path, init: session.init, presents: session.presents, apiErrors: session.apiErrors },
    pendingKeys: keys.length,
    lastSessions: sessions.slice(-4).map(s => ({ path: s.path, init: s.init, presents: s.presents, apiErrors: s.apiErrors })),
    // The root may be writable (settings, recent list); report, do not hide, any Flash change.
    flashChangedBytes: (() => { let n = 0; for (let i = 0; i < snapshot.length; i++) if (snapshot[i] !== chip.flash[i]) n++; return n; })() }));
  if (sd) {
    const hot = [...sd.readsByLba].sort((a, b) => b[1] - a[1]);
    console.log(JSON.stringify({ sdReads: sd.reads, uniqueLbas: hot.length, hottest: hot.slice(0, 12) }));
  }
}
