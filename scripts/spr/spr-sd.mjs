// SPDX-License-Identifier: Apache-2.0
// SPR: the shared virtual card with the things a real one has and the base
// model leaves out: wire time, access latency, power-up time, the PicoCalc
// V2.0 detect pin (GPIO 22), and injected faults. Model evidence only.
import { VirtualSd } from "../emulate-sd.mjs";

export class SprSd extends VirtualSd {
  // detect: card-detect GPIO; wire: charge 8 SPI clocks per byte;
  // latencyUs: CMD17 to data token; readyUs: ACMD41 stays idle until then;
  // deadUs: no answer at all until then;
  // programUs: the card holds the line busy that long after a written sector;
  // programNextUs: the same after a block of a CMD25 run (default: programUs,
  // a card that gains nothing from the run).
  // nextUs: CMD18, end of a block to the next token (default: latencyUs, a
  // card that does not read ahead).
  constructor(chip, image, { detect = 22, wire = false, latencyUs = 0, readyUs = 0, deadUs = 0, nextUs = latencyUs, programUs = 0, programNextUs = programUs, ...rest } = {}) {
    super(chip, image, { sharedBoard: true, ...rest });
    Object.assign(this, { detect, latencyUs, readyUs, deadUs, nextUs, programUs, programNextUs, busyUntil: 0, runs: 0, poweredAt: 0, faults: [], fired: [], hold: 0, log: [] });
    this.aborts = [];
    chip.gpio[17].addListener?.(() => {
      if (chip.gpio[17].outputValue && this.open) { const now = chip.clock.micros; this.aborts.push({ us: Math.round(now), read: this.reads, cursor: this.cursor, of: this.reply.length, sinceByteUs: +(now - this.lastAt).toFixed(1), sinceCommandUs: Math.round(now - this.commandAt), pc: (chip.core0 ?? chip.core).PC.toString(16), lr: ((chip.core0?.regs.r ?? chip.core.registers)[14] >>> 0).toString(16) }); this.open = false; }
    });
    chip.gpio[20].setInputValue(true);
    chip.gpio[detect].setInputValue(false);
    if (wire) {
      const spi = chip.spi[0];
      let pending = 0;
      const fire = () => spi.completeTransmit(pending); // the RP2040 model calls it, the RP2350 model calls .fire
      const alarm = chip.clock.createAlarm(Object.assign(fire, { fire }));
      spi.onTransmit = byte => {
        const writes = this.writes;
        pending = this.exchange(byte);
        if (this.writes !== writes) this.busyUntil = chip.clock.micros + (this.write?.multiple ? this.programNextUs : this.programUs);
        else if (pending !== 0x05 && chip.clock.micros < this.busyUntil && !chip.gpio[17].outputValue) pending = 0;
        // "hang": the controller itself stops for 20 ms in the middle of a sector.
        const stop = this.hangNow || this.hangAt && this.cursor >= this.hangAt ? 20e6 : 0;
        if (stop) { this.hangAt = 0; this.hangNow = false; }
        alarm.schedule(stop + 8e9 / (spi.clockFrequency || 12e6));
      };
    }
  }
  remove() {
    this.online = false;
    this.resetExchange();
    this.chip.gpio[this.detect ?? 20].setInputValue(true);
  }
  insert() {
    this.online = true;
    this.idleClocks = 0;
    this.poweredAt = this.chip.clock.micros;
    this.chip.gpio[this.detect].setInputValue(false);
  }
  /** The detect switch opens for a moment; the card itself is unaffected. */
  bounce() {
    this.chip.gpio[this.detect].setInputValue(true);
    this.chip.gpio[this.detect].setInputValue(false);
  }
  nextBlock(now, wait, lead) {
    const s = this.stream, at = s.lba++ * 512;
    if (at + 512 > this.image.length) throw Error("CMD18 past the end of the card");
    this.reads++; this.readsByLba.set(at / 512, (this.readsByLba.get(at / 512) ?? 0) + 1);
    const data = this.image.subarray(at, at + 512);
    let crc = 0; for (const b of data) { crc ^= b << 8; for (let i = 0; i < 8; i++) crc = ((crc << 1) ^ (crc & 0x8000 ? 0x1021 : 0)) & 0xffff; }
    s.lead = lead; s.block = [0xfe, ...data, crc >> 8, crc & 0xff]; s.at = 0; s.from = now + wait;
    const fault = this.faults.find(f => f.at === this.reads);
    if (fault) {
      this.fired.push({ ...fault, us: Math.round(now), run: true });
      if (fault.kind === "crc") s.block[514] ^= 1;
      if (fault.kind === "error") s.block = [0x08];
      if (fault.kind === "silent") s.from = Infinity;
      if (fault.kind === "bounce") this.bounce();
      if (fault.kind === "hang") s.hang = true;
    }
  }
  // The data phase of CMD18: blocks until CMD12, whose own bytes go in while
  // data goes out; then a stuff byte, the response and 10 us of busy.
  streaming(byte, now) {
    const s = this.stream;
    this.exchanges++;
    if (s.stopped) {
      if (s.stopped.length) return s.stopped.shift();
      return now < s.busy ? 0 : 0xff;
    }
    if (s.command.length || byte !== 0xff) s.command.push(byte);
    let out = 0xff;
    if (s.lead.length) out = s.lead.shift();
    else if (now >= s.from) {
      out = s.block[s.at++] ?? 0xff;
      if (s.at === 200 && s.hang) { s.hang = false; this.hangNow = true; }
      if (s.at === 515) this.nextBlock(now, this.nextUs, []);
    }
    if (s.command.length === 6) {
      if (s.command[0] !== 0x4c) throw Error("only CMD12 may follow CMD18, got " + s.command[0]);
      s.stopped = [0x7f, 0xff, 0]; s.busy = now + 10;
    }
    return out;
  }
  resetExchange() {
    super.resetExchange();
    if (this.stream && !this.stream.stopped) this.fired?.push({ kind: "CS high without CMD12", us: Math.round(this.chip.clock.micros) });
    this.stream = undefined;
  }
  exchange(byte) {
    const at = this.chip.clock.micros; this.gap = at - (this.lastAt ?? at); this.lastAt = at; if (this.gap > (this.maxGap ?? 0) && this.frame.length === 6) this.maxGap = this.gap;
    const now = this.chip.clock.micros;
    // Any traffic after a pause, answered or not: when the Core tries the card.
    if (this.gap > 20000 || !this.tried) { this.tried = true; this.log.push(["try", Math.round(now)]); }
    if (!this.online || now - this.poweredAt < this.deadUs) return 0xff;
    if (this.hold && this.frame.length === 6 && this.cursor === 1) {
      if (now < this.hold && !this.stream) return 0xff;
      if (now >= this.hold) this.hold = 0;
    }
    if (this.stream && !this.chip.gpio[17].outputValue) return this.streaming(byte, now);
    if (this.frame.length === 5 && this.frame[0] === 0x52) { // CMD18
      this.exchanges++;
      const lba = Buffer.from([...this.frame.slice(1)]).readUInt32BE(0);
      this.stream = { lba, command: [] };
      this.runs++;
      this.nextBlock(now, this.latencyUs, [0]);
      return 0xff;
    }
    const before = this.frame.length, reads = this.reads;
    const out = super.exchange(byte);
    if (before === 5 && this.frame.length === 6) {
      const command = this.frame[0] & 63;
      if (command === 41 && now - this.poweredAt < this.readyUs) this.reply = [1];
      if (command === 0) this.log.push(["cmd0", Math.round(now)]);
      if (command === 17 && this.reads !== reads) {
        this.open = true;
        this.commandAt = now;
        if (this.latencyUs) this.hold = now + this.latencyUs;
        // faults: { at: read number, kind: "crc" | "error" | "silent" | "bounce" | "hang" (needs wire) }
        const fault = this.faults.find(f => f.at === this.reads);
        if (fault) {
          this.fired.push({ ...fault, us: Math.round(now) });
          if (fault.kind === "crc") this.reply[this.reply.length - 1] ^= 1;
          if (fault.kind === "error") this.reply = [0, 0x08];
          if (fault.kind === "silent") this.reply = [0];
          if (fault.kind === "bounce") this.bounce();
          if (fault.kind === "hang") this.hangAt = 200;
        }
      }
    }
    if (this.open && this.frame.length === 6 && this.reply.length > 4 && this.cursor >= this.reply.length) this.open = false;
    return out;
  }
}
