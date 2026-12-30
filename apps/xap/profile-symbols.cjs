// SPDX-License-Identifier: Apache-2.0
// usage: node profile-symbols.cjs PROFILE.json ELF(0x20030000 link) [LABEL] [TOP]
// Attributes the model's PC histogram to functions (self instructions).
'use strict';
const { readFileSync } = require('fs');
const { execFileSync } = require('child_process');
const path = require('path');
const [profilePath, elf, label, topN = '25'] = process.argv.slice(2);
const nm = process.env.LLVM_NM || path.join(process.env.USERPROFILE || '', '.rustup/toolchains/stable-x86_64-pc-windows-msvc/lib/rustlib/x86_64-pc-windows-msvc/bin/llvm-nm.exe');
const syms = execFileSync(nm, ['-n', '-C', '-S', '--defined-only', elf], { encoding: 'utf8', maxBuffer: 1 << 28 })
  .split(/\r?\n/).map(l => l.match(/^([0-9a-f]+) ([0-9a-f]+) [tTwW] (.*)$/)).filter(Boolean)
  .map(m => ({ a: parseInt(m[1], 16) & ~1, n: parseInt(m[2], 16), name: m[3] }));
const prof = JSON.parse(readFileSync(profilePath, 'utf8'));
for (const [lab, hist] of Object.entries(prof)) {
  if (label && lab !== label) continue;
  const by = new Map(); let total = 0;
  for (const [pcHex, c] of Object.entries(hist)) {
    const pc = parseInt(pcHex, 16); total += c;
    const s = syms.find(s => pc >= s.a && pc < s.a + s.n);
    const k = s ? s.name.replace(/::h[0-9a-f]{16}$/, '') : '?';
    by.set(k, (by.get(k) || 0) + c);
  }
  console.log(`== ${lab}: ${total} instructions`);
  [...by].sort((x, y) => y[1] - x[1]).slice(0, +topN)
    .forEach(([k, c]) => console.log(`${(100 * c / total).toFixed(1).padStart(5)}%  ${String(c).padStart(10)}  ${k.slice(0, 150)}`));
}
