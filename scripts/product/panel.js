// The panel as the bytes on SPI1 leave it: GRAM 320 x 480, vertical scroll
// (TFA 0, VSA 320), RGB565 or RGB666. MADCTL is constant in the driver.
const panel = {
  gram: new Uint32Array(320 * 480).fill(0xff00ff), depth: 3, vsp: 0, cmd: 0, args: [],
  x0: 0, x1: 319, y0: 0, y1: 479, x: 0, y: 0, n: 0, color: 0, outside: 0,
  byte(value, data) {
    if (!data) {
      this.cmd = value & 0xff; this.args = [];
      if (this.cmd === 0x2c) { this.x = this.x0; this.y = this.y0; this.n = this.color = 0; }
      return;
    }
    if (this.cmd === 0x2c) {
      this.color = (this.color << 8 | value & 0xff) >>> 0;
      if (++this.n < this.depth) return;
      const c = this.color;
      const rgb = this.depth === 2 ? ((c >> 11 & 31) * 255 / 31 << 16 | (c >> 5 & 63) * 255 / 63 << 8 | (c & 31) * 255 / 31) : c & 0xfcfcfc;
      if (this.x < 320 && this.y < 480) this.gram[this.y * 320 + this.x] = rgb; else this.outside++;
      this.n = this.color = 0;
      if (++this.x > this.x1) { this.x = this.x0; if (++this.y > this.y1) this.y = this.y0; }
      return;
    }
    const a = this.args; a.push(value & 0xff);
    if (this.cmd === 0x3a && a.length === 1) this.depth = (a[0] & 7) === 5 ? 2 : 3;
    if (this.cmd === 0x2a && a.length === 4) { this.x0 = a[0] << 8 | a[1]; this.x1 = a[2] << 8 | a[3]; }
    if (this.cmd === 0x2b && a.length === 4) { this.y0 = a[0] << 8 | a[1]; this.y1 = a[2] << 8 | a[3]; }
    if (this.cmd === 0x37 && a.length === 2) this.vsp = a[0] << 8 | a[1];
  },
  // What the application asked for, drawn without the driver: every accepted
  // TRANSFER in RGB565. -1: not drawn by this application. Compared with the
  // GRAM when a PRESENT is complete.
  want: new Int32Array(320 * 320).fill(-1), compared: 0, transfers: 0, other: 0, wrong: [],
  request(bytes, name) {
    const op = bytes[2], u16 = o => bytes[o] | bytes[o + 1] << 8;
    if (op === 1) { this.want.fill(-1); this.presenting = false; }
    if (op === 3) this.presenting = true;
    if (op !== 2) return;
    if (bytes[3] !== 5) { this.other++; this.want.fill(-1); return; }
    this.transfers++;
    const x = u16(12), y = u16(14), w = u16(16), h = u16(18), stride = u16(20);
    for (let r = 0; r < h; r++) for (let i = 0; i < w; i++) {
      const c = u16(24 + r * stride + i * 2);
      this.want[(y + r) * 320 + x + i] = (c >> 11) * 255 / 31 << 16 | (c >> 5 & 63) * 255 / 63 << 8 | (c & 31) * 255 / 31;
    }
  },
  /** A POLL answered: nothing is under way after a finished PRESENT. */
  polled(tag, state, name) {
    if (!this.presenting || tag !== 2 || state !== 1) return;
    this.presenting = false; this.compared++;
    let bad = 0, first;
    for (let i = 0; i < 320 * 320; i++) if (this.want[i] >= 0 && this.want[i] !== this.at(i % 320, i / 320 | 0)) { bad++; first ??= [i % 320, i / 320 | 0]; }
    if (bad) { this.wrong.push({ name, bad, first, compared: this.compared }); if (this.wrong.length < 5) console.log(JSON.stringify({ panelWrong: this.wrong.at(-1) })); }
  },
  at(x, y) { return this.gram[(y + this.vsp) % 320 * 320 + x]; },
  png(file) {
    const raw = Buffer.alloc(320 * 961);
    for (let y = 0; y < 320; y++) for (let x = 0; x < 320; x++) raw.writeUIntBE(this.at(x, y), y * 961 + 1 + x * 3, 3);
    const chunk = (type, data) => {
      const b = Buffer.alloc(data.length + 12); b.writeUInt32BE(data.length); b.write(type, 4, "latin1"); data.copy(b, 8);
      b.writeUInt32BE(crc32(b.subarray(4, data.length + 8)), data.length + 8); return b;
    };
    const head = Buffer.alloc(13); head.writeUInt32BE(320, 0); head.writeUInt32BE(320, 4); head[8] = 8; head[9] = 2;
    writeFileSync(file, Buffer.concat([Buffer.from("89504e470d0a1a0a", "hex"), chunk("IHDR", head), chunk("IDAT", deflateSync(raw)), chunk("IEND", Buffer.alloc(0))]));
  },
  // The 53 x 40 terminal read back with the font of the LCD service.
  terminal() {
    const font = readFileSync(join(REPO, "sdk/template/src/bin/picocalc/font6x8.bin")), glyphs = new Map();
    for (let c = 94; c >= 0; c--) glyphs.set(font.subarray(c * 8, c * 8 + 8).map(b => b & 63).toString("hex"), String.fromCharCode(32 + c));
    const rows = [], bad = [];
    for (let r = 0; r < 40; r++) {
      let line = "";
      for (let c = 0; c < 53; c++) {
        const bits = Buffer.alloc(8); let grey = false;
        for (let y = 0; y < 8; y++) for (let x = 0; x < 6; x++) {
          const v = this.at(1 + c * 6 + x, r * 8 + y);
          if (v) { bits[y] |= 1 << x; if ((v & 0xf8f8f8) !== 0xf8f8f8) grey = true; }
        }
        const glyph = grey ? undefined : glyphs.get(bits.toString("hex"));
        if (glyph === undefined) bad.push([r, c]);
        line += glyph ?? "\u25a1";
      }
      rows.push(line.trimEnd());
    }
    return { rows, bad };
  },
};
