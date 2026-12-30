// SPDX-License-Identifier: Apache-2.0
// Phase 8 M4.6: a small behavioural peer for the PicoCalc onboard PSRAM
// (ESP-PSRAM64H class, 8 MiB) on the rp2040js GPIO pins. Not a device model:
// it implements only what the LittleDOʳS backend uses and asserts the bus
// rules the backend promises, so the real firmware path can run in the CPU
// model.
//
//  * Pins: SIO0..3 = GP2..5, CS = GP20, SCK = GP21 (mode 0).
//  * SPI mode: 0x66/0x99 reset, 0x9F ID (24 address bits, then MFID/KGD/EID
//    MSB first, shifted out on falling edges), 0x35 enter QPI. Two clocks of
//    a QPI 0xF5 are ignored in SPI mode.
//  * QPI mode: 0xF5 exit, 0x38 write, 0xEB fast read with 6 wait cycles;
//    read data is driven on falling edges after the last wait cycle.
//  * Checks: host and device never drive the data pins together, no command
//    crosses a 1 KiB page, no half byte at CS rise, 24-bit addresses inside
//    the device. Violations are recorded, not thrown, so the run can finish.
//
// `start: 'qpi'` models a warm reset that left the device in QPI mode;
// `present: false` leaves MISO low (absent device, ID 00 00 00).
'use strict';

function attachPsram(chip, { start = 'spi', present = true, size = 8 << 20, id = [0x0d, 0x5d, 0x52] } = {}) {
  const gpio = chip.gpio;
  const data = gpio.slice(2, 6);
  const cs = gpio[20];
  const sck = gpio[21];
  const mem = Buffer.alloc(size, 0x5a); // power-on contents are arbitrary
  const now = () => chip.clock.nanos;
  const s = {
    mode: start, resets: 0, ids: 0, qpiEnters: 0, qpiExits: 0, ignored: 0,
    writes: 0, reads: 0, bytesWritten: 0, bytesRead: 0, transactions: 0,
    maxCsLowNs: 0, csLowNs: 0, csByKind: {}, lowAddr: Infinity, highAddr: -1, violations: [],
  };
  let t = null;
  let resetArmed = false;
  const violation = message => { if (s.violations.length < 20) s.violations.push(`${message} @${(now() / 1e6).toFixed(3)}ms`); };
  const hostDriving = () => {
    const enabled = data.map(pin => pin.outputEnable);
    if (enabled.every(Boolean)) return true;
    if (enabled.some(Boolean)) violation(`partial data drive ${enabled.map(Number).join('')}`);
    return false;
  };
  const drive = nibble => data.forEach((pin, index) => pin.setInputValue(Boolean(nibble & (1 << index))));
  const release = () => { if (present) data.forEach(pin => pin.setInputValue(false)); };

  cs.addListener(state => {
    if (state === 0) {
      t = { fell: now(), bits: 0, bytes: [], partial: 0, nibbles: 0, cmd: -1, addr: 0, payload: 0, sampled: 0, readPos: -1 };
      return;
    }
    if (!t) return;
    const low = now() - t.fell;
    s.transactions++;
    s.csLowNs += low;
    s.maxCsLowNs = Math.max(s.maxCsLowNs, low);
    // Model time of each CS-low window by kind (PIO runs one instruction per
    // CPU step here, so this is the CPU side of the window, not wire time).
    const kind = s.mode === 'spi' ? 'spi' : t.cmd === 0xeb ? 'read' : t.cmd === 0x38 ? 'write' : 'qpi';
    const bytes = kind === 'read' ? t.sampled >> 1 : kind === 'write' ? (t.nibbles - 8) >> 1 : t.bits >> 3;
    const entry = s.csByKind[kind] ??= { count: 0, maxUs: 0, maxBytes: 0, over8us: 0 };
    entry.count++;
    if (low > 8000) entry.over8us++;
    if (low / 1e3 > entry.maxUs) { entry.maxUs = +(low / 1e3).toFixed(2); entry.maxBytes = bytes; }
    finish();
    t = null;
    release();
  });
  sck.addListener(state => {
    if (!t || !present) return;
    try {
      if (s.mode === 'spi') {
        state ? spiRise() : spiFall();
      } else {
        state ? qpiRise() : qpiFall();
      }
    } catch (failure) {
      violation(String(failure));
    }
  });

  function spiRise() {
    const bit = data[0].outputValue ? 1 : 0;
    t.partial = (t.partial << 1) | bit;
    if (++t.bits % 8 === 0) {
      t.bytes.push(t.partial & 0xff);
      t.partial = 0;
    }
  }
  function spiFall() {
    // ID bytes follow the command and 24 address bits.
    if (t.bytes[0] === 0x9f && t.bits >= 32) {
      const k = t.bits - 32;
      const byte = id[(k >> 3) % id.length];
      data[1].setInputValue(Boolean(byte & (0x80 >> (k & 7))));
    }
  }
  function qpiRise() {
    if (t.readPos >= 0) {
      if (hostDriving()) violation('host drives during read data');
      t.sampled++;
      return;
    }
    if (!hostDriving()) {
      violation(`host released the bus early (cmd ${t.cmd})`);
      return;
    }
    const nibble = data.reduce((n, pin, i) => n | (Number(pin.outputValue) << i), 0);
    t.nibbles++;
    if (t.nibbles <= 2) {
      t.partial = (t.partial << 4) | nibble;
      if (t.nibbles === 2) t.cmd = t.partial & 0xff;
      return;
    }
    if (t.nibbles <= 8) {
      t.addr = (t.addr << 4) | nibble;
      if (t.nibbles === 8 && t.addr >= size) violation(`address ${t.addr.toString(16)} beyond device`);
      return;
    }
    if (t.cmd === 0x38) {
      const k = t.nibbles - 9;
      const at = t.addr + (k >> 1);
      if ((t.addr & 1023) + (k >> 1) >= 1024) violation('write crosses a 1 KiB page');
      mem[at % size] = k & 1 ? (mem[at % size] & 0xf0) | nibble : (nibble << 4) | (mem[at % size] & 0x0f);
      if (k & 1) t.payload++;
    } else if (t.cmd === 0xeb && t.nibbles === 14) {
      t.readPos = 0; // the next falling edge carries the first data nibble
    }
  }
  function qpiFall() {
    if (t.readPos < 0) return;
    if (data.some(pin => pin.outputEnable)) violation('contention: host still drives at read turnaround');
    const at = (t.addr + (t.readPos >> 1)) % size;
    drive(t.readPos & 1 ? mem[at] & 15 : mem[at] >> 4);
    t.readPos++;
  }
  function finish() {
    if (s.mode === 'spi') {
      if (t.bits % 8 !== 0) { s.ignored++; return; }
      const [cmd] = t.bytes;
      if (cmd === 0x66) resetArmed = true;
      else if (cmd === 0x99 && resetArmed) { s.resets++; resetArmed = false; }
      else if (cmd === 0x9f) s.ids++;
      else if (cmd === 0x35) { s.mode = 'qpi'; s.qpiEnters++; }
      else if (cmd !== undefined) s.ignored++;
      if (cmd !== 0x66) resetArmed = cmd === 0x66;
      return;
    }
    if (t.nibbles % 2 !== 0 && t.readPos < 0) violation(`half byte at CS rise (cmd ${t.cmd})`);
    if (t.cmd === 0xf5 && t.nibbles === 2) { s.mode = 'spi'; s.qpiExits++; return; }
    if (t.cmd === 0x66 && t.nibbles === 2) { resetArmed = true; return; }
    if (t.cmd === 0x99 && t.nibbles === 2 && resetArmed) { s.mode = 'spi'; s.resets++; resetArmed = false; return; }
    resetArmed = false;
    if (t.cmd === 0x38) {
      s.writes++;
      s.bytesWritten += t.payload;
      track(t.addr, t.payload);
    } else if (t.cmd === 0xeb) {
      const bytes = t.sampled >> 1;
      if (t.sampled & 1) violation('odd read nibble count');
      if ((t.addr & 1023) + bytes > 1024) violation('read crosses a 1 KiB page');
      s.reads++;
      s.bytesRead += bytes;
      track(t.addr, bytes);
    } else if (t.cmd >= 0) {
      violation(`unexpected QPI command ${t.cmd.toString(16)}`);
    }
  }
  function track(addr, bytes) {
    if (!bytes) return;
    s.lowAddr = Math.min(s.lowAddr, addr);
    s.highAddr = Math.max(s.highAddr, addr + bytes - 1);
  }
  return {
    stats: () => ({ ...s, lowAddr: Number.isFinite(s.lowAddr) ? s.lowAddr : null, maxCsLowUs: +(s.maxCsLowNs / 1e3).toFixed(1), csLowNs: undefined, maxCsLowNs: undefined }),
    mem,
  };
}

module.exports = { attachPsram };
