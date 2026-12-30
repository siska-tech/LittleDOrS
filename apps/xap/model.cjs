// Standard-app XAPs in the RP2350 ARM instruction model (RP2350JS) with SDK
// peers written here, after the model of a game.
//
//   node apps/xap/model.cjs LAUNCHER.XAP FACE.LDF [launcher|calc|files]
//
// Executes the packed, relocated module: INIT, STEP (one Display operation
// per turn), key events, exit, STOP/DEINIT. Reports instructions and the
// lowest stack pointer seen. NOT modeled: Core timing, bus/flash wait
// states, the LCD, DMA, a writable volume (the model root is read-only, so
// no state file is written). Instruction counts are not cycles or time.
const assert = require('node:assert/strict');
const { readFileSync, writeFileSync } = require('node:fs');
const zlib = require('node:zlib');
const path = require('node:path');
const { RP2350 } = require(path.resolve(__dirname, '../../scripts/m6-model-sram.cjs'));

const [modulePath, facePath, app = 'launcher'] = process.argv.slice(2);
if (!facePath) throw Error('usage: node model.cjs MODULE.XAP FACE.LDF [launcher|calc|files]');
const capsule = readFileSync(modulePath);
assert.equal(capsule.toString('ascii', 0, 4), 'LDM1');
assert.equal(capsule.readUInt32LE(12), 1, 'relocatable');
const header = o => capsule.readUInt32LE(o);
const chip = new RP2350({ coreArch: 'arm' });
const cpu = chip.core0;
const r = cpu.regs.r;
const ram = 0x20000000;
const base = 0x20030000;
const api = ram + 0x100, callback = ram + 0x200, returned = ram + 0x300;
const top = base + header(44);
const bottom = top - header(40);
const entry = base + header(20);
const table = header(48) || capsule.length;
const flash = 0x10000000;
const face = readFileSync(facePath);
const faceAddress = 0x10240000;
chip.flash.set(face, faceAddress - flash);

const files = new Map([
  ['/bin', null], ['/etc', null],
  ...['calc.xap', 'files.xap', 'editor.xap', 'launcher.xap', 'littwren.xap', 'border.xap', 'hello.xap', 'mem.xap', 'shell.xap',
    'settings.xap', 'edit.xap', 'notes.xap', 'sheet.xap', 'gfxdemo.xap'].map(n => ['/bin/' + n, Buffer.alloc(4096)]),
  ['/docs', null], ['/docs/readme.txt', Buffer.from('LittleDOrS model\n')],
]);
// SD=DIR: a card with /sd/bin from DIR (XAP stand-ins for each .xai);
// CFG=TEXT: /etc/sysmgr.cfg. For the System Manager 2.0 scenario (SM2=1).
if (process.env.CFG) files.set('/etc/sysmgr.cfg', Buffer.from(process.env.CFG.replace(/;/g, '\n')));
if (process.env.SD) {
  files.set('/sd', null); files.set('/sd/bin', null);
  for (const n of require('node:fs').readdirSync(process.env.SD)) {
    files.set('/sd/bin/' + n, readFileSync(path.join(process.env.SD, n)));
    if (n.endsWith('.xai')) files.set('/sd/bin/' + n.replace('.xai', '.xap'), Buffer.concat([capsule.subarray(0, 12), Buffer.alloc(4096)]));
  }
}
const children = dir => [...files.keys()].filter(p => p !== dir && path.posix.dirname(p) === dir).map(p => path.posix.basename(p));

const read = (a, n) => Buffer.from(chip.sram.subarray(a - ram, a - ram + n));
const write = (a, bytes) => { assert.ok(a >= ram && a + bytes.length <= ram + chip.sram.length); chip.sram.set(bytes, a - ram); };
const words = (...v) => { const b = Buffer.alloc(v.length * 4); v.forEach((x, i) => b.writeUInt32LE(x >>> 0, i * 4)); return b; };

const panel = new Uint16Array(320 * 320);
function png(file) {
  const raw = Buffer.alloc(320 * (1 + 960));
  for (let y = 0; y < 320; y++) { raw[y * 961] = 0; for (let x = 0; x < 320; x++) { const v = panel[y * 320 + x], o = y * 961 + 1 + 3 * x; raw[o] = (v >> 11) * 255 / 31; raw[o + 1] = ((v >> 5) & 63) * 255 / 63; raw[o + 2] = (v & 31) * 255 / 31; } }
  const crcT = [...Array(256)].map((_, n) => { let c = n; for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1; return c >>> 0; });
  const crc = b => { let c = ~0; for (const x of b) c = crcT[(c ^ x) & 255] ^ (c >>> 8); return ~c >>> 0; };
  const chunk = (t, d) => { const l = Buffer.alloc(4); l.writeUInt32BE(d.length); const td = Buffer.concat([Buffer.from(t), d]); const c = Buffer.alloc(4); c.writeUInt32BE(crc(td)); return Buffer.concat([l, td, c]); };
  const ih = Buffer.alloc(13); ih.writeUInt32BE(320, 0); ih.writeUInt32BE(320, 4); ih[8] = 8; ih[9] = 2;
  writeFileSync(file, Buffer.concat([Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]), chunk('IHDR', ih), chunk('IDAT', zlib.deflateSync(raw)), chunk('IEND', Buffer.alloc(0))]));
}
const shots = process.env.SHOTS;
let nonzero = 0, connected = false, now = 1_000_000, low = top, printed = '', events = [], focus = false, display = false, maps = 0;
let fences = 0, pending = 0, transfers = 0, presents = 0, pixels = 0, opened = new Map(), nextFile = 1;
let tilesAt = 0; // last transfer to the game icons
let ops = new Map();
// IME=1: a foreground IME peer (ime-peer.cjs; a protocol peer, not LittleIME).
const imePeer = process.env.IME === '1' ? require('./ime-peer.cjs').createPeer() : null;
// LIFECYCLE=1: the app runs under the home lifecycle (launch ABI 0x0016_xxxx)
// as frame 1 of 4; RETURNED=<status> makes it a return from a child.
const lifecycle = process.env.LIFECYCLE === "1";
let session = Buffer.from(process.env.SESSION || "", "utf8"), launchRequest = null;
function frameBytes() {
  const f = Buffer.alloc(380);
  if (process.env.RETURNED !== undefined) { f.writeInt32LE(Number(process.env.RETURNED), 0); f[4] = 1; }
  f[5] = 1; f[9] = 4;
  const home = Buffer.from("/bin/" + app + ".xap"); f[6] = home.length; home.copy(f, 12);
  f[8] = session.length; session.copy(f, 12 + 48 + 128);
  return f;
}

function stat(p) {
  if (!files.has(p)) return null;
  const f = files.get(p);
  const b = Buffer.alloc(6);
  b[0] = f === null ? 2 : 1; b[1] = 1; // read-only volume
  b.writeUInt32LE(f ? f.length : 0, 2);
  return b;
}

function dispatch() {
  assert.equal(r[0], 12);
  const op = r[1];
  ops.set(op, (ops.get(op) || 0) + 1);
  const request = r[3] ? read(r[2], r[3]) : Buffer.alloc(0);
  const output = chip.readUint32(r[13]), capacity = chip.readUint32(r[13] + 4);
  const reply = (bytes, status = bytes.length) => {
    assert.ok(bytes.length <= capacity, `reply ${bytes.length} > ${capacity} for ${op.toString(16)}`);
    if (bytes.length) { assert.ok(output >= base && output + bytes.length <= top, 'output outside module'); write(output, bytes); }
    return status;
  };
  if (imePeer) { const res = imePeer.dispatch(op, request, reply); if (res !== undefined) return res; }
  switch (op) {
  case 1: printed += request.toString(); return 0; // LOG
  case 0x160000: return lifecycle ? reply(frameBytes()) : -1; // FRAME (old Cores: INVALID)
  case 0x160001: if (!lifecycle) return -2; assert.ok(request.length <= 192); session = Buffer.from(request); return 0; // STATE_SAVE
  case 0x160002: { // REQUEST
    if (!lifecycle) return -2;
    assert.equal(launchRequest, null, "one request per run");
    const [kind, pl, al, z] = request; assert.equal(z, 0); assert.equal(request.length, 4 + pl + al);
    launchRequest = { kind, path: request.subarray(4, 4 + pl).toString(), argument: request.subarray(4 + pl).toString() };
    return 0;
  }
  case 0x160003: { if (!lifecycle) return -2; const t = Buffer.from("LittleDOʳS 0.1.0"); return reply(Buffer.concat([Buffer.from([1, 0, 1, 0, 2, 0, 0, 0]), t])); } // SYSTEM
  case 0x0a001a: now += 7_000; return reply(words(now, 0), 0); // MONOTONIC (us); the Core returns 0
  case 0x070005: { const s = stat(request.toString()); return s ? reply(s) : -7; } // STAT
  case 0x070006: { // READDIR
    const index = request.readUInt32LE(0), dir = request.subarray(4).toString();
    if (!files.has(dir) || files.get(dir) !== null) return -7;
    const list = children(dir);
    if (index >= list.length) return 0;
    return reply(Buffer.concat([stat(dir + '/' + list[index]), Buffer.from(list[index])]));
  }
  case 0x070001: { // OPEN
    const p = request.toString();
    if (!files.has(p) || files.get(p) === null) return -7;
    const id = nextFile++; opened.set(id, { data: files.get(p), at: 0 });
    return reply(words(id, 0));
  }
  case 0x070003: { const f = opened.get(request.readUInt32LE(0)); const b = f.data.subarray(f.at, f.at + capacity); f.at += b.length; return reply(b); }
  case 0x070004: { const f = opened.get(request.readUInt32LE(0)); const at = request.readUInt32LE(8); if (at > f.data.length) return -1; f.at = at; return 0; } // SEEK
  case 0x070002: assert.ok(opened.delete(request.readUInt32LE(0))); return 0;
  case 0x070009: return reply(Buffer.from([1, 1, 0, 0, 0, 0, 0, 2, 255, 0, 0, 2])); // FEATURES: read-only
  case 0x070013: // MAP immutable
    assert.equal(request.toString(), '/assets/face.ldf'); maps++;
    return reply(words(0x00010001, faceAddress, 0, face.length, 8, 1, 1, 7), 32);
  case 0x070014: maps--; return 0;
  case 0x0f0000: { // memory inventory SUMMARY (FAST): an RP2350 GENERAL view
    const b = Buffer.alloc(40); b.set([1, 0, 40, 0, request[3], 2, 2, 7]);
    [520 * 1024, 520 * 1024 - 8192, header(44), 323_584 - header(44), 323_584 - header(44), 0, 0, 0xffffffff].forEach((v, i) => b.writeUInt32LE(v >>> 0, 8 + 4 * i));
    return reply(b);
  }
  case 0x0f0001: { const b = Buffer.alloc(16); b.set([1, 0, 16, 0, request[3], 0, 0, 0]); b.writeUInt32LE(335_872, 8); return reply(b); }
  case 0x130002: focus = true; return reply(words(1), 4);
  case 0x130003: // POLL: CONNECT from the PicoCalc source first, then NATIVE key events
    if (!connected) { connected = true; return reply(words(0x02010001, 1, 1, 0), 16); }
    if (!events.length) return 0; { const [code, down, mods = 0] = events.shift(); return reply(words(0x02030001, 1, 1, code + (mods << 16) + ((down ? 9 : 8) << 24)), 16); }
  case 0x130004: focus = false; return 0;
  case 0x120000: {
    const res = Buffer.alloc(20); request.copy(res, 0, 0, 3);
    switch (request[2]) {
    case 0: res[3] = 5; res.writeUInt16LE(320, 8); res.writeUInt16LE(320, 10); res.writeUInt16LE(640, 16); res[18] = 1; break;
    case 1: assert.ok(!display); display = true; res.writeUInt32LE(1, 4); res.writeUInt32LE(3, 8); break;
    case 2: {
      assert.ok(display); assert.equal(pending, 0, 'one Display operation in flight');
      const w = request.readUInt16LE(16), h = request.readUInt16LE(18);
      assert.equal(request.length, 24 + 2 * w * h);
      const x = request.readUInt16LE(12), y = request.readUInt16LE(14);
      for (let j = 0; j < h; j++) for (let i = 0; i < w; i++) panel[(y + j) * 320 + x + i] = request.readUInt16LE(24 + 2 * (j * w + i));
      if (request.subarray(24).some(v => v !== 0)) nonzero++;
      if (y >= 161 && y < 214) tilesAt = instructions;
      pixels += w * h; transfers++; res[3] = 1; res.writeUInt32LE(pending = ++fences, 4); break; // reply[3] = Kind::Transfer
    }
    case 3: presents++; res[3] = 2; res.writeUInt32LE(pending = ++fences, 4); break; // Kind::Present
    case 4: assert.equal(request.readUInt32LE(8), pending); pending = 0; res[3] = 1; break;
    case 6: display = false; pending = 0; break;
    default: throw Error('display op ' + request[2]);
    }
    return reply(res, 0); // Display returns 0 (display_abi.rs), as in border-guard/model.cjs
  }
  default: return -2; // UNSUPPORTED: the app must cope (e.g. VFS 1.1 writes)
  }
}

let instructions = 0;
// PROFILE=FILE: per-section PC histogram (halfword index), for symbol attribution.
const profileOut = process.env.PROFILE;
let hist = profileOut ? new Uint32Array(header(24) >> 1) : null;
const profiles = {};
function invoke(operation) {
  cpu.PC = entry; cpu.regs.msp = top; r[13] = top; r[14] = returned | 1;
  r[0] = api; r[1] = 12; r[2] = operation; r[3] = 0;
  for (let n = 0; n < 50_000_000; n++) {
    const pc = cpu.PC;
    if (r[13] < low) low = r[13];
    assert.ok(r[13] >= bottom && r[13] <= top, 'XAP stack escaped its reservation');
    if (pc === returned) { instructions += n; return r[0] | 0; }
    if (pc === callback) { r[0] = dispatch(); cpu.PC = r[14] & ~1; continue; }
    assert.ok(pc >= base && pc < base + header(24), 'left code at ' + pc.toString(16));
    if (hist) hist[(pc - base) >> 1]++;
    const opcode = chip.readUint16(pc);
    const dest = ((opcode & 0x80) >> 4) | (opcode & 7);
    cpu.executeInstruction();
    // Existing Phase 9 RP2350JS correction for Thumb high-register ADD Rd, PC.
    if ((opcode & 0xff78) === 0x4478 && dest < 13 && cpu.PC === pc + 2) r[dest] = (r[dest] + 2) >>> 0;
    // RP2350JS computes ADD PC, Rm as Align(PC, 4) + Rm; the architecture
    // uses the unaligned PC (instruction + 4). Compilers emit it for inline
    // offset tables (match dispatch); at an address = 2 (mod 4) the model
    // lands 2 bytes short. Correct the branch target here.
    if ((opcode & 0xff87) === 0x4487 && ((opcode >> 3) & 15) !== 15 && (pc & 2)) cpu.PC = (cpu.PC + 2) >>> 0;
  }
  throw Error('entry did not return');
}

function reload() {
  chip.sram.fill(0, base - ram, top - ram);
  write(base, capsule.subarray(64, table));
  for (let o = table; o < capsule.length; o += 4) {
    const t = base + header(o);
    chip.writeUint32(t, chip.readUint32(t) - header(16) + base);
  }
  write(api, words(0x00010008, callback | 1));
}

/** STEP until `n` more PRESENT fences completed and nothing is in flight. */
function settle(maxSteps = 20_000, idle = 2) {
  let steps = 0, status = 0x100, before = presents, quiet = 0;
  for (; steps < maxSteps; steps++) {
    status = invoke(2);
    if (status !== 0x100) break;
    // Idle: two consecutive turns without a display operation.
    if (pending === 0 && presents > before && !events.length) { if (++quiet > idle) break; } else quiet = 0;
  }
  return { steps, status };
}
const KEY = { enter: 13, esc: 0xb1, right: 0xb7, left: 0xb4, down: 0xb6, up: 0xb5, tab: 9 };
function press(code, mods = 0) { events.push([code, true, mods], [code, false, mods]); }
const measure = label => {
  const i0 = instructions, p0 = pixels, t0 = transfers;
  if (hist) hist.fill(0);
  return () => {
    if (hist) { const m = {}; hist.forEach((c, i) => { if (c) m[(base + 2 * i).toString(16)] = c; }); profiles[label] = m; }
    return { label, instructions: instructions - i0, pixels: pixels - p0, transfers: transfers - t0 };
  };
};

reload();
const results = [];
let done = measure('INIT');
{ const st = invoke(0); assert.equal(st, 0, 'INIT ' + JSON.stringify([...ops].map(([k, v]) => k.toString(16) + 'x' + v))); }
results.push(done());
done = measure('first frame (STEP to idle)');
let s = settle();
results.push({ ...done(), steps: s.steps });
if (shots) png(`${shots}/model-${app}${lifecycle ? "-lifecycle" : ""}-first.png`);
assert.ok(pixels >= 320 * 320, 'first frame covers the panel');
if (process.env.SM2) {
  const run = (label, act, idle = 12) => { done = measure(label); act(); const s = settle(20_000, idle); results.push({ ...done(), steps: s.steps }); if (shots) png(`${shots}/${process.env.SM2}-${label.replace(/\W+/g, '-')}.png`); };
  settle(20_000, 12);
  const F = n => 0x80 + n;
  run('Home Right', () => press(KEY.right));
  for (const [n, name] of [[2, 'Apps'], [6, 'Games'], [3, 'Recent'], [4, 'System'], [5, 'List']]) {
    run(name, () => press(F(n)));
    const from = instructions;
    run(name + ' move', () => press(n === 3 || n === 5 ? KEY.down : KEY.right));
    if (n === 6) results.push({ label: 'Games move, focus shown', instructions: tilesAt - from });
  }
  if (!process.env.MOVES) { // MOVES=1: pages and focus moves only
  run('Settings', () => { press(F(4)); press(0xd5); press(KEY.enter); }, 30);
  // Just after a full minute: the header clock may change once a minute.
  press(KEY.esc); now = Math.ceil(now / 60e6) * 60e6; settle(20_000, 300);
  done = measure('idle 500 STEP');
  for (let i = 0; i < 500; i++) assert.equal(invoke(2), 0x100);
  { const idle = done(); results.push(idle); assert.equal(idle.transfers, 0); }
  now += 5 * 60_000_000;
  for (let i = 0; i < 2000; i++) assert.equal(invoke(2), 0x100);
  { const t0 = now; done = measure('saver'); for (let i = 0; i < 3000; i++) assert.equal(invoke(2), 0x100); const m = done(); results.push({ ...m, label: `saver (${((now - t0) / 1e6).toFixed(1)} s)`, steps: 3000 }); }
  if (shots) png(`${shots}/${process.env.SM2}-saver.png`);
  now += 5 * 60_000_000; settle(20_000, 30);
  done = measure('black 500 STEP');
  for (let i = 0; i < 500; i++) assert.equal(invoke(2), 0x100);
  { const b = done(); results.push(b); assert.equal(b.transfers, 0); assert.ok(panel.every(v => v === 0)); }
  // Wake: until the first transfer, then the whole frame.
  { const i0 = instructions, t0 = transfers; press(KEY.enter); while (transfers === t0) assert.equal(invoke(2), 0x100); results.push({ label: 'wake to first pixels', instructions: instructions - i0 }); }
  run('wake whole frame', () => {});
  }
  assert.equal(printed, '');
} else if (app === 'launcher') {
  done = measure('focus Right');
  press(KEY.right);
  s = settle();
  results.push({ ...done(), steps: s.steps });
  done = measure('view Tab (Apps)');
  press(KEY.tab); s = settle();
  results.push({ ...done(), steps: s.steps });
  // APP-7: idle = 500 STEP turns with no input; nothing may be transferred.
  done = measure('idle (500 STEP, no input)');
  for (let i = 0; i < 500; i++) assert.equal(invoke(2), 0x100, 'idle STEP');
  { const idle = done(); results.push(idle); assert.equal(idle.transfers, 0, 'idle transfers'); }
  done = measure('Enter (launch)');
  press(KEY.enter);
  let status = 0x100;
  for (let i = 0; i < 2000 && status === 0x100; i++) status = invoke(2);
  results.push(done());
  assert.equal(status, 0, 'exits after the launch; printed=' + JSON.stringify(printed) + ' events=' + events.length + ' ' + JSON.stringify(results));
  if (lifecycle) {
    assert.equal(printed, "", "no Shell text under the lifecycle");
    assert.equal(launchRequest.kind, 1); assert.match(launchRequest.path, /^\/bin\/[a-z]+\.xap$/);
    assert.match(session.toString(), /^view=apps\n/);
  } else {
    assert.match(printed, /^RUN \/bin\/[a-z]+\.xap$/);
  }
} else if (app === 'edit' || app === 'notes') {
  // APP-10: an untitled document (Notes: the empty note list first).
  if (app === 'notes') {
    done = measure('F7 new note prompt, Esc');
    press(0x87); press(KEY.esc); s = settle();
    results.push({ ...done(), steps: s.steps });
  }
  const typeKeys = (text) => { for (const ch of text) press(ch.charCodeAt(0)); };
  if (app === 'edit' && imePeer) {
    // APP-14: Ctrl+Space, romaji, Space (convert), Enter (commit).
    done = measure('IME: Ctrl+Space (select JP)');
    press(0x20, 1); s = settle();
    results.push({ ...done(), steps: s.steps });
    assert.equal(imePeer.engine(), require('./ime-peer.cjs').JP, 'JP selected');
    done = measure('IME: type nihongo');
    typeKeys('nihongo'); s = settle();
    results.push({ ...done(), steps: s.steps });
    if (shots) png(`${shots}/model-edit-ime-reading.png`);
    done = measure('IME: Space (convert)');
    press(32); s = settle();
    results.push({ ...done(), steps: s.steps });
    if (shots) png(`${shots}/model-edit-ime-candidate.png`);
    done = measure('IME: Enter (commit)');
    press(KEY.enter); s = settle();
    results.push({ ...done(), steps: s.steps });
    assert.deepEqual(imePeer.log.commits, ['日本語']);
    done = measure('IME: kanji, Space x2, Up, Down, Enter');
    typeKeys('kanji'); press(32); press(32); press(KEY.up); press(KEY.down); press(KEY.enter); s = settle();
    results.push({ ...done(), steps: s.steps });
    assert.deepEqual(imePeer.log.commits, ['日本語', '感じ']);
    done = measure('IME: ka, Esc (cancel)');
    typeKeys('ka'); press(KEY.esc); s = settle();
    results.push({ ...done(), steps: s.steps });
    assert.deepEqual(imePeer.log.commits, ['日本語', '感じ'], 'cancel commits nothing');
    assert.equal(imePeer.pending(), 0, 'every record acknowledged');
    if (shots) png(`${shots}/model-edit-ime-committed.png`);
    done = measure('idle (500 STEP, no input, IME on)');
    for (let i = 0; i < 500; i++) assert.equal(invoke(2), 0x100, 'idle STEP');
    { const idle = done(); results.push(idle); assert.equal(idle.transfers, 0, 'idle transfers'); }
    done = measure('Esc -> discard? -> y');
    press(KEY.esc); s = settle();
    press('y'.charCodeAt(0));
  } else if (app === 'edit') {
    done = measure('type 1 char');
    typeKeys('a'); s = settle();
    results.push({ ...done(), steps: s.steps });
    done = measure('type 60 chars (wraps)');
    typeKeys('The quick brown fox jumps over the lazy dog. 0123456789 abcd'); s = settle();
    results.push({ ...done(), steps: s.steps });
    done = measure('Enter, Up, End, Backspace');
    for (const k of [KEY.enter, KEY.up]) press(k);
    press(0xd5); press(8); s = settle();
    results.push({ ...done(), steps: s.steps });
    done = measure('idle (500 STEP, no input)');
    for (let i = 0; i < 500; i++) assert.equal(invoke(2), 0x100, 'idle STEP');
    { const idle = done(); results.push(idle); assert.equal(idle.transfers, 0, 'idle transfers'); }
    done = measure('Esc -> discard? -> y');
    press(KEY.esc); s = settle();
    press('y'.charCodeAt(0));
  } else {
    done = measure('Esc (exit)');
    press(KEY.esc);
  }
  let status = 0x100;
  for (let i = 0; i < 2000 && status === 0x100; i++) status = invoke(2);
  results.push(done());
  assert.equal(status, 0, 'exits');
} else if (app === 'sheet') {
  // APP-10: Pocket Sheet. Fill A1..A20, then a SUM/IF formula over them.
  const typeKeys = (text) => { for (const ch of text) press(ch.charCodeAt(0)); };
  done = measure('type 1 digit (control line)');
  typeKeys('7'); s = settle();
  results.push({ ...done(), steps: s.steps });
  done = measure('Enter (commit + recalc)');
  press(KEY.enter); s = settle();
  results.push({ ...done(), steps: s.steps });
  done = measure('fill A2..A20 (19 x 3 keys)');
  for (let i = 2; i <= 20; i++) { typeKeys(String(i * 3)); press(KEY.enter); }
  s = settle();
  results.push({ ...done(), steps: s.steps });
  done = measure('Right (pointer move)');
  press(KEY.right); s = settle();
  results.push({ ...done(), steps: s.steps });
  done = measure('Down (pointer move)');
  press(KEY.down); s = settle();
  results.push({ ...done(), steps: s.steps });
  done = measure('=IF(SUM(A1:A20)>600,MAX(A1:A20),AVERAGE(A1:A20)) Enter');
  typeKeys('=IF(SUM(A1:A20)>600,MAX(A1:A20),AVERAGE(A1:A20))'); press(KEY.enter); s = settle();
  results.push({ ...done(), steps: s.steps });
  done = measure('chain: 20 formulas =B(n-1)+A(n)');
  for (let i = 3; i <= 20; i++) { typeKeys(`=B${i - 1}+A${i}`); press(KEY.enter); }
  s = settle();
  results.push({ ...done(), steps: s.steps });
  done = measure('Left, F6 graph');
  press(KEY.left); press(0x86); s = settle();
  results.push({ ...done(), steps: s.steps });
  if (shots) png(`${shots}/model-sheet-graph.png`);
  done = measure('Esc (back to grid)');
  press(KEY.esc); s = settle();
  results.push({ ...done(), steps: s.steps });
  if (shots) png(`${shots}/model-sheet-grid.png`);
  done = measure('idle (500 STEP, no input)');
  for (let i = 0; i < 500; i++) assert.equal(invoke(2), 0x100, 'idle STEP');
  { const idle = done(); results.push(idle); assert.equal(idle.transfers, 0, 'idle transfers'); }
  done = measure('Esc -> discard? -> y');
  press(KEY.esc); s = settle();
  press('y'.charCodeAt(0));
  let status = 0x100;
  for (let i = 0; i < 4000 && status === 0x100; i++) status = invoke(2);
  results.push(done());
  assert.equal(status, 0, 'exits');
} else if (app === 'organizer') {
  // APP-10: no RTC in the model: the calendar asks for a date (F5).
  const typeKeys = (text) => { for (const ch of text) press(ch.charCodeAt(0)); };
  done = measure('F5, type 2026-12-25, Enter (month view)');
  press(0x85); typeKeys('2026-12-25'); press(KEY.enter); s = settle();
  results.push({ ...done(), steps: s.steps });
  if (shots) png(`${shots}/model-organizer-calendar.png`);
  done = measure('Right (next day)');
  press(KEY.right); s = settle();
  results.push({ ...done(), steps: s.steps });
  done = measure('Enter, type entry, Enter (RO model VFS: session only)');
  press(KEY.enter); typeKeys('Meeting'); press(KEY.enter); s = settle();
  results.push({ ...done(), steps: s.steps });
  done = measure('Tab x2 (To-do), type item, Enter, Space');
  press(KEY.tab); press(KEY.tab); typeKeys('Milk'); press(KEY.enter); press(32); s = settle();
  results.push({ ...done(), steps: s.steps });
  done = measure('idle (500 STEP, no input)');
  for (let i = 0; i < 500; i++) assert.equal(invoke(2), 0x100, 'idle STEP');
  { const idle = done(); results.push(idle); assert.equal(idle.transfers, 0, 'idle transfers'); }
  done = measure('Esc (exit)');
  press(KEY.esc);
  let status = 0x100;
  for (let i = 0; i < 4000 && status === 0x100; i++) status = invoke(2);
  results.push(done());
  assert.equal(status, 0, 'exits');
} else if (app === 'calc') {
  done = measure('type 2+3 Enter');
  for (const c of [50, 43, 51]) press(c);
  press(KEY.enter); s = settle();
  results.push({ ...done(), steps: s.steps });
  // APP-9 deep input: the worst cases the parser/VM accept or reject, so
  // `stackUsed` below covers them (static bound in xap-build.log).
  const typeLine = (text) => { for (const ch of text) press(ch.charCodeAt(0)); press(KEY.enter); return settle(); };
  const deep = [
    ['nest 31 (accepted)', '('.repeat(31) + '1' + ')'.repeat(31)],
    ['nest 40 (TooDeep)', '('.repeat(40) + '1' + ')'.repeat(40)],
    ['tower ^ x30', Array(31).fill('1').join('^')],
    ['functions x15', 'sin('.repeat(15) + '1' + ')'.repeat(15)],
    ['long 127 (field capacity 128)', Array(64).fill('1').join('+')],
  ];
  for (const [what, text] of deep) {
    done = measure('deep: ' + what);
    s = typeLine(text);
    // A rejected line stays in the field for editing (Esc clears it; Esc
    // on an empty line would exit), so clear it before the next case.
    if (what.includes('TooDeep')) { press(KEY.esc); settle(); }
    results.push({ ...done(), steps: s.steps });
  }
} else if (app === 'calc-timing') {
  const crypto = require('node:crypto');
  const panelSha = () => crypto.createHash('sha256').update(Buffer.from(panel.buffer)).digest('hex');
  const stepMs = (ms) => {
    const target = now + ms * 1000;
    while (now < target) assert.equal(invoke(2), 0x100, 'stepMs STEP');
  };
  const holdKey = (code, holdMs, mods = 0) => {
    events.push([code, true, mods]);
    assert.equal(invoke(2), 0x100, 'hold DOWN');
    stepMs(holdMs);
    events.push([code, false, mods]);
    assert.equal(invoke(2), 0x100, 'hold UP');
  };
  const resetCalc = () => {
    press(KEY.esc); settle();
    press(KEY.esc); settle();
  };

  // 1. Short physical press (105 ms < 400 ms): must produce exactly 1 event per key
  // Do not press Enter so Esc clears the non-empty input line without exiting Calc.
  done = measure('short press 105ms: 2+3');
  holdKey(50, 105); holdKey(43, 105); holdKey(51, 105);
  settle();
  const shortHash = panelSha();
  results.push(done());

  // Compare against instant DOWN+UP reference
  press(KEY.esc); settle();
  for (const c of [50, 43, 51]) press(c);
  settle();
  const instantHash = panelSha();
  assert.equal(shortHash, instantHash, '105 ms short press must match single-event reference');

  // 2. Long physical press (525 ms): 1 initial + 3 repeats (400, 450, 500 ms) = "1111"
  press(KEY.esc); settle();
  done = measure('long press 525ms: "1" -> "1111" + stop on release');
  holdKey(49, 525);
  settle();
  const longHash = panelSha();
  // Verify repeat completely stops after release (300 ms idle -> 0 transfers)
  const tBeforeIdle = transfers;
  stepMs(300);
  assert.equal(transfers - tBeforeIdle, 0, 'no transfers/repeats after key release');
  results.push(done());

  press(KEY.esc); settle();
  for (const c of [49, 49, 49, 49]) press(c);
  settle();
  const fourOnesHash = panelSha();
  assert.equal(longHash, fourOnesHash, '525 ms hold must produce exactly 4 characters (400ms delay + 50ms interval)');

  // 3. Fast rollover (overlapping two different keys)
  press(KEY.esc); settle();
  done = measure('rollover: 4 DOWN, 35ms, 5 DOWN, 35ms, 4 UP, 35ms, 5 UP');
  events.push([52, true, 0]); assert.equal(invoke(2), 0x100);
  stepMs(35);
  events.push([53, true, 0]); assert.equal(invoke(2), 0x100);
  stepMs(35);
  events.push([52, false, 0]); assert.equal(invoke(2), 0x100);
  stepMs(35);
  events.push([53, false, 0]); assert.equal(invoke(2), 0x100);
  settle();
  const rollHash = panelSha();
  results.push(done());

  press(KEY.esc); settle();
  press(52); press(53); settle();
  assert.equal(rollHash, panelSha(), 'fast overlapping two-key rollover must produce "45"');
  void resetCalc;
}
if (shots) png(`${shots}/model-${app}${lifecycle ? "-lifecycle" : ""}-last.png`);
assert.equal(invoke(4), 0, 'STOP');
assert.equal(invoke(5), 0, 'DEINIT');
assert.ok(!focus && !display && maps === 0 && opened.size === 0, 'resources released');
if (profileOut) writeFileSync(profileOut, JSON.stringify(profiles));
console.log(JSON.stringify({
  module: path.basename(modulePath), bytes: capsule.length, ram: header(44), psp: header(40),
  stackUsed: top - low, printed: printed.trim(), results,
  ...(lifecycle ? { lifecycle: { request: launchRequest, session: session.toString() } } : {}),
  ...(imePeer ? { ime: { requests: imePeer.log.requests, busy: imePeer.log.busy, invalid: imePeer.log.invalid, commits: imePeer.log.commits, acked: imePeer.log.acked.length, ops: imePeer.log.ops } } : {}),
  ops: Object.fromEntries([...ops].map(([k, v]) => ['0x' + k.toString(16), v])),
}, null, 1));
