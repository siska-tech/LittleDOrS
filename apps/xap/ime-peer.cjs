// APP-14: a foreground IME peer for model.cjs (IME=1). It answers the SDK
// foreground IME operations (FOREGROUND 0x0015_0010 + op) as the Core
// supervisor of ime_product.rs does: exact request lengths, focus,
// generation and session checks, BUSY for a new request until the same
// bytes come again, Text ABI 1.0 records re-sent until ACK. The conversion is
// a fixed table: this peer is NOT LittleIME; it checks the XAP side of the
// protocol on the ARM instruction model. The real engines are qualified
// with the integrated Core (Stage 4D model, IME-QUALIFICATION.md).
'use strict';
const assert = require('node:assert/strict');

const FOREGROUND = 0x150010;
const BUSY = -3, INVALID = -1, UNSUPPORTED = -2, NOT_FOUND = -7;
const fnv = s => { let h = 0x811c9dc5; for (const c of Buffer.from(s)) h = Math.imul(h ^ c, 0x01000193) >>> 0; return h; };
const JP = fnv('imejp.xsv');
const KANA = { ni: 'に', ho: 'ほ', go: 'ご', ka: 'か', ji: 'じ', n: 'ん', a: 'あ', i: 'い', u: 'う', e: 'え', o: 'お' };
const DICT = { 'にほんご': ['日本語', 'にほんご'], 'かんじ': ['漢字', '感じ'] };
const kana = raw => {
  let out = '';
  for (let i = 0; i < raw.length;) {
    const two = raw.slice(i, i + 2);
    if (KANA[two]) { out += KANA[two]; i += 2; continue; }
    if (raw[i] === 'n' && i + 1 < raw.length && !'aiueo'.includes(raw[i + 1])) { out += 'ん'; i++; continue; }
    out += KANA[raw[i]] && 'aiueo'.includes(raw[i]) ? KANA[raw[i]] : raw[i]; i++;
  }
  return out;
};

function createPeer() {
  const focus = 1; // the model's ACQUIRE returns focus generation 1
  let engine = 0, preference = 0, generation = 0, selecting = false, session = 0, sessions = 0;
  let mailbox = null, outbox = [], sequence = 0, raw = '', candidates = null, selected = 0, pass = false;
  const log = { requests: 0, busy: 0, invalid: 0, commits: [], acked: [], ops: {} };

  const record = (kind, text) => {
    const body = Buffer.from(text);
    assert.ok(body.length <= 96);
    sequence++;
    const frames = [];
    for (let off = 0; ;) {
      let end = Math.min(off + 44, body.length);
      while (end < body.length && (body[end] & 0xc0) === 0x80) end--;
      const f = Buffer.alloc(20 + end - off);
      f.set([1, 0, kind, 0]);
      f.writeUInt32LE(focus, 4); f.writeUInt32LE(sequence, 8);
      f.writeUInt16LE(body.length, 12); f.writeUInt16LE(off, 14); f.writeUInt16LE(end - off, 16);
      f.writeUInt16LE(kind === 2 ? body.length : 0, 18);
      body.copy(f, 20, off, end);
      frames.push(f);
      off = end;
      if (off >= body.length) break;
    }
    outbox.push({ frames, next: 0, sequence, kind, text });
  };
  const shown = () => candidates ? candidates[selected] : kana(raw);
  const submit = (action, scalar) => {
    const c = String.fromCodePoint(scalar);
    switch (action) {
    case 1: // Insert
      if (!raw && !/[a-z]/i.test(c)) { pass = true; return; }
      if (candidates) { record(1, shown()); raw = ''; candidates = null; }
      raw += c.toLowerCase(); record(2, shown()); return;
    case 2: if (!raw) { pass = true; return; } if (candidates) candidates = null; else raw = raw.slice(0, -1); record(raw ? 2 : 3, raw ? shown() : ''); return;
    case 6: // Convert
      if (!raw) { pass = true; return; }
      if (!candidates) { candidates = DICT[kana(raw)] || [kana(raw)]; selected = 0; } else selected = (selected + 1) % candidates.length;
      record(2, shown()); return;
    case 7: if (!candidates) { pass = true; return; } selected = (selected + candidates.length - 1) % candidates.length; record(2, shown()); return;
    case 8: if (!raw) { pass = true; return; } record(1, shown()); raw = ''; candidates = null; return;
    case 9: if (!raw) { pass = true; return; } if (candidates) { candidates = null; record(2, shown()); } else { raw = ''; record(3, ''); } return;
    default: pass = true;
    }
  };

  /** Returns undefined when `op` is not an IME operation. */
  function dispatch(op, request, reply) {
    if (op < FOREGROUND || op > FOREGROUND + 0x22) return undefined;
    const sub = op - FOREGROUND;
    log.requests++;
    log.ops[sub] = (log.ops[sub] || 0) + 1;
    const fail = s => { if (s === BUSY) log.busy++; if (s === INVALID) log.invalid++; return s; };
    const len = { 0: 0, 1: 4, 3: 4, 2: 8, 4: 8, 5: 8, 0x20: 8, 6: 20, 0x21: 20, 0x22: 20, 8: 16, 7: 12, 9: 12, 10: 12, 11: 12 }[sub];
    if (len === undefined) return fail(UNSUPPORTED);
    if (request.length !== len) return fail(INVALID);
    const word = at => request.readUInt32LE(at);
    if (word(0) !== focus) return fail(INVALID);
    if (sub === 3) { // STATUS
      const b = Buffer.alloc(16);
      const active = !selecting && engine !== 0;
      if (active) { b.writeUInt32LE(engine, 0); b.writeUInt32LE(generation, 8); }
      b.writeUInt32LE(preference, 4);
      b[12] = selecting ? 1 : active ? 2 : 0;
      selecting = false;
      return reply(b);
    }
    if (selecting) { selecting = false; return fail(BUSY); }
    if (sub === 2) { // SELECT
      const id = word(4);
      if (id !== 0 && id !== JP) return fail(NOT_FOUND);
      if (id !== engine) { engine = preference = id; generation++; session = 0; outbox = []; raw = ''; candidates = null; selecting = true; }
      return reply(Buffer.alloc(0));
    }
    if (engine === 0 || word(4) !== generation) return fail(INVALID);
    if (len >= 12 && sub !== 5 && (session === 0 || word(8) !== session)) return fail(INVALID);
    const key = sub + ':' + request.toString('hex');
    if (mailbox !== key) { if (mailbox) return fail(BUSY); mailbox = key; return fail(BUSY); }
    mailbox = null;
    switch (sub) {
    case 5: { outbox = []; raw = ''; candidates = null; session = ++sessions; const b = Buffer.alloc(4); b.writeUInt32LE(session); return reply(b); }
    case 0x20: return fail(UNSUPPORTED); // no extensions in this peer
    case 6: {
      const action = request[12], shift = request[13], scalar = word(16);
      assert.ok(shift <= 1 && request[14] === 0 && request[15] === 0, 'SUBMIT layout');
      submit(action, scalar); return reply(Buffer.alloc(0));
    }
    case 7: {
      if (pass && !outbox.length) { pass = false; return 1; }
      pass = false;
      const r = outbox[0];
      if (!r) return reply(Buffer.alloc(0));
      const f = r.frames[Math.min(r.next++, r.frames.length - 1)];
      return reply(f);
    }
    case 8: {
      const s = word(12);
      if (outbox[0] && outbox[0].sequence === s) { const r = outbox.shift(); log.acked.push(r.kind); if (r.kind === 1) log.commits.push(r.text); }
      return reply(Buffer.alloc(0));
    }
    case 9: outbox = []; raw = ''; candidates = null; record(3, ''); return reply(Buffer.alloc(0));
    case 11: return reply(candidates ? Buffer.from([selected + 1, candidates.length, 0, 0]) : Buffer.alloc(4));
    default: return reply(Buffer.alloc(0));
    }
  }
  return { dispatch, log, engine: () => engine, pending: () => outbox.length };
}

module.exports = { createPeer, JP };
