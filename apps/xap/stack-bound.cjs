// Static worst-case stack bound for an ARMv6-M (Thumb) module ELF.
//
//   node apps/xap/stack-bound.cjs ELF [entry-symbol] [--depth PATTERN=N ...]
//
// --depth: functions whose name matches PATTERN recurse at most N levels
// (a checked limit in the source, e.g. LittleMath MAX_DEPTH = 32): their
// heaviest cycle is charged N - 1 extra times. Other recursion (core::fmt
// panics paths) is reported and counted once.
//
// --core-call PATTERN: indirect calls in functions whose name matches PATTERN
// go only to the Core's ABI dispatch (the shim's `Sys` methods: `blx` on
// `api.dispatch`), so they are not charged with XAP address-taken functions.
// The Core's own frames are outside this bound in every case (APP-8).
//
// --indirect CALLER=TARGETS: indirect calls in functions matching CALLER can
// reach only address-taken functions matching TARGETS (a trait-object call:
// `draw_text<DynFont>` calls through `&dyn FontProvider` only).
//
// Frame per function: PUSH {..} (4 B per register), SUB SP,#imm and
// "LDR Rm,=-N ; ADD SP,Rm" (large frames). Calls: BL edges. Indirect
// BLX/BX-with-link calls are bounded pessimistically by every function whose
// Thumb address appears in .rodata/.data (vtables, fn pointers). Recursion
// is reported, not assumed away. The result is an upper bound for the code
// reachable from the entry, not a measurement.
const fs = require('fs');
const args = process.argv.slice(2);
const depthRules = [];
const coreCall = [];
const narrow = [];
for (let i = args.length - 1; i >= 0; i--) if (args[i] === '--indirect') { const [c, t] = args[i + 1].split('='); narrow.push([new RegExp(c), new RegExp(t)]); args.splice(i, 2); }
for (let i = args.length - 1; i >= 0; i--) if (args[i] === '--core-call') { coreCall.push(new RegExp(args[i + 1])); args.splice(i, 2); }
for (let i = args.length - 1; i >= 0; i--) if (args[i] === '--depth') { const [pat, n] = args[i + 1].split('='); depthRules.push([new RegExp(pat), +n]); args.splice(i, 2); }
const [file, entryName = 'module_entry'] = args;
const b = fs.readFileSync(file);
const u16 = o => b.readUInt16LE(o), u32 = o => b.readUInt32LE(o);
const shoff = u32(0x20), shentsize = u16(0x2e), shnum = u16(0x30), shstrndx = u16(0x32);
const sec = [...Array(shnum)].map((_, i) => {
  const o = shoff + i * shentsize;
  return { name: u32(o), type: u32(o + 4), addr: u32(o + 12), off: u32(o + 16), size: u32(o + 20), link: u32(o + 24), entsize: u32(o + 36) };
});
const str = (s, o) => { let e = s.off + o; while (b[e]) e++; return b.toString('utf8', s.off + o, e); };
for (const s of sec) s.n = str(sec[shstrndx], s.name);
const text = sec.find(s => s.n === '.text');
const symtab = sec.find(s => s.type === 2);
const strtab = sec[symtab.link];
const funcs = [];
for (let o = symtab.off; o < symtab.off + symtab.size; o += 16) {
  const info = b[o + 12], size = u32(o + 8), value = u32(o + 4);
  if ((info & 15) === 2 && size > 0) funcs.push({ name: str(strtab, u32(o)), addr: value & ~1, size });
}
const byAddr = new Map(funcs.map(f => [f.addr, f]));
const inText = a => a >= text.addr && a < text.addr + text.size;
const at = a => u16(text.off + (a - text.addr));
// Address-taken functions (possible indirect targets).
const taken = new Set();
for (const s of sec.filter(s => ['.rodata', '.data'].includes(s.n) && s.type === 1)) {
  for (let o = s.off; o + 4 <= s.off + s.size; o += 4) {
    const v = u32(o);
    if (v & 1 && byAddr.has(v & ~1)) taken.add(v & ~1);
  }
}
for (const f of funcs) {
  f.frame = 0; f.calls = new Set(); f.indirect = false;
  const end = f.addr + f.size;
  for (let a = f.addr; a + 2 <= end && inText(a);) {
    const h = at(a);
    if ((h & 0xfe00) === 0xb400) f.frame += 4 * (popcount(h & 0xff) + ((h >> 8) & 1));
    else if ((h & 0xff80) === 0xb080) f.frame += 4 * (h & 0x7f);
    else if ((h & 0xff87) === 0x4485) {
      // ADD SP, Rm: find the PC-relative literal loaded into Rm just before.
      const rm = (h >> 3) & 15;
      for (let p = a - 2; p >= Math.max(f.addr, a - 16); p -= 2) {
        const q = at(p);
        if ((q & 0xf800) === 0x4800 && ((q >> 8) & 7) === rm) {
          const lit = ((p + 4) & ~3) + 4 * (q & 0xff);
          const v = b.readInt32LE(text.off + (lit - text.addr));
          if (v < 0) f.frame += -v;
          break;
        }
      }
    } else if ((h & 0xff87) === 0x4780) f.indirect = true; // BLX Rm
    if ((h & 0xf800) === 0xf000 && a + 4 <= end) {
      const h2 = at(a + 2);
      if ((h2 & 0xd000) === 0xd000) {
        const S = (h >> 10) & 1, J1 = (h2 >> 13) & 1, J2 = (h2 >> 11) & 1;
        const I1 = 1 - (J1 ^ S), I2 = 1 - (J2 ^ S);
        let off = (S << 24) | (I1 << 23) | (I2 << 22) | ((h & 0x3ff) << 12) | ((h2 & 0x7ff) << 1);
        if (S) off -= 1 << 25;
        const t = a + 4 + off;
        if (byAddr.has(t)) f.calls.add(t);
      }
      a += 4;
      continue;
    }
    a += 2;
  }
}
function popcount(x) { let n = 0; while (x) { n += x & 1; x >>= 1; } return n; }
let memo = new Map(), onStack = new Set(), recursive = new Set();
const extra = new Map();
// Heaviest simple cycle from r back to r (frames of the functions on it).
function cycle(r) {
  let best = 0;
  const seen = new Set();
  (function walk(a, acc) {
    for (const c of byAddr.get(a).calls) {
      if (c === r) { best = Math.max(best, acc); continue; }
      if (seen.has(c)) continue;
      seen.add(c); walk(c, acc + byAddr.get(c).frame); seen.delete(c);
    }
  })(r, byAddr.get(r).frame);
  return best;
}
let indirectMax = null;
function worst(addr) {
  if (memo.has(addr)) return memo.get(addr);
  if (onStack.has(addr)) { recursive.add(byAddr.get(addr).name); return 0; }
  onStack.add(addr);
  const f = byAddr.get(addr);
  let best = 0, via = null;
  for (const c of f.calls) { const w = worst(c); if (w.total > best) { best = w.total; via = c; } }
  if (f.indirect && !coreCall.some(re => re.test(f.name))) {
    const only = narrow.filter(([re]) => re.test(f.name)).map(([, t]) => t);
    for (const c of taken) { if (c === addr) continue; if (only.length && !only.some(t => t.test(byAddr.get(c).name))) continue; const w = worst(c); if (w.total > best) { best = w.total; via = c; } }
  }
  onStack.delete(addr);
  const r = { total: f.frame + best + (extra.get(addr) || 0), via };
  memo.set(addr, r);
  return r;
}
const entry = funcs.find(f => f.name === entryName);
if (!entry) { console.error(`no ${entryName}`); process.exit(2); }
worst(entry.addr);
const charged = [];
for (const name of recursive) {
  const f = funcs.find(g => g.name === name);
  const rule = depthRules.find(([re]) => re.test(name));
  if (f && rule) { const c = cycle(f.addr); extra.set(f.addr, (rule[1] - 1) * c); charged.push(`${name.slice(-48)}: ${rule[1]} x ${c} B cycle`); }
}
memo = new Map(); onStack = new Set();
const w = worst(entry.addr);
let chain = [], a = entry.addr;
while (a != null && chain.length < 40) { const f = byAddr.get(a); chain.push(`${f.frame.toString().padStart(5)} B  ${f.name}`); a = memo.get(a)?.via ?? null; }
console.log(`entry ${entryName}: worst-case stack bound ${w.total} B (functions ${funcs.length}, address-taken ${taken.size})`);
console.log(`recursion: ${recursive.size ? [...recursive].map(n => n.slice(-48)).join(', ') : 'none detected'}`);
for (const c of charged) console.log(`  depth-limited: ${c}`);
console.log('deepest chain (own frame, function):');
for (const c of chain) console.log('  ' + c);
