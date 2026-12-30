import assert from "node:assert/strict";

const AVAILABLE = 1 << 10;
const STALL = 1 << 11;
const outControl = ep => 0x84 + ep * 8;
const setup = (type, request, value, index, length) =>
  Uint8Array.of(type, request, value & 255, value >> 8, index & 255, index >> 8, length & 255, length >> 8);

class DisplayScreen {
  constructor(chip, address) {
    this.chip = chip;
    this.address = address;
    this.rows = [" ".repeat(16), " ".repeat(16)];
    this.row = 0;
    this.column = 0;
  }

  newline() {
    this.column = 0;
    if (this.row === 1) this.rows = [this.rows[1], " ".repeat(16)];
    else this.row++;
  }

  snapshot() {
    const offset = this.address - 0x20000000;
    return Buffer.from(this.chip.sram.subarray(offset, offset + 32)).toString();
  }

  compare(bytes) {
    for (const text of bytes.toString("latin1").match(/\x1b\[2J|\x1b\[H|[^]/g) ?? []) {
      if (text === "\x1b[2J") this.rows = [" ".repeat(16), " ".repeat(16)];
      else if (text === "\x1b[H") [this.row, this.column] = [0, 0];
      else if (text === "\n") this.newline();
      else if (text === "\r") this.column = 0;
      else if (text >= " " && text <= "~") {
        if (this.column === 16) this.newline();
        const row = this.rows[this.row];
        this.rows[this.row] = row.slice(0, this.column) + text + row.slice(++this.column);
      }
    }
    assert.equal(this.snapshot(), this.rows.join(""));
  }
}

export class UsbDeviceTest {
  constructor(chip, image, app, wire, bootStatus = /^native=hello-ok/) {
    this.chip = chip;
    this.usb = chip.usbCtrl;
    this.incoming = Array.from({ length: 16 }, () => []);
    this.armed = new Map();
    this.wire = wire;
    this.enabled = false;
    this.reset = false;
    this.done = false;
    this.stage = "waiting for USB controller enable";
    this.test = app ? this.exerciseApp(app) : this.exercise(image && Buffer.from(image), bootStatus);
    this.image = image;
    this.usb.onUSBEnabled = () => { this.enabled = true; };
    this.usb.onResetReceived = () => { this.reset = true; };
    this.usb.onEndpointWrite = (ep, data, length = data.length) =>
      this.incoming[ep].push(Buffer.from(data.subarray(0, length)));

    // The model clears AVAILABLE as soon as firmware arms OUT. Keep it
    // asserted until a host packet completes, as the RP2040 driver expects.
    const update = this.usb.DPRAMUpdated.bind(this.usb);
    this.usb.DPRAMUpdated = (offset, value) => {
      if (this.holdCdc && offset === 0x90 && (value & AVAILABLE)) {
        assert.equal(this.heldCdc, undefined, "CDC IN overwritten while busy");
        this.heldCdc = () => update(offset, value);
        return;
      }
      update(offset, value);
      if (offset >= outControl(0) && offset <= outControl(15) &&
          (offset - outControl(0)) % 8 === 0 && (value & AVAILABLE) !== 0) {
        const ep = (offset - outControl(0)) / 8;
        this.armed.set(ep, value & 0x3ff);
        this.chip.usbDPRAMView.setUint32(offset, value, true);
      }
    };
    const finish = this.usb.finishRead.bind(this.usb);
    this.usb.finishRead = (ep, data, length = data.length) => {
      const offset = outControl(ep);
      const control = this.chip.usbDPRAMView.getUint32(offset, true);
      assert.ok((control & AVAILABLE) !== 0, `OUT endpoint ${ep} no longer armed`);
      this.chip.usbDPRAMView.setUint32(offset, control & ~AVAILABLE, true);
      finish(ep, data, length);
    };
  }

  *exerciseApp({ command, expected, composite, before = [], reconnect, partialBeforeReconnect, route, xapMarker, vfsProbe, card, sdOwnership, streamRemoval,
    bootStatus = /^native=hello-ok/, displayAddress, displayFaultAt, consoleTiming, interactiveFaults, usbfile, bench }) {
    if (usbfile) {
      yield* usbfile(this, setup);
      return;
    }
    yield* this.wait(this.stage, () => this.enabled);
    yield* this.enumerate(composite);
    assert.equal((yield* this.read(2, "CDC greeting")).toString(), "LittleDOʳS USB CDC\r\n");
    assert.match((yield* this.read(2, "CDC reset status")).toString(), /^reset=/);
    assert.match((yield* this.read(2, "CDC boot status")).toString(), bootStatus);
    const prompt = yield* this.read(2, "CDC prompt");
    assert.equal(prompt.toString(), "A:/> ");
    let screen = displayAddress ? new DisplayScreen(this.chip, displayAddress) : null;
    screen?.compare(prompt);
    let frozen;
    const latencies = [];
    for (const [index, [line, expected]] of before.entries()) {
      if (index === displayFaultAt) frozen = screen.snapshot();
      const start = this.chip.clock.micros;
      const response = yield* this.cdc(line, expected);
      if (line.startsWith("RUN /sd/BENCH")) console.log(response.toString());
      if (consoleTiming) latencies.push(Math.round(this.chip.clock.micros - start));
      if (frozen !== undefined) assert.equal(screen.snapshot(), frozen);
      else screen?.compare(response);
    }
    if (bench?.fired.some(({ kind }) => ["bounce", "hang"].includes(kind))) {
      const since = this.chip.clock.micros;
      yield* this.wait("SD recovery", () => bench.initializations >= 2);
      console.log(`SD reinitialized after ${Math.round((this.chip.clock.micros - since) / 1000)} ms`);
      const response = yield* this.cdc("RUN /sd/BENCH.XAP 3\r", /(?:native|recovery)=[^\r]*\r\nA:\/> $/);
      console.log(`after recovery: ${response}`);
      assert.match(response.toString(), /^seq8k/);
    }
    if (consoleTiming) console.log(JSON.stringify({ consoleResponseUs: latencies }));
    if (interactiveFaults) yield* this.exerciseInteractiveFaults();
    if (route) yield* this.exerciseRoute(route === "fault", xapMarker);
    if (sdOwnership) yield* this.exerciseSdOwnership(card);
    else if (streamRemoval) yield* this.exerciseStreamRemoval(card);
    else if (card) {
      yield* this.cdc("RUN /sd/FATAPP.XAP 37\r", "external.xsv => 37\r\nA:/> ");
      yield* this.cdc("RUN EXTERNAL.XAP 101\r", "external.xsv => 101\r\nA:/> ");
      const reads = card.reads;
      card.remove();
      yield* this.cdc("RUN /sd/FATAPP.XAP 59\r", "native=hello-missing\r\nA:/> ");
      assert.equal(card.reads, reads);
      yield* this.cdc("RUN EXTERNAL.XAP 102\r", "external.xsv => 102\r\nA:/> ");
      yield* this.cdc("TYPE /AUTOEXEC.BAT\r", "VER\n\r\nA:/> ");
      card.insert();
      yield* this.wait("SD reinitialization", () => card.initializations >= 2 && card.reads > reads);
      yield* this.cdc("RUN EXTERNAL.XAP 103\r", "external.xsv => 103\r\nA:/> ");
      yield* this.cdc("RUN /sd/FATAPP.XAP 59\r", "external.xsv => 59\r\nA:/> ");
      console.log(`SD SPI read-only: FAT XAP, removal, root VFS and reinsertion, CMD17=${card.reads}`);
    }
    if (command) {
      if (before.length) console.log("USB CDC: CWD and relative reads verified across commands");
      yield* this.cdc(command, expected);
      console.log(`USB native fixture verified: ${expected}`);
    }
    if (vfsProbe) {
      yield* this.wait("two resident STEP ticks", () => this.chip.clock.micros >= 650_000);
      yield* this.cdc("RUN EXTERNAL.XAP 37\r", "external.xsv => 37\r\nA:/> ");
      const response = yield* this.cdc("RUN EXTERNAL.XAP 99\r", /external.xsv => \d+\r\nA:\/> /);
      let token = Number(response.toString().match(/external.xsv => (\d+)/)[1]);
      assert.ok(token > 0 && token !== 37 && token !== 99);
      for (let run = 0; run < 2; run++) {
        const output = yield* this.cdc(`RUN EXTERNAL.XAP ${token}\r`,
          /VFS probe passed: STEP seek stale owner capacity token=\d+\r\nnative=hello-ok\r\nA:\/> /);
        token = Number(output.toString().match(/token=(\d+)/)[1]);
        assert.ok(token > 0 && token !== 37 && token !== 99);
      }
      console.log("USB VFS ABI: XAP and XSV STEP, foreign token, seek, close, slot reuse and exit reclamation verified");
    }
    if (reconnect) {
      if (partialBeforeReconnect) {
        yield* this.write(2, Buffer.from(partialBeforeReconnect), "CDC partial command");
        yield* this.wait("CDC partial command consumed", () => this.armed.has(2));
      }
      yield* this.enumerate(composite);
      assert.equal((yield* this.read(2, "CDC greeting")).toString(), "LittleDOʳS USB CDC\r\n");
      assert.match((yield* this.read(2, "CDC reset status")).toString(), /^reset=/);
      assert.match((yield* this.read(2, "CDC boot status")).toString(), /^native=hello-ok/);
      const reconnectedPrompt = yield* this.read(2, "CDC prompt");
      assert.equal(reconnectedPrompt.toString(), "A:/bin> ");
      if (screen && frozen === undefined) {
        screen = new DisplayScreen(this.chip, displayAddress);
        screen.compare(reconnectedPrompt);
      }
      const response = yield* this.cdc(...reconnect);
      if (frozen !== undefined) {
        assert.equal(screen.snapshot(), frozen);
        console.log("CDC and VFS recover while the Display XSV screen remains isolated");
      } else if (screen) {
        screen.compare(response);
        console.log("Display XSV cell image matches actual Shell output before and after CDC reset");
      }
      console.log("USB native shell: command sequence, child IPC and reconnect verified");
    }
    if (this.wire) {
      yield* this.cdc("CD /bin\r", "A:/bin> ");
      this.wire.started = true;
      yield* this.wait("XLINK initial read", () => this.wire.firstRead);
      yield* this.cdc("TYPE ../docs/readme.txt\r", "Profile: kagura-dev\n\r\nA:/bin> ");
      this.wire.continued = true;
      yield* this.wait("XLINK second read and close", () => this.wire.done);
      yield* this.cdc("TYPE ../AUTOEXEC.BAT\r", "VER\n\r\nA:/bin> ");
    }
  }

  *exerciseInteractiveFaults() {
    for (const argument of [1, 2]) {
      this.resetDuringXap = true;
      yield* this.write(2, Buffer.from(`RUN /bin/turns.xap ${argument}\r`), 'start continuing XAP');
      yield* this.wait('USB reset during continuing XAP', () => !this.resetDuringXap);
      yield* this.enumerate(false, true);
      assert.equal((yield* this.read(2, 'CDC fresh banner')).toString(), 'LittleDOʳS USB CDC\r\n');
      yield* this.read(2, 'CDC reset status');
      yield* this.read(2, 'CDC boot status');
      assert.equal((yield* this.read(2, 'CDC restored prompt')).toString(), 'A:/> ');
      const expected = argument === 1
        ? 'M3 25 STEPs\nnative=hello-ok\r\nA:/> '
        : 'Error: child load or INIT\r\nA:/> ';
      yield* this.cdc('RUN /bin/turns.xap\r', expected);
    }
    console.log('M3 foreground: INIT rollback, reset cancellation, recovery and STOP quarantine verified');
  }

  *exerciseRoute(fault, xapMarker) {
    yield* this.cdc("CD /bin\r", "A:/bin> ");
    assert.equal((yield* this.cdc("CONSOLE\r", "A:/bin> ")).toString(),
      "CDC capabilities=181B state=2 selected\r\nUART capabilities=181B state=1\r\nA:/bin> ");
    this.holdCdc = true;
    yield* this.write(2, Buffer.from("ECHO " + "A".repeat(56) + "\r"), "CDC hold IN");
    yield* this.wait("first CDC IN armed", () => this.heldCdc);
    const end = this.chip.clock.micros + 5000;
    yield* this.wait("CDC IN backpressure", () => this.chip.clock.micros >= end);
    assert.equal(this.incoming[2].length, 0);
    // The driver may rearm one OUT packet in hardware while IN is busy.
    this.holdCdc = false;
    this.heldCdc();
    this.heldCdc = undefined;
    const held = yield* this.read(2, "first delayed CDC packet");
    const rest = yield* this.read(2, "second delayed CDC packet");
    assert.equal(Buffer.concat([held, rest]).toString(), "A".repeat(56) + "\r\nA:/bin> ");

    if (!fault && !xapMarker) {
      this.holdCdc = true;
      yield* this.write(2, Buffer.from("ECHO reset-in-flight\r"), "CDC IN reset fixture");
      yield* this.wait("old CDC IN still armed", () => this.heldCdc);
      this.holdCdc = false;
      this.heldCdc = undefined; // Host discards the old transfer on bus reset.
      yield* this.enumerate(false);
      assert.equal((yield* this.read(2, "CDC fresh banner after held IN")).toString(), "LittleDOʳS USB CDC\r\n");
      yield* this.read(2, "CDC reset status after held IN");
      yield* this.read(2, "CDC boot status after held IN");
      assert.equal((yield* this.read(2, "CDC fresh prompt after held IN")).toString(), "A:/bin> ");
    }

    const uart = this.chip.uart[1];
    // rp2040js does not update RESET_DONE when RESET changes.
    const resets = this.chip.peripherals[0x4000c];
    const readReset = resets.readUint32.bind(resets);
    resets.readUint32 = offset => readReset(offset) & (offset === 8 ? ~(resets.reset & (1 << 23)) : -1);
    let bytes = [];
    uart.onByte = byte => bytes.push(byte);
    let txFull = false;
    const readUart = uart.readUint32.bind(uart);
    uart.readUint32 = offset => readUart(offset) |
      (offset === 0x18 ? (fault ? 8 : 0) | (txFull ? 32 : 0) : 0);
    const recv = function* (test, expected) {
      const matches = () => expected instanceof RegExp
        ? expected.test(Buffer.from(bytes).toString())
        : Buffer.from(bytes).includes(expected);
      yield* test.wait("UART reply matching " + String(expected), () => matches() ||
        /A:\/(?:bin)?> $/.test(Buffer.from(bytes).toString()));
      assert.ok(matches(), "Unexpected UART reply: " + JSON.stringify(Buffer.from(bytes).toString()));
      if (!(expected instanceof RegExp)) assert.equal(Buffer.from(bytes).toString(), expected);
      bytes = [];
    };
    yield* this.write(2, Buffer.from("CONSOLE UART\rECHO stale\r"), "switch CDC to UART");
    yield* recv(this, "Console UART\r\nA:/bin> ");
    txFull = true;
    for (const byte of Buffer.from("ECHO uart-only\r")) uart.feedByte(byte);
    const uartHeld = this.chip.clock.micros + 5000;
    yield* this.wait("UART TX FIFO full", () => this.chip.clock.micros >= uartHeld);
    assert.deepEqual(bytes, [], "UART TX progressed while FIFO was full");
    txFull = false;
    yield* recv(this, "uart-only\r\nA:/bin> ");
    assert.equal(this.incoming[2].length, 0, "UART produced an old CDC response");
    assert.equal(this.chip.gpio[4].functionSelect, 2);
    if (!fault && !xapMarker) {
      for (const [command, expected] of [
        ["HELP", /HELP VER DIR CD TYPE RUN MEM SERVICES CLS ECHO(?: PATH)?\r\nA:\/bin> /],
        ["VER", /^LittleDO[^\r]+\r\nA:\/bin> $/],
        ["DIR", /mem\.xap\r\n[\s\S]*A:\/bin> $/],
        ["CD /", "A:/> "],
        ["CD /bin", "A:/bin> "],
        ["TYPE ../AUTOEXEC.BAT", /VER\r?\n\r\nA:\/bin> $/],
        ["RUN HELLO.XAP", "Hello from Thumb\r\nnative=hello-ok\r\nA:/bin> "],
        ["MEM", /(?:FS heap 48 KiB|Flash mapped: capacity unknown)[\s\S]*A:\/bin> $/],
        ["SERVICES", /^XSV [0-9A-F]{8} @[\s\S]*A:\/bin> $/],
        ["CLS", "\x1b[2J\x1b[HA:/bin> "],
      ]) {
        for (const byte of Buffer.from(command + "\r")) uart.feedByte(byte);
        yield* recv(this, expected);
      }
    }
    if (xapMarker) {
      for (const byte of Buffer.from("RUN EXTERNAL.XAP\r")) uart.feedByte(byte);
      yield* recv(this, xapMarker + "\r\nnative=hello-ok\r\nA:/bin> ");
    }

    for (const byte of Buffer.from("ECHO pending")) uart.feedByte(byte);
    yield* this.enumerate(false);
    assert.equal((yield* this.read(2, "CDC recovery banner")).toString(), "LittleDOʳS USB CDC\r\n");
    yield* this.read(2, "CDC reset status");
    yield* this.read(2, "CDC boot status");
    assert.equal((yield* this.read(2, "CDC restored prompt")).toString(), "A:/bin> ");
    assert.equal(this.chip.gpio[4].functionSelect, fault ? 2 : 31, "lease did not follow stop result");
    assert.equal((yield* this.cdc("ECHO cdc-only\r", "cdc-only\r\nA:/bin> ")).toString(), "cdc-only\r\nA:/bin> ");
    if (xapMarker) {
      this.resetDuringXap = true;
      yield* this.write(2, Buffer.from("RUN EXTERNAL.XAP\r"), "start foreground XAP");
      yield* this.wait("USB reset during XAP STEP", () => !this.resetDuringXap);
      yield* this.enumerate(false, true);
      assert.equal((yield* this.read(2, "CDC fresh banner")).toString(), "LittleDOʳS USB CDC\r\n");
      yield* this.read(2, "CDC reset status");
      yield* this.read(2, "CDC boot status");
      assert.equal((yield* this.read(2, "CDC fresh prompt")).toString(), "A:/bin> ");
      yield* this.cdc("RUN EXTERNAL.XAP\r", xapMarker + "\r\nnative=hello-ok\r\nA:/bin> ");
    }
    if (fault) {
      yield* this.cdc("CONSOLE UART\r", "Console unavailable\r\nA:/bin> ");
    } else {
      yield* this.write(2, Buffer.from("CONSOLE UART\r"), "reacquire UART");
      yield* recv(this, "Console UART\r\nA:/bin> ");
      for (const byte of Buffer.from("ECHO reacquired\r")) uart.feedByte(byte);
      yield* recv(this, "reacquired\r\nA:/bin> ");
    }
    console.log(`Console routing: CDC backpressure, CDC → UART → CDC, CWD, old input, ${fault ? "UART quarantine" : "UART reacquire"} verified`);
  }

  *exerciseStreamRemoval(card) {
    const base = 0x20030000;
    const reserved = 16 * 1024;
    const canary = 0x59be742a;
    this.chip.writeUint32(base + reserved, canary);
    const read = card.exchange.bind(card);
    const firstData = card.image.readUInt16LE(14) +
      card.image[16] * card.image.readUInt16LE(22) +
      Math.ceil(card.image.readUInt16LE(17) * 32 / 512);
    const compressed = card.image.subarray(firstData * 512, firstData * 512 + 4)
      .equals(Buffer.from("LZDM"));
    // The smaller input window takes a different path through FAT sector reads.
    const cutSector = firstData + (compressed ? 2 : 6);
    let removed = false;
    let privateData = false;
    card.exchange = byte => {
      if (!card.online) return 0xff;
      const commandEnd = card.frame.length === 5;
      const response = read(byte);
      if (commandEnd && !removed && card.frame[0] === 0x51 &&
          Buffer.from(card.frame).readUInt32BE(1) === cutSector) {
        privateData = this.chip.readUint32(base) !== 0;
        removed = true;
        console.log("virtual SD cut after private data:", privateData);
        card.remove();
      }
      return response;
    };
    const failed = yield* this.cdc("RUN /sd/FATAPP.XAP\r", "recovery=hello-read\r\nA:/> ");
    assert.ok(removed && privateData, "card removed before loading any execution bytes");
    assert.ok(!failed.includes("arena-ok"));
    for (let at = base; at < base + reserved; at += 4) {
      assert.equal(this.chip.readUint32(at), 0, "unpublished image was not scrubbed");
    }
    assert.equal(this.chip.readUint32(base + reserved), canary);
    card.insert();
    yield* this.wait("SD reinitialization", () => card.initializations >= 2);
    console.log("virtual SD reinitialized");
    yield* this.cdc("RUN /bin/hello.xap\r", "Hello from Thumb\r\nnative=hello-ok\r\nA:/> ");
    assert.equal(this.chip.readUint32(base + reserved), canary);
    console.log("SD streaming: removed after private placement, scrubbed, remounted, executed");
  }

  *exerciseSdOwnership(card) {
    const ready = [0, 0, 0, 0, 0, 0];
    const eject = [0x1b, 0, 0, 0, 2, 0];
    const sync = [0x35, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    yield* this.cdc("SDSTATUS\r", "SD VfsOwned generation=1\r\nA:/> ");
    yield* this.cdc("DIR /sd\r", /fatapp\.xap[\s\S]*A:\/> /i);
    yield* this.scsi(20, ready, 0, false, 1);
    yield* this.cdc("SDMSC\r", "SD MSC ready (read-only)\r\nA:/> ");
    yield* this.cdc("SDMSC\r", "Error: SD is not VFS-owned\r\nA:/> ");
    yield* this.cdc("DIR /sd\r", "Error: directory\r\nA:/> ");
    yield* this.cdc("TYPE /docs/readme.txt\r", /Profile: storage-dev[\s\S]*A:\/> /);
    yield* this.scsi(21, ready, 0, false, 1); // OUT was armed in the old generation.
    yield* this.scsi(28, ready, 0, false);
    const block = yield* this.scsi(22, [0x28, 0, 0, 0, 0, 0, 0, 0, 1, 0], 512, true);
    assert.deepEqual(block, card.image.subarray(0, 512));
    yield* this.scsi(23, [0x2a, 0, 0, 0, 0, 0, 0, 0, 1, 0], 512, false, 1);
    yield* this.scsi(24, eject, 0, false, 1);
    yield* this.scsi(25, sync, 0, false);
    yield* this.scsi(26, eject, 0, false);
    yield* this.wait("FAT remount after SCSI eject", () => card.reads >= 3 && this.chip.clock.micros >= 800_000);
    yield* this.cdc("SDSTATUS\r", "SD VfsOwned generation=3\r\nA:/> ");
    yield* this.cdc("DIR /sd\r", /fatapp\.xap[\s\S]*A:\/> /i);
    yield* this.cdc("SDMSC\r", "SD MSC ready (read-only)\r\nA:/> ");
    yield* this.enumerate(true);
    yield* this.read(2, "CDC greeting after reset");
    yield* this.read(2, "CDC reset status after reset");
    yield* this.read(2, "CDC boot status after reset");
    yield* this.read(2, "CDC prompt after reset");
    yield* this.cdc("SDSTATUS\r", "SD Quarantined generation=4\r\nA:/> ");
    yield* this.scsi(27, ready, 0, false, 1);
    console.log("SD ownership: VFS detach, SD MSC sector read and write protection, synchronized eject, remount, USB reset quarantine");
  }

  step() {
    this.done = this.test.next().done;
  }

  status() {
    return `USB stage: ${this.stage}; enabled=${this.enabled}; reset=${this.reset}`;
  }

  *wait(stage, ready) {
    this.stage = stage;
    while (!ready()) yield;
  }

  *read(ep, stage) {
    yield* this.wait(stage, () => this.incoming[ep].length > 0);
    return this.incoming[ep].shift();
  }

  *write(ep, bytes, stage) {
    // Require a live arm even if a previous configuration recorded the EP.
    yield* this.wait(stage, () =>
      this.armed.has(ep) &&
      (this.chip.usbDPRAMView.getUint32(outControl(ep), true) & AVAILABLE) !== 0);
    assert.ok(bytes.length <= this.armed.get(ep), `OUT exceeds EP${ep} capacity`);
    this.armed.delete(ep);
    this.usb.endpointReadDone(ep, bytes);
  }

  *controlOut(request, stage) {
    assert.equal(this.incoming[0].length, 0);
    this.usb.sendSetupPacket(request);
    assert.equal((yield* this.read(0, stage)).length, 0);
    yield;
  }

  *controlIn(request, count, stage) {
    assert.equal(this.incoming[0].length, 0);
    this.usb.sendSetupPacket(request);
    const packets = [];
    let total = 0;
    while (total < count) {
      const packet = yield* this.read(0, stage);
      assert.ok(packet.length > 0 && packet.length <= 64);
      total += packet.length;
      packets.push(packet);
      if (packet.length < 64) break;
    }
    assert.equal(total, count, stage);
    yield* this.write(0, Buffer.alloc(0), `${stage} status`);
    // Let the controller model deliver the OUT acknowledgement.
    yield* this.wait(`${stage} status completion`, () =>
      (this.chip.usbDPRAMView.getUint32(outControl(0), true) & AVAILABLE) === 0);
    yield;
    return Buffer.concat(packets);
  }

  *enumerate(composite, resetStarted = false, usbfile = false, maintenance = this.maintenanceDescriptor ?? false) {
    if (!resetStarted) {
      if (this.firstResetDelayUs) {
        const attached = 1 << 16;
        yield* this.wait("USB D+ pull-up", () => this.chip.readUint32(0x5011004c) & attached);
        const deadline = this.chip.clock.micros + this.firstResetDelayUs;
        yield* this.wait("host attachment delay", () => this.chip.clock.micros >= deadline);
        this.firstResetDelayUs = 0;
      }
      this.reset = false;
      this.armed.clear();
      this.usb.resetDevice();
    }
    yield* this.wait("bus reset", () => this.reset);
    const prefix = yield* this.controlIn(setup(0x80, 6, 0x100, 0, 8), 8, "device header at address zero");
    yield* this.controlOut(setup(0, 5, 1, 0, 0), "SET_ADDRESS");
    const device = yield* this.controlIn(setup(0x80, 6, 0x100, 0, 18), 18, "device descriptor");
    assert.deepEqual(device.subarray(0, 8), prefix);
    assert.deepEqual([...device.subarray(0, 2)], [18, 1]);
    assert.equal(device[7], 64);
    assert.equal(device.readUInt16LE(8), 0xc0de);
    assert.equal(device.readUInt16LE(10), usbfile ? 0xcaff : 0xcafe);

    const header = yield* this.controlIn(setup(0x80, 6, 0x200, 0, 9), 9, "configuration header");
    const length = header.readUInt16LE(2);
    assert.equal(length, (composite ? 101 : 70) + (usbfile ? 61 : 0) + (maintenance ? 17 : 0));
    const config = yield* this.controlIn(
      setup(0x80, 6, 0x200, 0, length), length, "configuration descriptor");
    assert.deepEqual(config.subarray(0, 9), header);
    const interfaces = [];
    const endpoints = [];
    let current;
    for (let index = 9; index < config.length;) {
      const size = config[index];
      const type = config[index + 1];
      assert.ok(size >= 2 && index + size <= config.length, "invalid descriptor length");
      if (type === 4) {
        assert.equal(size, 9);
        current = { number: config[index + 2], expected: config[index + 4], count: 0 };
        if (maintenance && current.number === header[4] - 1) {
          assert.deepEqual([...config.subarray(index + 4, index + 8)], [0, 0xff, 0, 1]);
        }
        interfaces.push(current);
      } else if (type === 5) {
        assert.equal(size, 7);
        assert.ok(current);
        current.count++;
        endpoints.push([current.number, config[index + 2], config[index + 3],
          config.readUInt16LE(index + 4)]);
      }
      index += size;
    }
    assert.equal(interfaces.length, header[4]);
    for (const iface of interfaces) assert.equal(iface.count, iface.expected);
    const expected = [[0, 0x81, 3, 8], [1, 0x02, 2, 64], [1, 0x82, 2, 64]];
    if (composite) expected.push([2, 0x03, 2, 64], [2, 0x83, 2, 64]);
    if (usbfile) {
      const control = composite ? 3 : 2;
      expected.push([control, 0x85, 3, 8], [control + 1, 0x04, 2, 64], [control + 1, 0x84, 2, 64]);
    }
    assert.deepEqual(endpoints.sort((a, b) => a[1] - b[1]), expected.sort((a, b) => a[1] - b[1]));
    yield* this.controlOut(setup(0, 9, 1, 0, 0), "SET_CONFIGURATION");
    if (!usbfile) yield* this.controlOut(setup(0x21, 0x22, 3, 0, 0), "CDC SET_CONTROL_LINE_STATE");
    return header[4];
  }

  *cdc(command, expected) {
    yield* this.write(2, Buffer.from(command), "CDC OUT");
    let data = Buffer.alloc(0);
    do {
      data = Buffer.concat([data, yield* this.read(2, `CDC response to ${JSON.stringify(command.trim())} after ${JSON.stringify(data.toString())}`)]);
      assert.ok(data.length <= 2048, "CDC output exceeds test limit");
    } while (!(expected instanceof RegExp ? expected.test(data.toString()) : data.includes(expected)));
    return data;
  }

  *scsi(tag, cdb, count, incoming, expectedStatus = 0) {
    const request = Buffer.alloc(31);
    request.writeUInt32LE(0x43425355, 0);
    request.writeUInt32LE(tag, 4);
    request.writeUInt32LE(count, 8);
    request[12] = incoming ? 0x80 : 0;
    request[14] = cdb.length;
    request.set(cdb, 15);
    yield* this.write(3, request, `MSC CBW opcode ${cdb[0]}`);
    if (!incoming && count > 0) {
      yield* this.wait("MSC data OUT halted", () => this.stalled(0x03));
      yield* this.clearHalt(0x03);
    }
    const packets = [];
    if (incoming) {
      for (let offset = 0; offset < count; offset += 64) {
        const packet = yield* this.read(3, "MSC SCSI data IN");
        assert.equal(packet.length, Math.min(64, count - offset));
        packets.push(packet);
      }
    }
    const status = yield* this.read(3, "MSC CSW");
    assert.equal(status.length, 13);
    assert.equal(status.readUInt32LE(0), 0x53425355);
    assert.equal(status.readUInt32LE(4), tag);
    assert.equal(status.readUInt32LE(8), incoming ? 0 : count);
    assert.equal(status[12], expectedStatus);
    return Buffer.concat(packets);
  }

  stalled(address) {
    const ep = address & 15;
    const offset = outControl(ep) - (address & 0x80 ? 4 : 0);
    return (this.chip.usbDPRAMView.getUint32(offset, true) & STALL) !== 0;
  }

  *clearHalt(address) {
    yield* this.controlOut(setup(2, 1, 0, address, 0), `CLEAR_HALT ${address}`);
  }

  *botRecovery() {
    yield* this.write(3, Buffer.alloc(31), "invalid MSC CBW");
    yield* this.wait("invalid CBW halts both endpoints", () => this.stalled(0x03) && this.stalled(0x83));
    yield* this.clearHalt(0x03);
    assert.ok(this.stalled(0x03), "CLEAR_HALT before class reset released BOT");
    yield* this.controlOut(setup(0x21, 0xff, 0, 2, 0), "MSC BOT reset");
    yield* this.clearHalt(0x83);
    yield* this.clearHalt(0x03);
    assert.ok(!this.stalled(0x03) && !this.stalled(0x83), "BOT reset left endpoints halted");
    yield* this.scsi(5, [0, 0, 0, 0, 0, 0], 0, false);
  }

  *exercise(image, bootStatus) {
    yield* this.wait(this.stage, () => this.enabled);
    for (let cycle = 0; cycle < 2; cycle++) {
      yield* this.enumerate(image !== null);
      assert.equal((yield* this.read(2, "CDC greeting")).toString(), "LittleDOʳS USB CDC\r\n");
      assert.match((yield* this.read(2, "CDC reset status")).toString(), /^reset=/);
      const status = (yield* this.read(2, "CDC boot status")).toString();
      if (image) {
        assert.match(status, bootStatus);
        yield* this.cdc("VER\r", "LittleDOʳS 0.1.1");
        assert.deepEqual(
          yield* this.controlIn(setup(0xa1, 0xfe, 0, 2, 1), 1, "MSC GET_MAX_LUN"),
          Buffer.from([0]));
        const capacity = yield* this.scsi(1, [0x25, 0, 0, 0, 0, 0, 0, 0, 0, 0], 8, true);
        assert.equal(capacity.readUInt32BE(0), image.length / 512 - 1);
        assert.equal(capacity.readUInt32BE(4), 512);
        const block = yield* this.scsi(2, [0x28, 0, 0, 0, 0, 0, 0, 0, 1, 0], 512, true);
        assert.deepEqual(block, Buffer.from(image.subarray(0, 512)));
        yield* this.scsi(3, [0x2a, 0, 0, 0, 0, 0, 0, 0, 1, 0], 512, false, 1);
        const sense = yield* this.scsi(4, [3, 0, 0, 0, 18, 0], 18, true);
        assert.equal(sense[2], 7);
        assert.equal(sense[12], 0x27);
        yield* this.botRecovery();
      } else {
        assert.match(status, /^recovery=mount/);
        for (const length of [63, 64]) {
          const payload = Buffer.alloc(length, length);
          yield* this.write(2, payload, "recovery CDC OUT");
          assert.deepEqual(yield* this.read(2, "recovery CDC IN"), payload);
        }
        assert.equal((yield* this.read(2, "CDC full packet ZLP")).length, 0);
        const tail = Buffer.of(0x43);
        yield* this.write(2, tail, "recovery CDC trailing byte");
        assert.deepEqual(yield* this.read(2, "recovery CDC trailing echo"), tail);
      }
      // No physical detach in this model. Deconfigure explicitly, then
      // drive a second bus reset and standard enumeration.
      yield* this.controlOut(setup(0, 9, 0, 0, 0), "SET_CONFIGURATION zero");
      for (const queue of this.incoming) assert.equal(queue.length, 0, "unexpected queued packet");
    }
    if (image) assert.deepEqual(Buffer.from(this.image), image, "LittleFS flash changed");
    console.log(`USB ${image ? "CDC+read-only MSC" : "recovery CDC"}: two enumeration cycles verified`);
  }
}
