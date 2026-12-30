// SPDX-License-Identifier: Apache-2.0
//! A picture of 320 x 320 pixels, one byte (a colour number) for each.
pub const W: usize = 320;
pub const H: usize = 320;

/// k6x8 by Num Kadoma, see `licenses/K6X8.txt`: 96 characters from the space,
/// eight rows each, bit 0 on the left.
static FONT: &[u8; 768] = include_bytes!("../../../template/src/bin/picocalc/font6x8.bin");

/// The colours every application starts with: number, red, green, blue.
const COLORS: [[u8; 3]; 16] = [
    [0, 0, 0],
    [29, 43, 83],
    [96, 40, 104],
    [0, 120, 88],
    [152, 80, 56],
    [80, 88, 96],
    [168, 176, 184],
    [248, 248, 240],
    [232, 56, 72],
    [248, 152, 40],
    [248, 224, 80],
    [72, 200, 96],
    [64, 168, 240],
    [120, 128, 184],
    [240, 136, 176],
    [248, 208, 168],
];

pub struct Canvas {
    pixels: [u8; W * H],
    colors: [u16; 256],
}

impl Canvas {
    pub const fn new() -> Self {
        Self { pixels: [0; W * H], colors: [0; 256] }
    }

    pub(crate) fn default_colors(&mut self) {
        for (i, [r, g, b]) in COLORS.into_iter().enumerate() {
            self.color(i as u8, r, g, b);
        }
    }

    /// Set colour `index`. The display has 5, 6 and 5 bits for red, green
    /// and blue.
    pub fn color(&mut self, index: u8, r: u8, g: u8, b: u8) {
        self.colors[usize::from(index)] = u16::from(r & 0xf8) << 8 | u16::from(g & 0xfc) << 3 | u16::from(b >> 3);
    }

    pub fn clear(&mut self, color: u8) {
        self.pixels.fill(color);
    }

    pub fn pixel(&mut self, x: i32, y: i32, color: u8) {
        if (0..W as i32).contains(&x) && (0..H as i32).contains(&y) {
            self.pixels[y as usize * W + x as usize] = color;
        }
    }

    /// A filled box. Whatever lies outside the picture is cut off.
    pub fn fill(&mut self, x: i32, y: i32, w: i32, h: i32, color: u8) {
        let (x0, x1) = (x.max(0), (x + w).min(W as i32));
        let (y0, y1) = (y.max(0), (y + h).min(H as i32));
        if x0 >= x1 {
            return;
        }
        for y in y0..y1 {
            let row = y as usize * W;
            self.pixels[row + x0 as usize..row + x1 as usize].fill(color);
        }
    }

    pub fn frame(&mut self, x: i32, y: i32, w: i32, h: i32, color: u8) {
        self.fill(x, y, w, 1, color);
        self.fill(x, y + h - 1, w, 1, color);
        self.fill(x, y, 1, h, color);
        self.fill(x + w - 1, y, 1, h, color);
    }

    pub fn line(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, color: u8) {
        let (dx, dy) = ((x1 - x0).abs(), -(y1 - y0).abs());
        let (sx, sy) = ((x1 - x0).signum(), (y1 - y0).signum());
        let (mut x, mut y, mut error) = (x0, y0, dx + dy);
        loop {
            self.pixel(x, y, color);
            if x == x1 && y == y1 {
                return;
            }
            let twice = 2 * error;
            if twice >= dy {
                error += dy;
                x += sx;
            }
            if twice <= dx {
                error += dx;
                y += sy;
            }
        }
    }

    /// A filled circle.
    pub fn disc(&mut self, cx: i32, cy: i32, radius: i32, color: u8) {
        let mut half = radius;
        for dy in 0..=radius {
            while half * half + dy * dy > radius * radius + radius {
                half -= 1;
            }
            self.fill(cx - half, cy - dy, 2 * half + 1, 1, color);
            self.fill(cx - half, cy + dy, 2 * half + 1, 1, color);
        }
    }

    /// A picture written as text: one character for each pixel, `0` to `9`
    /// and `a` to `f` for the first sixteen colours, anything else is clear.
    /// `flip` mirrors it.
    pub fn sprite(&mut self, x: i32, y: i32, width: usize, art: &[u8], flip: bool) {
        for (dy, row) in art.chunks_exact(width).enumerate() {
            for (dx, &c) in row.iter().enumerate() {
                let color = match c {
                    b'0'..=b'9' => c - b'0',
                    b'a'..=b'f' => c - b'a' + 10,
                    _ => continue,
                };
                let dx = if flip { width - 1 - dx } else { dx };
                self.pixel(x + dx as i32, y + dy as i32, color);
            }
        }
    }

    /// ASCII text, `size` times 6 x 8 pixels for each character. Returns the
    /// x coordinate after the last one.
    pub fn text(&mut self, mut x: i32, y: i32, size: i32, color: u8, text: &str) -> i32 {
        for c in text.bytes() {
            let glyph = usize::from(c.clamp(b' ', 127) - b' ') * 8;
            for (dy, bits) in FONT[glyph..glyph + 8].iter().enumerate() {
                for dx in 0..6 {
                    if bits >> dx & 1 != 0 {
                        self.fill(x + dx * size, y + dy as i32 * size, size, size, color);
                    }
                }
            }
            x += 6 * size;
        }
        x
    }

    pub fn text_center(&mut self, y: i32, size: i32, color: u8, text: &str) {
        self.text((W as i32 - text.len() as i32 * 6 * size) / 2, y, size, color, text);
    }

    /// A number without the `core::fmt` machinery, at least `digits` long.
    pub fn number(&mut self, x: i32, y: i32, size: i32, color: u8, mut value: u32, digits: usize) -> i32 {
        let mut text = [b'0'; 10];
        let mut at = text.len();
        while value != 0 || text.len() - at < digits.clamp(1, 10) {
            at -= 1;
            text[at] = b'0' + (value % 10) as u8;
            value /= 10;
        }
        self.text(x, y, size, color, core::str::from_utf8(&text[at..]).unwrap_or(""))
    }

    pub(crate) fn row_sum(&self, y: usize) -> u32 {
        // The row number makes sure that no sum is the 0 of "never shown".
        let mut sum = 0x811c_9dc5 ^ y as u32;
        for word in self.pixels[y * W..(y + 1) * W].as_chunks::<4>().0 {
            sum = (sum ^ u32::from_le_bytes(*word)).wrapping_mul(0x0100_0193);
            sum ^= sum >> 15;
        }
        sum | 1
    }

    pub(crate) fn row_pixels(&self, y: usize, out: &mut [u8]) {
        for (pixel, out) in self.pixels[y * W..(y + 1) * W].iter().zip(out.as_chunks_mut::<2>().0) {
            *out = self.colors[usize::from(*pixel)].to_le_bytes();
        }
    }
}

impl Default for Canvas {
    fn default() -> Self {
        Self::new()
    }
}
