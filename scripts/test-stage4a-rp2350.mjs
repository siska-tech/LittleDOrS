// SPDX-License-Identifier: Apache-2.0
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import { bootModel } from "./diagnose-pico2-boot.cjs";
import { UsbDeviceTest } from "./emulate-usb-device.mjs";
import { VirtualSd } from "./emulate-sd.mjs";
import { imeQualification } from "./stage4c-ime-model.mjs";
import { decode, encode, frameSize, join, OP, STATUS } from "../tools/usbfile/protocol.ts";
import {
  correctModelByteExclusive, correctModelDmaPacing, correctModelLocalSev,
  correctModelSbcs, correctModelThumbAddPc,
} from "./rp2350-maintenance-model.mjs";

const [model, elf, volume, flashPath, selection = "all", roundCount = "10", symbolPath, dictionaryPath, removal = "commit-ack"] = process.argv.slice(2);
assert(model && elf && volume && flashPath, "usage: node test-stage4a-rp2350.mjs MODEL ELF MEDIA FLASH [SCENARIO] [ROUNDS] [LLVM_NM] [CLP1] [REMOVAL_BOUNDARY]");
const rounds = Number(roundCount);
assert(Number.isSafeInteger(rounds) && rounds > 0);

const frozenCore = "1f4fafef14d29ef32c936a77da818da23bf8699cff67f67fbd755c2838a3b8de";
const coreHash = createHash("sha256").update(readFileSync(elf)).digest("hex");
assert(symbolPath || coreHash === frozenCore, "Supply llvm-nm -n -C for a candidate Core");
const snapshot = readFileSync(flashPath);
assert.equal(snapshot.length, 4 * 1024 * 1024);
const media = readFileSync(volume);
assert(media.equals(snapshot.subarray(0x40000, 0x40000 + media.length)));

const chip = bootModel(model, elf, volume, "--psm-and-sp", true);
assert(snapshot.subarray(0, 0x40000).equals(chip.flash.subarray(0, 0x40000)),
  "Flash snapshot does not contain the ELF's firmware");
chip.flash.set(snapshot);
const cpu = chip.core0;
correctModelSbcs(cpu, chip);
correctModelThumbAddPc(cpu, chip);
correctModelByteExclusive(cpu, chip);
correctModelLocalSev(chip);
correctModelDmaPacing(chip);
chip.watchdog.timer.frequency = 1_000_000;
chip.gpio[20].setInputValue(true); // Active-low card detect.
const sdContents = Buffer.from("Stage 4A USBFILE read during Audio\n");
const cancelDuringAudio = selection === "stress-cancel";
const stressMode = selection === "stress" || selection === "sd-stress" || cancelDuringAudio;
const liveConversion = selection === "sd-live";
const i2cKeyboard = process.env.LITTLEDORS_STAGE4D_I2C_INPUT === "1";
const sdImeMode = ["sd-ime", "sd-all", "sd-stress", "sd-live"].includes(selection);
const allApps = selection === "all" || selection === "sd-all";
assert(!sdImeMode || dictionaryPath, "sd-ime requires the local CLP1 path after LLVM_NM");
const dictionary = sdImeMode ? readFileSync(dictionaryPath) : null;
const sd = stressMode || sdImeMode ? new VirtualSd(chip, sdFixture(dictionary), { sharedBoard: true }) : null;
const readDone = chip.usbCtrl.endpointReadDone.bind(chip.usbCtrl);
chip.usbCtrl.endpointReadDone = (ep, bytes) => readDone(ep, bytes, bytes.length);
const usb = new UsbDeviceTest(chip, null);
let reset = false;
chip.watchdog.onWatchdogTrigger = () => { reset = true; };

let pixels = 0;
let lcdWrite = false;
const spi = chip.spi[1];
spi.onTransmit = byte => {
  if (!chip.gpio[14].outputValue) lcdWrite = byte === 0x2c;
  else if (lcdWrite) pixels++;
  spi.completeTransmit(0);
};
let samples = 0;
let inputPolls = 0;
let audioUnderruns = 0;
let liveFile, liveFileHandle;
let nonSilent = 0;
const pwm = chip.pwm;
const writePwm = pwm.writeUint32.bind(pwm);
pwm.writeUint32 = (offset, value) => {
  if (offset === 5 * 0x14 + 0x0c) {
    samples++;
    if (value !== 0x007d007d) nonSilent++;
  }
  return writePwm(offset, value);
};

// Symbol addresses belong to the SHA-checked Stage 1 / Stage 2.1 Core.
const nm = symbolPath && readFileSync(symbolPath, "utf8").split(/\r?\n/);
function symbol(pattern, frozenAddress) {
  if (!nm) return frozenAddress;
  const row = nm.find(line => pattern.test(line));
  assert(row, "Missing ELF symbol " + pattern);
  return Number.parseInt(row, 16);
}
const symbols = {
  rawKey: symbol(/::picocalc_console::raw_key$/, 0x10028354),
  foregroundStart: symbol(/::interactive::Session>::start$/, 0x10023408),
  foregroundCall: symbol(/::interactive::Session>::call$/, 0x10017174),
  foregroundLog: symbol(/::native_probe::LOG_OUTPUT$/, 0x20000580),
  invokeReturn: symbol(/::thumb_entry::enter$/, 0x100002d8) + 0x36,
  invoke: symbol(/::thumb_entry::invoke$/, 0x1002c236),
  appDispatch: symbol(/::native_probe::dispatch_on_msp$/, 0x1000023c),
  vfsRetire: symbol(/::vfs_abi::try_retire$/, 0x10017244),
  vfsVolume: symbol(/::storage::VOLUME$/, 0x2000dcd8),
  serviceCall: symbol(/::native_services::call_slot$/, 0x10017d60),
  xipLeases: symbol(/::capsule::XIP_LEASES$/, 0x2000dc8c),
};
assert.equal(chip.readUint16(symbols.invokeReturn - 2), 0x47a0, "unexpected PSP trampoline");

const vfsSlotBytes = Number(process.env.LITTLEDORS_VFS_SLOT_BYTES ?? 0x230);
function resources() {
  // Offsets verified against Vfs::release_owner and capsule::flash_inventory
  // in the pinned ELF. The candidate uses the same object layouts.
  const handles = [];
  for (let slot = 0; slot < 4; slot++) {
    // VFS open-file slot: 0x230 B up to Stage 4D; 0x240 B with the REQ-08
    // read cursor (APP-20). The owner is the slot's last word but four.
    const address = symbols.vfsVolume + 8 + slot * vfsSlotBytes;
    if (chip.readUint32(address) !== 2) {
      handles.push({ slot, owner: chip.readUint32(address + vfsSlotBytes - 0x14) });
    }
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
const arenaAddress = sdImeMode ? symbol(/::load_arena::ARENA$/) : null;
const arenaStart = sdImeMode ? symbol(/ __ld_general_start$/) : null;
const arenaEnd = sdImeMode ? symbol(/ __ld_expanded_shell_start$/) : null;
function arenaFree() {
  if (arenaAddress === null) return undefined;
  // BoardArena<9> in the symbolized RP2350 GENERAL build. The linker
  // symbols and the fixed first-fit layout validate the sampled ledger.
  let previous = chip.readUint32(arenaAddress + 0x94);
  const end = chip.readUint32(arenaAddress + 0x98);
  const count = chip.readUint32(arenaAddress + 0x9c);
  assert(previous === arenaStart && end === arenaEnd && count <= 9, "unexpected Arena ledger");
  let total = 0, largest = 0;
  for (let index = 0; index < count; index++) {
    const entry = arenaAddress + 4 + index * 16;
    const start = chip.readUint32(entry + 4);
    const limit = chip.readUint32(entry + 8);
    assert.equal(chip.readUint32(entry), 1, "live Arena allocation");
    assert(previous <= start && start < limit && limit <= end, "ordered Arena spans");
    total += start - previous;
    largest = Math.max(largest, start - previous);
    previous = limit;
  }
  return { total: total + end - previous, largest: Math.max(largest, end - previous) };
}
const registers = cpu.regs.r;
let session;
let pendingCall;
let pendingRetire, pendingApi, pendingService;
const serviceLifecycle = [];
const timings = sdImeMode ? [
  [/::interactive::Session>::step$/, "foregroundTurn"],
  [/::ime_product::turn$/, "imeTurn"],
  [/::ReadOnlyVolume>::open_sd_stream$/, "sdVfsOpen"],
].map(([pattern, name]) => ({ name, address: symbol(pattern), calls: 0, maxModelUs: 0, maxCore0Steps: 0 })) : [];
const storageProfile = sdImeMode && process.env.LITTLEDORS_STAGE4D_PROFILE === "1";
const storageTurnAddress = storageProfile ? symbol(/::sd_storage::ime::turn$/) : 0;
const ipc = {};
const queue = { initialModelUs: 0, rescheduleModelUs: 0, workerModelUs: 0, workerSteps: 0 };
let storageTurn, readyAt, waitingForFirstTurn;
let imeXipSteps = 0;

function recordIpc(op, entry) {
  if (!storageProfile) return;
  const result = ipc[op] ??= { calls: 0, modelUs: 0, core0Steps: 0 };
  result.calls++;
  result.modelUs += chip.clock.micros - entry.start;
  result.core0Steps += core0Steps - entry.steps;
}

function storageEvidence() {
  if (!storageProfile) return undefined;
  let fatReads = 0, metadataReads = 0, dataReads = 0;
  for (const [lba, count] of sd.readsByLba) {
    if (lba >= 1 && lba < 65) fatReads += count;
    else if (lba < 97) metadataReads += count;
    else dataReads += count;
  }
  return { ipc, queue, imeXipSteps, fatReads, metadataReads, dataReads, spiExchanges: sd.exchanges,
    cmd17Exchanges: sd.readPhases, modeledWireDelayUs: 0, modeledCardTokenDelayUs: 0 };
}

let core0Steps = 0;
const sdCalls = new Map();
const workerDispatch = sdImeMode ? symbol(/::native_services::dispatch_on_msp$/) : 0;
const mailboxTurn = sdImeMode ? symbol(/::ime_product::service_turn$/) : 0;
let workerCall, mailboxCall;
let readStarted;
const readWait = { completed: 0, maxModelUs: 0 };
let servicePspAtDispatch = 0;
const ime = sdImeMode || selection === "ldj1-ime" ? imeQualification(chip, usb, sd, removal, (code, modifiers) => {
  assert.equal(keys.length, 0, "previous raw key was not delivered");
  keys.push(key(code, modifiers, 0));
  keysAfter = chip.clock.micros;
}, (address, length) => Buffer.from(Array.from({ length }, (_, i) => chip.readUint8(address + i))),
() => ({ ...resources(), arena: arenaFree() }), liveConversion ? concurrentLoad : undefined) : null;
let displayGeneration = 0;
let keys = [];
let keysAfter = 0;
let keyFrame = 0;
let keyAudio = 0;
let sessions = [];
if (i2cKeyboard) {
  const keyboard = chip.i2c[1];
  const events = [];
  let current = [0, 0];
  let readIndex = 0;
  keyboard.onStart = () => keyboard.completeStart();
  keyboard.onConnect = (address, mode) => {
    if (address === 0x1f && mode === 1) {
      readIndex = 0;
      inputPolls++;
      if (!events.length && keys.length && chip.clock.micros >= keysAfter && !keys[0].frame) {
        const entry = keys.shift();
        const ctrl = entry.modifiers & 1;
        if (ctrl) events.push([1, 0xa5]);
        const code = entry.code === 27 ? 0xb1 : entry.code;
        events.push([1, code], [3, code]);
        if (ctrl) events.push([3, 0xa5]);
        keysAfter = chip.clock.micros + (entry.delay ?? 80_000);
      }
      current = events.shift() ?? [0, 0];
      if (current[0] === 1 && current[1] !== 0xa5) ime?.keyIssued();
    }
    keyboard.completeConnect(address === 0x1f);
  };
  keyboard.onWriteByte = () => keyboard.completeWrite(true);
  keyboard.onReadByte = () => keyboard.completeRead(current[readIndex++ & 1]);
  keyboard.onStop = () => keyboard.completeStop();
}
const execute = cpu.executeInstruction.bind(cpu);
cpu.executeInstruction = () => {
  const pc = cpu.PC;
  if (sdImeMode) {
    core0Steps++;
    if (storageProfile) {
      if (pc >= 0x10340040 && pc < 0x10350000) imeXipSteps++;
      if (pc === storageTurn?.returnPc) {
        queue.workerModelUs += chip.clock.micros - storageTurn.start;
        queue.workerSteps += core0Steps - storageTurn.steps;
        storageTurn = undefined;
        if (readStarted !== undefined) readyAt = chip.clock.micros;
      }
      if (pc === storageTurnAddress && readStarted !== undefined) {
        if (readyAt !== undefined) {
          const field = waitingForFirstTurn ? "initialModelUs" : "rescheduleModelUs";
          queue[field] += chip.clock.micros - readyAt;
        }
        waitingForFirstTurn = false;
        storageTurn = { returnPc: registers[14] & ~1, start: chip.clock.micros, steps: core0Steps };
      }
    }
    if (pc === workerCall?.returnPc || pc === mailboxCall?.returnPc) {
      const worker = pc === workerCall?.returnPc;
      const entry = worker ? workerCall : mailboxCall;
      const status = registers[0] | 0;
      const event = entry.op + ":" + status;
      recordIpc(entry.op, entry);
      if (entry.op === "150003") {
        if (status === -3 && readStarted === undefined) {
          readStarted = readyAt = chip.clock.micros;
          waitingForFirstTurn = true;
        } else if (status !== -3) {
          if (status > 0 && readStarted !== undefined) {
            readWait.completed++;
            readWait.maxModelUs = Math.max(readWait.maxModelUs, chip.clock.micros - readStarted);
          }
          readStarted = undefined;
        }
      }
      sdCalls.set(event, (sdCalls.get(event) ?? 0) + 1);
      if (worker) workerCall = undefined;
      else mailboxCall = undefined;
    }
    if (pc === symbols.invoke && mailboxCall) {
      mailboxCall.pspTop = chip.readUint32(registers[0] + 0x10);
    }
    if (pc === workerDispatch && registers[1] >= 0x150000 && registers[1] <= 0x150004) {
      const top = mailboxCall?.pspTop;
      const sp = registers[13] >>> 0;
      if (top && sp <= top) servicePspAtDispatch = Math.max(servicePspAtDispatch, top - sp);
      workerCall = { returnPc: registers[14] & ~1, op: registers[1].toString(16),
        start: chip.clock.micros, steps: core0Steps };
    }
    if (pc === mailboxTurn) {
      mailboxCall = { returnPc: registers[14] & ~1, op: "mailbox-" + registers[1],
        start: chip.clock.micros, steps: core0Steps };
    }
    for (const entry of timings) {
      if (pc === entry.returnPc) {
        entry.calls++;
        entry.maxModelUs = Math.max(entry.maxModelUs, chip.clock.micros - entry.start);
        entry.maxCore0Steps = Math.max(entry.maxCore0Steps, core0Steps - entry.steps);
        entry.returnPc = undefined;
      }
      if (pc === entry.address) {
        entry.start = chip.clock.micros;
        entry.steps = core0Steps;
        entry.returnPc = registers[14] & ~1;
      }
    }
  }
  if (!i2cKeyboard && pc === symbols.rawKey) {
    inputPolls++;
    // Inject at the same raw keyboard boundary as Stage 3. The firmware
    // still owns input routing, focus, delivery, and generation checks.
    registers[0] = registers[1] = 0;
    const key = keys[0];
    if (key && session?.init === 0 && chip.clock.micros >= keysAfter
        && (!key.frame || session.presents > keyFrame)
        && (!key.audio || nonSilent > keyAudio)) {
      keyFrame = session.presents;
      keyAudio = nonSilent;
      keys.shift();
      ime?.keyIssued();
      registers[0] = 0x11000003 | (key.modifiers << 16) | (key.code << 8);
      registers[1] = Number(Boolean(key.cancel));
      keysAfter = chip.clock.micros + (key.delay ?? 80_000);
    }
    cpu.PC = registers[14] & ~1;
    return 1;
  }
  if (pc === symbols.foregroundStart) {
    const address = registers[1] >>> 0;
    const length = registers[2];
    assert(length > 0 && length < 256, "unexpected foreground path length");
    const path = Buffer.from(Array.from({ length }, (_, index) => chip.readUint8(address + index))).toString();
    session = { path, calls: {}, presents: 0, apiErrors: [], mspLow: 0xffffffff, pspLow: 0xffffffff };
    sessions.push(session);
  } else if (pc === symbols.foregroundCall && session) {
    pendingCall = { op: registers[1], returnPc: registers[14] & ~1 };
    session.mspLow = Math.min(session.mspLow, registers[13] >>> 0);
  } else if (pendingCall && pc === symbols.invoke && pendingCall.stackBottom === undefined) {
    pendingCall.stackBottom = chip.readUint32(registers[0] + 0x14);
    session.pspBottom = pendingCall.stackBottom;
    session.pspTop = chip.readUint32(registers[0] + 0x10);
  } else if (pendingCall && pc === symbols.invokeReturn) {
    session.pspLow = Math.min(session.pspLow, registers[13] >>> 0);
  } else if (pendingCall?.returnPc === pc) {
    if (pendingCall.op === 0) session.init = registers[0] | 0;
    if (pendingCall.stackBottom !== undefined) {
      session.guardIntact = chip.sram.subarray(pendingCall.stackBottom - 0x20000000,
        pendingCall.stackBottom - 0x20000000 + 32).every(value => value === 0xa5);
    }
    if ((registers[0] | 0) < 0) {
      console.log(JSON.stringify({ path: session.path, lifecycle: pendingCall.op,
        status: registers[0] | 0, guardIntact: session.guardIntact, apiErrors: session.apiErrors }));
    }
    session.calls[pendingCall.op] = registers[0] | 0;
    pendingCall = undefined;
  }
  if (pc === symbols.appDispatch && session) {
    pendingApi = {
      returnPc: registers[14] & ~1,
      operation: registers[1] >>> 0,
      input: registers[2] >>> 0,
      length: registers[3] >>> 0,
      output: chip.readUint32(registers[13]),
      start: chip.clock.micros, steps: core0Steps,
    };
    ime?.enter(pendingApi);
    if (pendingCall) session.pspLow = Math.min(session.pspLow, registers[13] >>> 0);
  } else if (pendingApi?.returnPc === pc) {
    const { operation, input, length, output } = pendingApi;
    const status = registers[0] | 0;
    if (operation >= 0x150015 && operation <= 0x150018) {
      recordIpc("editor-" + operation.toString(16), pendingApi);
    }
    ime?.leave(pendingApi, status);
    if (liveConversion && status === 0 && operation === 0x140000 && chip.readUint8(input + 2) === 3) {
      audioUnderruns = Math.max(audioUnderruns, chip.readUint32(output + 20));
    }
    if (status === 0 && operation === 0x120000) {
      const displayOp = chip.readUint8(input + 2);
      if (displayOp === 1) {
        const generation = chip.readUint32(output + 8);
        assert.ok(generation > displayGeneration, "Display reused a retired generation");
        displayGeneration = generation;
        (session.displayGenerations ??= []).push(generation);
      } else if (displayOp >= 2 && displayOp <= 6) {
        assert.equal(chip.readUint32(input + 4), displayGeneration, "Display accepted an old generation");
        if (displayOp === 3) session.presents++;
      }
    }
    if (status < 0 && status !== -3 && session.apiErrors.length < 24) {
      const request = Array.from({ length: Math.min(length, 24) }, (_, offset) => chip.readUint8(input + offset));
      session.apiErrors.push({ operation: operation.toString(16), status, request: Buffer.from(request).toString("hex") });
    }
    pendingApi = undefined;
  }
  if (pc === symbols.serviceCall && [0, 1, 4, 5].includes(registers[3])) {
    pendingService = { returnPc: registers[14] & ~1, slot: registers[0],
      id: (registers[2] >>> 0).toString(16), op: registers[3] };
  } else if (pc === pendingService?.returnPc) {
    const { slot, id, op } = pendingService;
    serviceLifecycle.push({ slot, id, op, status: registers[0] | 0 });
    pendingService = undefined;
  }
  if (pc === symbols.vfsRetire && session) {
    pendingRetire = registers[14] & ~1;
    session.owner = chip.readUint32(registers[2] + 8);
  } else if (pc === pendingRetire) {
    session.vfsRetired = (registers[0] & 0xff) === 0xff;
    pendingRetire = undefined;
  }
  return execute();
};

const key = (code, modifiers = 0, delay) => ({
  code: typeof code === "string" ? code.charCodeAt(0) : code, modifiers, delay,
});
const esc = key(27);
const afterFrame = (code, modifiers = 0, audio = false) => ({ ...key(code, modifiers, 0), frame: true, audio });
const picker = "RUNWAIT /bin/littwren.xap";
const apps = [
  { name: "editor", command: "RUN /bin/editor.xap", keys: [afterFrame("A"), afterFrame("q", 1)] },
  { name: "border", command: "RUN /bin/border.xap", keys: [afterFrame(" ", 0, true), afterFrame(27)], audio: true },
  { name: "megademo", command: "RUN /apps/megademo.xap", keys: [afterFrame(" ", 0, true), afterFrame(27)], audio: true },
  { name: "littwren", command: picker, consoleKeys: "q" },
  { name: "calculator", command: picker, consoleKeys: "112+3=", gui: true },
  { name: "browser", command: picker, consoleKeys: "2\r", gui: true },
  { name: "console", command: picker, consoleKeys: "3mq" },
  { name: "timer", command: picker, consoleKeys: "4", waitFor: "Timer complete" },
  { name: "textfield", command: picker, consoleKeys: "5x\r", gui: true },
  // Opt-in only (not in "all"): the existing GFXDEMO, first frame then Esc.
  { name: "gfxdemo", command: "RUN /apps/gfxdemo.xap", keys: [afterFrame(27)], optIn: true },
].filter(app => allApps && !app.optIn || selection === app.name || selection === "picker" && app.consoleKeys);
assert(apps.length > 0 || stressMode || ime || ["init-failure", "local", "diagnostics"].includes(selection), "unknown app");

const prompt = /A:\/> $/;
function* cdc(command) {
  return (yield* usb.cdc(command + "\r", prompt)).toString();
}

function* shellOutput(until) {
  let response = "";
  while (!until.test(response)) {
    response += (yield* usb.read(2, "RUNWAIT output matching " + until)).toString();
    assert(response.length <= 2048, "RUNWAIT output exceeded 2048 bytes");
  }
  return response;
}

function* runPicker(app) {
  yield* usb.write(2, Buffer.from(app.command + "\r"), "RUNWAIT command");
  let response = yield* shellOutput(/q Shell\n/);
  if (app.gui) {
    yield* usb.write(2, Buffer.from(app.consoleKeys[0]), "select " + app.name);
    const frameDeadline = chip.clock.micros + 2_000_000;
    yield* usb.wait(app.name + " first frame", () => session.presents > 0 || chip.clock.micros >= frameDeadline);
    assert.ok(session.presents > 0, app.name + " did not present a GUI frame");
    for (const byte of app.consoleKeys.slice(1)) {
      yield* usb.write(2, Buffer.from(byte), "RUNWAIT input " + app.name);
      const nextKey = chip.clock.micros + 90_000;
      yield* usb.wait(app.name + " input turn", () => chip.clock.micros >= nextKey);
    }
    yield* usb.write(2, Buffer.from("\x1b"), "close " + app.name);
    response += yield* shellOutput(/q Shell\n/);
    yield* usb.write(2, Buffer.from("q"), "RUNWAIT exit");
    return response + (yield* shellOutput(prompt));
  }
  yield* usb.write(2, Buffer.from(app.consoleKeys), "RUNWAIT input " + app.name);
  if (app.waitFor) {
    response += yield* shellOutput(/Timer complete/);
    yield* usb.write(2, Buffer.from("q"), "RUNWAIT exit");
  } else if (app.name === "console") {
    response += yield* shellOutput(/q Shell\n/);
    yield* usb.write(2, Buffer.from("q"), "RUNWAIT exit");
  }
  return response + (yield* shellOutput(prompt));
}

function* cyclePicker(round, initial, initialResources) {
  const sessionCount = sessions.length;
  yield* usb.write(2, Buffer.from(picker + "\r"), "RUNWAIT command");
  const menu = yield* shellOutput(/q Shell\n/);
  assert.match(menu, /1 Calculator.*2 File Browser.*3 Console.*4 Timer.*5 TextField/);
  const current = session;
  assert.equal(current.init, 0);
  for (const app of apps.filter(candidate => candidate.consoleKeys && candidate.name !== "littwren")) {
    const before = { pixels, presents: current.presents };
    if (app.gui) {
      yield* usb.write(2, Buffer.from(app.consoleKeys[0]), "select " + app.name);
      const deadline = chip.clock.micros + 2_000_000;
      yield* usb.wait(app.name + " first frame", () =>
        current.presents > before.presents || chip.clock.micros >= deadline);
      assert.ok(current.presents > before.presents, app.name + " did not present a GUI frame");
      for (const byte of app.consoleKeys.slice(1)) {
        yield* usb.write(2, Buffer.from(byte), "RUNWAIT input " + app.name);
        const nextKey = chip.clock.micros + 90_000;
        yield* usb.wait(app.name + " input turn", () => chip.clock.micros >= nextKey);
      }
      yield* usb.write(2, Buffer.from("\x1b"), "close " + app.name);
    } else {
      yield* usb.write(2, Buffer.from(app.consoleKeys), "RUNWAIT input " + app.name);
    }
    const response = yield* shellOutput(/q Shell\n/);
    assert.doesNotMatch(response, /Error:|recovery=|Application ended with an error/, app.name);
    if (app.name === "console") assert.match(response, /SRAM arena free \d+ B, largest \d+ B/);
    if (app.name === "timer") assert.match(response, /Timer complete/);
    if (app.name === "textfield") assert.match(response, /\nx\n/);
    assert.ok(current.guardIntact, app.name + " overwrote the PSP guard");
    assert.deepEqual(resources(), initialResources, app.name + " left a handle or lease in the picker");
    console.log(JSON.stringify({ round, app: app.name, response,
      presents: current.presents - before.presents, pixels: pixels - before.pixels, resources: resources() }));
  }
  yield* usb.write(2, Buffer.from("q"), "RUNWAIT exit");
  const response = yield* shellOutput(prompt);
  assert.match(response, /native=hello-ok/);
  assert.equal(sessions.length, sessionCount + 1);
  assert.equal(current.calls[5], 0);
  assert.ok(current.vfsRetired && current.guardIntact);
  assert.deepEqual(resources(), initialResources);
  assert.equal(chip.readUint8(symbols.foregroundLog + 0x183), 0);
  assert.deepEqual(yield* free(), initial, "Littwren changed MEM /F");
  console.log(JSON.stringify({ round, app: "littwren", response, completed: current, resources: resources() }));
}

function* free() {
  const result = yield* cdc("MEM /F");
  assert.match(result, /native=hello-ok/);
  const memory = result.split("\r\n").filter(line => !line.startsWith("CORE "));
  assert.match(memory.join("\n"), /largest/i);
  return memory;
}

function sdFixture(dictionary) {
  const bytes = Buffer.alloc(8192 * 512);
  bytes.set([0xeb, 0x3c, 0x90]);
  bytes.write("MSDOS5.0", 3);
  bytes.writeUInt16LE(512, 11);
  bytes[13] = 1;
  bytes.writeUInt16LE(1, 14);
  bytes[16] = 2;
  bytes.writeUInt16LE(512, 17);
  bytes.writeUInt16LE(8192, 19);
  bytes[21] = 0xf8;
  bytes.writeUInt16LE(32, 22);
  bytes[36] = 0x80;
  bytes[38] = 0x29;
  bytes.write("STAGE4A SD ", 43);
  bytes.write("FAT16   ", 54);
  bytes.writeUInt16LE(0xaa55, 510);
  for (const start of [1, 33]) {
    bytes.writeUInt32LE(0xfffffff8, start * 512);
    bytes.writeUInt16LE(0xffff, start * 512 + 4);
  }
  const root = 65 * 512;
  bytes.write("STAGE4A TXT", root);
  bytes.writeUInt16LE(2, root + 26);
  bytes.writeUInt32LE(sdContents.length, root + 28);
  sdContents.copy(bytes, 97 * 512);
  if (dictionary) {
    assert.equal(dictionary.toString("ascii", 0, 4), "CLP1");
    const sectors = Math.ceil(dictionary.length / 512);
    assert(sectors > 0 && sectors <= 8192 - 98);
    for (const start of [1, 33]) {
      for (let cluster = 3; cluster < 3 + sectors; cluster++) {
        bytes.writeUInt16LE(cluster === 2 + sectors ? 0xffff : cluster + 1, start * 512 + cluster * 2);
      }
    }
    bytes.write("IME     CLP", root + 32);
    bytes.writeUInt16LE(3, root + 32 + 26);
    bytes.writeUInt32LE(dictionary.length, root + 32 + 28);
    dictionary.copy(bytes, 98 * 512);
  }
  return bytes;
}

function fileControl(value) {
  return Uint8Array.of(0x21, 0x22, value, 0, 2, 0, 0, 0);
}

function fileSession() {
  let id = 0;
  let generation = 0;
  function* call(op, payload = new Uint8Array(), status = 0, requestGeneration = generation) {
    const started = chip.clock.micros;
    const request = encode({ op, generation: requestGeneration, id: ++id, payload, status: 0 });
    yield* usb.write(4, request, "File CDC request " + op);
    let wire = Buffer.from(yield* usb.read(4, "File CDC response " + op));
    while (wire.length < frameSize(wire)) {
      wire = Buffer.concat([wire, yield* usb.read(4, "File CDC continuation " + op)]);
    }
    if (wire.length % 64 === 0) assert.equal((yield* usb.read(4, "File CDC ZLP")).length, 0);
    const reply = decode(wire);
    assert.equal(reply.op, op | 0x80);
    assert.equal(reply.id, id);
    const expected = Array.isArray(status) ? status : [status];
    assert.ok(expected.includes(reply.status), "File CDC status for " + op + ": " + reply.status);
    call.lastStatus = reply.status;
    generation ||= reply.generation;
    assert.equal(reply.generation, generation);
    call.generation = generation;
    call.lastResponseModelUs = chip.clock.micros - started;
    return reply.payload;
  }
  return call;
}

function* concurrentLoad(stillConverting) {
  const dictReads = () => sd.reads - (sd.readsByLba.get(97) ?? 0);
  const before = { reads: dictReads(), pixels, nonSilent, inputPolls };
  yield* usb.wait("SD READ during conversion", () => readStarted !== undefined || !stillConverting());
  assert(stillConverting(), "conversion completed before any dictionary READ");
  assert(nonSilent > 0, "Audio did not start before conversion");
  const request = join(liveFileHandle, Uint8Array.of(sdContents.length, 0));
  const usbfileStarted = chip.clock.micros;
  let response;
  let attempts = 0, maxUsbfileModelUs = 0;
  do {
    assert(stillConverting(), "conversion completed before the USBFILE READ was accepted");
    response = yield* liveFile(OP.READ, request, [0, STATUS.BUSY]);
    maxUsbfileModelUs = Math.max(maxUsbfileModelUs, liveFile.lastResponseModelUs);
    attempts++;
  } while (liveFile.lastStatus === STATUS.BUSY && attempts < 16);
  assert.deepEqual(Buffer.from(response), sdContents);
  assert(stillConverting(), "USBFILE READ completed after conversion");
  const usbfileModelUs = chip.clock.micros - usbfileStarted;
  yield* usb.wait("Audio, input and LCD during dictionary reads", () => !stillConverting() ||
    dictReads() > before.reads && pixels > before.pixels && nonSilent > before.nonSilent && inputPolls > before.inputPolls);
  assert(stillConverting(), "incomplete overlap during conversion");
  return { attempts, usbfileModelUs, maxUsbfileModelUs, sharedResources: resources(),
    dictionaryReads: dictReads() - before.reads, pixels: pixels - before.pixels,
    nonSilent: nonSilent - before.nonSilent, inputPolls: inputPolls - before.inputPolls };
}

function* stress(initial, initialResources) {
  assert.match(yield* cdc("DIR /sd"), /STAGE4A\.TXT/i);
  assert.match(yield* cdc("USBFILE RO"), /USBFILE read-only permission/);
  yield* usb.controlOut(fileControl(3), "File CDC DTR");
  const file = fileSession();
  yield* file(OP.HELLO, Uint8Array.of(1, 1));
  const opened = yield* file(OP.OPEN_READ, Buffer.from("/sd/STAGE4A.TXT"));
  const oldHandle = opened.subarray(0, 8);
  const before = { pixels, nonSilent, reads: sd.reads };
  yield* usb.write(2, Buffer.from("RUN /bin/border.xap\r"), "launch Border Guard with USBFILE open");
  const audioDeadline = chip.clock.micros + 2_000_000;
  yield* usb.wait("Border Guard audio while File CDC is open", () =>
    nonSilent > before.nonSilent || chip.clock.micros >= audioDeadline);
  assert.ok(nonSilent > before.nonSilent, "no non-silent PWM during File CDC");
  const live = resources();
  assert.ok(live.handles.length > 0 && live.leases.length > 0, "no simultaneous VFS and XIP lease");
  const request = join(oldHandle, Uint8Array.of(sdContents.length, 0));
  assert.deepEqual(Buffer.from(yield* file(OP.READ, request)), sdContents);
  assert.ok(sd.reads > before.reads, "USBFILE did not access the simulated SD card");
  const usbfileReadResponseModelUs = file.lastResponseModelUs;
  keys = [cancelDuringAudio ? { ...key(3), cancel: true } : esc];
  keysAfter = chip.clock.micros;
  const response = yield* shellOutput(prompt);
  const completedApp = session;
  assert.match(response, cancelDuringAudio ? /native=app-cancelled/ : /native=hello-ok/);
  assert.equal(completedApp.calls[5], 0);
  assert.ok(completedApp.vfsRetired && completedApp.guardIntact);
  if (cancelDuringAudio) assert.ok([0, 0x103].includes(completedApp.calls[4]));
  assert.doesNotMatch(response, /audio_underruns=[1-9]|Error:|recovery=/);
  yield* file(OP.DISCONNECT);
  yield* usb.controlOut(fileControl(0), "File CDC DTR dropped");
  assert.match(yield* cdc("USBFILE STATUS"), /USBFILE unloaded/);
  assert.deepEqual(resources(), initialResources);
  assert.deepEqual(yield* free(), initial);

  assert.match(yield* cdc("USBFILE RO"), /USBFILE read-only permission/);
  yield* usb.controlOut(fileControl(3), "File CDC reconnected");
  const reopened = fileSession();
  yield* reopened(OP.HELLO, Uint8Array.of(1, 1));
  assert.notEqual(reopened.generation, file.generation);
  yield* reopened(OP.READ, request, STATUS.STALE_HANDLE);
  // The wire protocol closes the transport after replying to a stale session.
  yield* reopened(OP.READ, request, STATUS.STALE_SESSION, file.generation);
  yield* usb.controlOut(fileControl(0), "File CDC closed");
  assert.match(yield* cdc("USBFILE STATUS"), /USBFILE unloaded/);
  assert.deepEqual(resources(), initialResources);
  assert.equal(sd.writes, 0);
  console.log(JSON.stringify({ stress: response, cancelled: cancelDuringAudio, app: completedApp, live, usbfileReadResponseModelUs, sdReads: sd.reads, sdWrites: sd.writes,
    pixels: pixels - before.pixels, nonSilent: nonSilent - before.nonSilent, staleHandleRejected: true, staleSessionRejected: true, serviceLifecycle }));
}

function* localHandoff() {
  yield* usb.wait("local Editor INIT", () => session?.path === "/bin/editor.xap" && session.init === 0);
  keys = [..."RUN /bin/border.xap", "\r"].map(code => key(code));
  keysAfter = chip.clock.micros + 150_000;
  yield* usb.wait("local Shell handed foreground to Border Guard", () =>
    session.path === "/bin/border.xap" && session.init === 0);
  const before = { pixels, nonSilent };
  keys = [key(" "), esc];
  keysAfter = chip.clock.micros + 150_000;
  yield* usb.wait("Border Guard returned to local Editor", () =>
    sessions.length === 3 && session.path === "/bin/editor.xap" && session.init === 0);
  const [editor, border] = sessions;
  assert.equal(editor.calls[5], 0);
  assert.equal(border.calls[5], 0);
  assert.ok(editor.vfsRetired && border.vfsRetired);
  assert.equal(editor.owner, border.owner);
  assert.ok(pixels > before.pixels && nonSilent > before.nonSilent);
  console.log(JSON.stringify({ localAppHandoff: sessions, pixels: pixels - before.pixels,
    nonSilent: nonSilent - before.nonSilent }));
}

function* exercise() {
  if (liveConversion) {
    yield* usb.wait("USB device enabled", () => usb.enabled);
    yield* usb.enumerate(false, false, true, true);
    yield* usb.controlOut(Uint8Array.of(0x21, 0x22, 3, 0, 0, 0, 0, 0), "Shell CDC DTR");
    for (let packet = 0; packet < 4; packet++) yield* usb.read(2, "Shell CDC greeting");
    assert.match(yield* cdc("DIR /sd"), /IME\.CLP/i);
    assert.match(yield* cdc("USBFILE RO"), /USBFILE read-only permission/);
    yield* usb.controlOut(fileControl(3), "File CDC DTR");
    liveFile = fileSession();
    yield* liveFile(OP.HELLO, Uint8Array.of(1, 1));
    liveFileHandle = (yield* liveFile(OP.OPEN_READ, Buffer.from("/sd/STAGE4A.TXT"))).subarray(0, 8);
    const handoff = sessions.length;
    yield* usb.write(2, Buffer.from("RUN /bin/editor.xap\r"), "launch Editor with USBFILE open");
    yield* usb.wait("USBFILE and Editor launched", () => sessions.length > handoff &&
      (session?.presents > 0 || session?.calls[0] < 0 || session?.calls[2] < 0));
    assert(session?.presents > 0, "qualification Editor failed before its first frame");
  }
  if (ime) {
    yield* usb.wait("local Editor first frame", () => session?.path === "/bin/editor.xap" && session.presents > 0);
    const evidence = yield* ime.exercise();
    if (liveConversion) {
      assert.equal(audioUnderruns, 0, "Audio underruns before conversion ACK");
      assert.equal(sd.writes, 0);
      evidence.audioUnderruns = audioUnderruns;
    }
    console.log(JSON.stringify({ productIme: evidence, resources: resources(), app: session, timings, core0Steps, readWait, servicePspAtDispatch, storage: storageEvidence() }));
    if (!allApps && !stressMode) return;
    if (!sd.online) sd.insert();
  }
  if (selection === "local") return yield* localHandoff();
  yield* usb.wait("USB device enabled", () => usb.enabled);
  yield* usb.enumerate(false, false, true, true);
  yield* usb.controlOut(Uint8Array.of(0x21, 0x22, 3, 0, 0, 0, 0, 0), "Shell CDC DTR");
  for (let packet = 0; packet < 4; packet++) yield* usb.read(2, "Shell CDC greeting");
  const modules = yield* cdc("MODULES");
  assert.match(modules, /XSV [0-9A-F]{8} @0x[0-9a-f]{8}/);
  assert.equal(modules, yield* cdc("SERVICES"));
  const initial = yield* free();
  const initialResources = resources();
  assert.deepEqual(initialResources, { handles: [], leases: [] });
  console.log(JSON.stringify({ modules, memory: initial, resources: initialResources, localHandoff: sessions[0] }));
  assert.equal(chip.readUint8(symbols.foregroundLog + 0x183), 0, "foreground quarantined at CDC handoff");

  if (selection === "diagnostics") {
    const memory = {};
    for (const flag of ["/C", "/C 0", "/C 1", "/D", "/F 0"]) {
      const response = yield* cdc("MEM " + flag);
      assert.match(response, /native=hello-ok/);
      memory[flag] = response;
    }
    console.log(JSON.stringify({ memory, serviceLifecycle, resources: resources() }));
    return;
  }
  if (stressMode) return yield* stress(initial, initialResources);
  if (selection === "init-failure") {
    const response = yield* cdc(picker);
    const failure = sessions.at(-1);
    console.log(JSON.stringify({ response, failure, resources: resources() }));
    assert.match(response, /recovery=hello-exit/);
    assert.equal(failure.path, "/bin/littwren.xap");
    assert.equal(failure.init, -4, "fixture must omit the required timer binding");
    assert.equal(failure.calls[4], undefined, "STOP was called after failed INIT");
    assert.equal(failure.calls[5], 0, "DEINIT did not reclaim partial INIT");
    assert.ok(failure.vfsRetired);
    assert.deepEqual(resources(), initialResources);
    assert.equal(chip.readUint8(symbols.foregroundLog + 0x183), 0);
    assert.deepEqual(yield* free(), initial);
    return;
  }

  for (let round = 1; round <= rounds; round++) {
    const direct = allApps || selection === "picker"
      ? apps.filter(app => !app.consoleKeys) : apps;
    for (const app of direct) {
      const before = { pixels, samples, nonSilent, sessions: sessions.length };
      keys = app.keys?.slice() ?? [];
      keysAfter = chip.clock.micros;
      keyFrame = 0;
      keyAudio = nonSilent;
      const response = app.consoleKeys ? yield* runPicker(app) : yield* cdc(app.command);
      const completed = sessions.slice(before.sessions);
      const evidence = {
        round, app: app.name, response, completed, unconsumedKeys: keys,
        pixels: pixels - before.pixels, samples: samples - before.samples,
        nonSilent: nonSilent - before.nonSilent, resources: resources(),
      };
      console.log(JSON.stringify(evidence));
      keys = [];
      assert.doesNotMatch(response, /Error:|recovery=|Application ended with an error/, app.name);
      assert.match(response, /native=(hello-ok|app-cancelled)/, app.name);
      if (app.name === "console") assert.match(response, /SRAM arena free \d+ B, largest \d+ B/);
      if (app.name === "textfield") assert.match(response, /\nx\n/);
      assert.equal(completed.length, 1);
      assert.equal(completed[0].init, 0);
      assert.equal(completed[0].calls[5], 0);
      assert.ok(completed[0].vfsRetired);
      assert.ok(completed[0].guardIntact, app.name + " overwrote the PSP guard");
      assert.deepEqual(evidence.resources, initialResources, app.name + " left a handle or lease");
      assert.equal(evidence.unconsumedKeys.length, 0, app.name + " did not receive all scheduled input");
      if (app.name !== "littwren" && app.name !== "timer" && app.name !== "console") {
        assert.ok(evidence.pixels > 0, app.name + " drew no LCD pixels");
      }
      if (app.audio) assert.ok(evidence.nonSilent > 0, app.name + " wrote no non-silent PWM samples");
      assert.equal(chip.readUint8(symbols.foregroundLog + 0x183), 0, app.name + " quarantined");
      assert.deepEqual(yield* free(), initial, app.name + " changed MEM /F");
    }
    if (allApps || selection === "picker") {
      yield* cyclePicker(round, initial, initialResources);
    }
  }
}

const test = exercise();
let complete = false;
let previousStage;
let previousSample = 0;
const wallBudget = Number(process.env.LITTLEDORS_MODEL_WALL_MS ?? 600_000);
assert(Number.isSafeInteger(wallBudget) && wallBudget > 0);
const deadline = Date.now() + wallBudget;
const stepBudget = Number(process.env.LITTLEDORS_MODEL_STEPS ?? 12_000_000_000);
assert(Number.isSafeInteger(stepBudget) && stepBudget > 0);
try {
  for (let steps = 0; steps < stepBudget; steps++) {
    if ((steps & 1023) === 0 && Date.now() >= deadline) break;
    if (reset) assert.fail("unexpected watchdog reset");
    if (test.next().done) {
      complete = true;
      console.log(JSON.stringify({ completedRounds: rounds, apps: apps.map(app => app.name) }));
      break;
    }
    if (sdImeMode && (usb.stage !== previousStage || chip.clock.micros - previousSample > 2_000_000)) {
      previousStage = usb.stage;
      previousSample = chip.clock.micros;
      console.log(JSON.stringify({ stage: usb.stage, modelUs: chip.clock.micros, reads: sd.reads, pendingKeys: keys.length, sdCalls: Object.fromEntries(sdCalls), apiErrors: session?.apiErrors, resources: resources() }));
    }
    const idle = cpu.waiting && chip.core1.waiting && !chip.pioActiveSmCount
      ? chip.clock.nanosToNextAlarm : 0;
    if (idle > 1000) {
      const cycles = Math.floor(idle * chip.clkSys / 1e9);
      cpu.cycles += cycles;
      chip.core1.cycles += cycles;
      chip.stepThings(cycles);
    } else {
      chip.step();
    }
  }
  assert.ok(complete, "model timed out at " + usb.stage);
} finally {
  console.log(JSON.stringify({ stage: usb.stage, micros: chip.clock.micros, pc: cpu.PC.toString(16), reset }));
  if (sdImeMode) console.log(JSON.stringify({ sdCalls: Object.fromEntries(sdCalls), timings, core0Steps, reads: sd.reads, readWait, servicePspAtDispatch, storage: storageEvidence() }));
  assert(snapshot.equals(chip.flash.subarray(0, snapshot.length)), "model mutated Flash");
}
