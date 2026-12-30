// System Manager icon generator (original artwork, no third-party source).
//
// Each icon is a 32x32 1-bit shape composed from simple primitives below and
// written as MSB-first rows (4 bytes per row, 128 B per icon) to
// ../src/icons.rs. Shapes are bold (>= 2 px strokes) so they stay legible on
// a reflective colour LCD and on 1-bit e-paper alike; colour is never needed
// to tell two icons apart.
//
//   node apps/stdapps/icons/gen-icons.mjs        (regenerates icons.rs)
import { writeFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { dirname, join } from 'node:path';

const N = 32;
const blank = () => Array.from({ length: N }, () => new Array(N).fill(0));
const set = (g, x, y, v = 1) => { if (x >= 0 && y >= 0 && x < N && y < N) g[y][x] = v; };
const fill = (g, x, y, w, h, v = 1) => { for (let j = y; j < y + h; j++) for (let i = x; i < x + w; i++) set(g, i, j, v); };
const box = (g, x, y, w, h, t = 2) => { fill(g, x, y, w, t); fill(g, x, y + h - t, w, t); fill(g, x, y, t, h); fill(g, x + w - t, y, t, h); };
const line = (g, x0, y0, x1, y1, t = 2) => {
  const steps = Math.max(Math.abs(x1 - x0), Math.abs(y1 - y0), 1);
  for (let s = 0; s <= steps; s++) {
    const x = Math.round(x0 + (x1 - x0) * s / steps), y = Math.round(y0 + (y1 - y0) * s / steps);
    fill(g, x - (t >> 1), y - (t >> 1), t, t);
  }
};
const disc = (g, cx, cy, r, v = 1) => { for (let y = 0; y < N; y++) for (let x = 0; x < N; x++) if ((x + .5 - cx) ** 2 + (y + .5 - cy) ** 2 <= r * r) set(g, x, y, v); };
const ring = (g, cx, cy, r, t = 2) => { for (let y = 0; y < N; y++) for (let x = 0; x < N; x++) { const d = Math.hypot(x + .5 - cx, y + .5 - cy); if (d <= r && d > r - t) set(g, x, y); } };
const tri = (g, ax, ay, bx, by, cx, cy, v = 1) => {
  const s = (px, py, qx, qy, rx, ry) => (px - rx) * (qy - ry) - (qx - rx) * (py - ry);
  for (let y = 0; y < N; y++) for (let x = 0; x < N; x++) {
    const px = x + .5, py = y + .5;
    const d1 = s(px, py, ax, ay, bx, by), d2 = s(px, py, bx, by, cx, cy), d3 = s(px, py, cx, cy, ax, ay);
    if (!((d1 < 0 || d2 < 0 || d3 < 0) && (d1 > 0 || d2 > 0 || d3 > 0))) set(g, x, y, v);
  }
};

const icons = [];
const icon = (name, draw) => { const g = blank(); draw(g); icons.push([name, g]); };

icon('GENERIC', g => { // window with title bar and two content bars
  box(g, 3, 5, 26, 22); fill(g, 3, 5, 26, 6); fill(g, 7, 15, 12, 2); fill(g, 7, 20, 18, 2);
});
icon('FILES', g => { // folder: tab and body, a sheet peeking out
  fill(g, 3, 7, 11, 4); box(g, 3, 10, 26, 17); fill(g, 3, 10, 26, 2); fill(g, 8, 14, 16, 2);
});
icon('SETTINGS', g => { // three sliders with knobs at different stops
  for (const [y, k] of [[8, 9], [16, 20], [24, 13]]) { fill(g, 4, y - 1, 24, 2); fill(g, k - 3, y - 4, 6, 8); }
});
icon('MEMORY', g => { // chip with pins
  box(g, 8, 8, 16, 16); fill(g, 12, 12, 8, 8);
  for (let i = 0; i < 4; i++) { const p = 9 + i * 4; fill(g, p, 3, 2, 5); fill(g, p, 24, 2, 5); fill(g, 3, p, 5, 2); fill(g, 24, p, 5, 2); }
});
icon('CALC', g => { // calculator: display window and 3x3 keys
  box(g, 6, 2, 20, 28); fill(g, 9, 5, 14, 6);
  for (let r = 0; r < 3; r++) for (let c = 0; c < 3; c++) fill(g, 9 + c * 5, 14 + r * 5, 4, 3);
});
icon('LITTWREN', g => { // small bird, tail up: body, head, beak, eye, legs
  disc(g, 14, 18, 8); disc(g, 22, 11, 5); tri(g, 26, 9, 31, 11, 26, 13); disc(g, 23, 10, 1.2, 0);
  tri(g, 7, 17, 2, 6, 10, 13); line(g, 12, 26, 11, 30, 2); line(g, 17, 26, 18, 30, 2);
});
icon('HELLO', g => { // speech bubble with a tail and greeting dots
  box(g, 3, 4, 26, 18); tri(g, 8, 21, 15, 21, 7, 29); fill(g, 8, 21, 6, 2, 1);
  disc(g, 10, 13, 2); disc(g, 16, 13, 2); disc(g, 22, 13, 2);
});
icon('EDITOR', g => { // page with folded corner, text lines, pencil
  box(g, 4, 3, 18, 26); tri(g, 16, 3, 22, 3, 22, 9, 0); line(g, 16, 3, 22, 9, 2);
  for (const y of [11, 16, 21]) fill(g, 8, y, 10, 2);
  line(g, 28, 12, 18, 28, 4); tri(g, 16, 31, 18, 27, 20, 29);
});
icon('NOTES', g => { // notepad with spiral rings and ruled lines
  box(g, 5, 6, 22, 24); for (let i = 0; i < 5; i++) fill(g, 8 + i * 4, 2, 2, 7);
  for (const y of [14, 19, 24]) fill(g, 9, y, 14, 2);
});
icon('SHEET', g => { // spreadsheet grid with a header row
  box(g, 3, 5, 26, 22); fill(g, 3, 5, 26, 6); fill(g, 12, 5, 2, 22); fill(g, 20, 5, 2, 22);
  fill(g, 3, 15, 26, 2); fill(g, 3, 21, 26, 2);
});
icon('MEDIA', g => { // screen with a play triangle and stand
  box(g, 2, 4, 28, 20); tri(g, 12, 8, 12, 20, 21, 14); fill(g, 14, 24, 4, 3); fill(g, 9, 27, 14, 2);
});
icon('GRAPHICS', g => { // overlapping circle, square and triangle outlines
  ring(g, 11, 12, 8, 2); box(g, 15, 15, 14, 14); tri(g, 3, 29, 9, 18, 15, 29);
});
icon('GAME', g => { // shield with a chevron (Border Guard)
  fill(g, 6, 3, 20, 13); tri(g, 6, 15.5, 26, 15.5, 16, 30); tri(g, 10, 7, 22, 7, 16, 13, 0); fill(g, 10, 6, 12, 1, 0);
  tri(g, 10, 14, 22, 14, 16, 22, 0);
});
icon('COMMAND', g => { // terminal window with a prompt and cursor
  box(g, 2, 5, 28, 22); line(g, 7, 11, 12, 16, 2); line(g, 12, 16, 7, 21, 2); fill(g, 15, 20, 9, 2);
});
icon('INFO', g => { // "i" in a ring (system status)
  ring(g, 16, 16, 13, 3); fill(g, 14, 13, 4, 11); fill(g, 14, 8, 4, 3);
});

const rows = g => g.map(r => { const b = []; for (let i = 0; i < 4; i++) { let v = 0; for (let k = 0; k < 8; k++) v = (v << 1) | r[i * 8 + k]; b.push(v); } return b; });
let out = '//! Generated by `icons/gen-icons.mjs`: original 32x32 1bpp shapes, MSB first, 4 B per row.\n';
out += '//! Do not edit by hand; regenerate instead.\n\n';
out += `pub const SIZE: u8 = ${N};\npub const BYTES: usize = ${N * N / 8};\n\n`;
out += '#[derive(Clone, Copy, Debug, PartialEq, Eq)]\n#[repr(u8)]\npub enum Icon {\n';
icons.forEach(([n], i) => { out += `    ${n[0] + n.slice(1).toLowerCase()} = ${i},\n`; });
out += '}\n\n';
out += `pub static BITMAPS: [[u8; BYTES]; ${icons.length}] = [\n`;
for (const [n, g] of icons) {
  out += `    // ${n}\n    [\n`;
  for (const r of rows(g)) out += `        ${r.map(v => '0x' + v.toString(16).padStart(2, '0')).join(', ')},\n`;
  out += '    ],\n';
}
out += '];\n\nimpl Icon {\n    pub fn bitmap(self) -> &\'static [u8; BYTES] {\n        &BITMAPS[self as usize]\n    }\n}\n';
const here = dirname(fileURLToPath(import.meta.url));
writeFileSync(join(here, '../src/icons.rs'), out);
// ASCII preview for review in the design document.
let preview = '';
for (const [n, g] of icons) preview += `${n}\n` + g.map(r => r.map(v => (v ? '#' : '.')).join('')).join('\n') + '\n\n';
writeFileSync(join(here, 'preview.txt'), preview);
console.log(`${icons.length} icons, ${icons.length * N * N / 8} B`);
