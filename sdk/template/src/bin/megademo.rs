//! LittleDOrS Universal MEGADEMO (Phase 8 M4.3, music in M4.4).
//!
//! One ARMv6-M XAP for PicoCalc (RGB565 320x320) and KAGURA-HD (INDEX4
//! 640x360). It uses only the Display 1.0/1.1 ABI, the monotonic timer and
//! the console key poll, plus Audio 1.0 when the Core offers it. Pixels are produced one scanline at a time into a
//! small buffer, so there is no frame buffer, no PSRAM and no RP2350-only
//! instruction. Effect ideas (16-colour palette ramps, copper bars, plasma,
//! flat 3D style) follow the KAGURA-HD "FOUR OPERATORS" demo (Apache-2.0);
//! no source text, font or asset was copied. The 5x7 font is original.
//!
//! Timeline: every scene is a function of the scene time derived from one
//! monotonic microsecond clock, never of a frame count. The music (`music.rs`)
//! is rendered on the same grid: one section per scene, each exactly
//! `DURATION_MS` long, so automatic scene changes need no correction. Manual
//! jumps and hold changes flush the Audio ring and restart the section, and
//! the visual scene start is delayed by the backend latency. Without Audio
//! the demo runs video only.
//!
//! Keys: ESC shell, SPACE/ENTER/N next, P/BS previous, 1-9 jump, A hold
//! (toggle auto advance), L loop (toggle). Run argument: bit0 = loop,
//! bit1 = FMSYNTH music (RP2350 Core 1, when the Audio capability offers it;
//! not scene-synchronised), bits 8..15 = first scene (1-9), e.g. `MEGADEMO 1`
//! for an exhibition loop.
#![no_std]
#![no_main]

use littledors_sdk::{
    Api, CONTINUE, INIT, INVALID, IO, STEP, UNSUPPORTED, audio as au, display as w, input, io,
};

#[path = "megademo/music.rs"]
mod music;

// Inline the labels so VFS-loaded XAPs need no relocations to byte strings.
#[derive(Clone, Copy)]
struct Label<const N: usize> {
    bytes: [u8; N],
    len: u8,
}

impl<const N: usize> Label<N> {
    fn text(&self) -> &[u8] {
        &self.bytes[..usize::from(self.len)]
    }
}

const fn labels<const N: usize, const M: usize>(texts: [&[u8]; M]) -> [Label<N>; M] {
    let mut result = [Label { bytes: [0; N], len: 0 }; M];
    let mut row = 0;
    while row < M {
        let text = texts[row];
        assert!(text.len() <= N && text.len() <= u8::MAX as usize);
        result[row].len = text.len() as u8;
        let mut col = 0;
        while col < text.len() {
            result[row].bytes[col] = text[col];
            col += 1;
        }
        row += 1;
    }
    result
}

const SCENES: usize = 9;
const NAMES: [Label<7>; SCENES] = labels([
    b"LOGO", b"BARS", b"PLASMA", b"WIRE3D", b"STARS", b"SPRITES", b"SCROLL", b"SYSINFO", b"CREDITS",
]);
const TITLES: [Label<23>; SCENES] = labels([
    b"01 LITTLEDORS",
    b"02 RASTER BARS",
    b"03 PLASMA",
    b"04 3D WIREFRAME",
    b"05 STARFIELD",
    b"06 SPRITES",
    b"07 SINE SCROLLER",
    b"08 SYSTEM / PERFORMANCE",
    b"09 CREDITS",
]);
const DURATION_MS: [u32; SCENES] = [6000, 7000, 8000, 8000, 7000, 7000, 12000, 10000, 12000];
const _: () = {
    assert!(au::HEADER + au::MAX_WRITE <= w::WORKER_BYTES);
    let mut i = 0;
    while i < SCENES {
        assert!(music::SECTION_STEPS[i] as u32 * music::STEP_MS == DURATION_MS[i]);
        i += 1;
    }
};
/// Frames per Audio WRITE: 128 stereo i16 frames = `au::MAX_WRITE` bytes.
const AUDIO_CHUNK: u32 = (au::MAX_WRITE / 4) as u32;
/// Static picture, moving palette: INDEX4 needs only palette updates.
const CYCLE: [bool; SCENES] = [true, true, true, false, false, false, false, false, false];
const BORDER: [u8; SCENES] = [0, 0, 0, 1, 1, 1, 7, 0, 0];
/// Stage aspect used when the display cannot afford a full redraw.
const ASPECT: [(u32, u32); SCENES] = [
    (8, 1),
    (8, 1),
    (4, 3),
    (1, 1),
    (16, 9),
    (16, 9),
    (8, 1),
    (1, 1),
    (2, 1),
];
/// Per-frame stage budget in device pixels: 40 KiB INDEX4, 37.5 KiB RGB565.
const BUDGET_INDEX: u32 = 81_920;
const BUDGET_RGB: u32 = 19_200;
const MIN_FRAME_US: u64 = 16_000;
const SLOT_BYTES: u32 = 32 * 1024;
const LINES: usize = 18;
const LINE_BYTES: usize = 48;
const STARS: usize = 96;
const BALLS: usize = 7;
const EDGES: usize = 24;
const NONE: u8 = 255;
const INFO_TOP: i32 = 48;

const EMPTY: w::Rect = w::Rect {
    x: 0,
    y: 0,
    width: 0,
    height: 0,
};

// RGB444 keys, written 0xRGB.
const K_PLASMA: [u16; 7] = [0x102, 0x52a, 0xb3d, 0xf6a, 0xfc5, 0x8e8, 0x2ac];
const K_RAINBOW: [u16; 7] = [0xf22, 0xf92, 0xee2, 0x3e4, 0x2bf, 0x55f, 0xc4f];
const K_COPPER: [u16; 7] = [0x003, 0x03b, 0x3af, 0xeff, 0xfb4, 0xc40, 0x401];
const K_SHADE: [u16; 7] = [0x103, 0x326, 0x63a, 0x96c, 0x4af, 0x8df, 0xeff];
const SMPTE: [u16; 7] = [0xfff, 0xff0, 0x0ff, 0x0f0, 0xf0f, 0xf00, 0x00f];

/// 5x7 glyphs for ASCII 0x20..0x5f, bit 4 is the leftmost column.
const FONT: [[u8; 7]; 64] = [
    [0, 0, 0, 0, 0, 0, 0],
    [4, 4, 4, 4, 4, 0, 4],
    [10, 10, 0, 0, 0, 0, 0],
    [10, 31, 10, 10, 31, 10, 0],
    [4, 15, 20, 14, 5, 30, 4],
    [24, 25, 2, 4, 8, 19, 3],
    [12, 18, 20, 8, 21, 18, 13],
    [4, 4, 0, 0, 0, 0, 0],
    [2, 4, 8, 8, 8, 4, 2],
    [8, 4, 2, 2, 2, 4, 8],
    [0, 4, 21, 14, 21, 4, 0],
    [0, 4, 4, 31, 4, 4, 0],
    [0, 0, 0, 0, 12, 4, 8],
    [0, 0, 0, 31, 0, 0, 0],
    [0, 0, 0, 0, 0, 12, 12],
    [1, 1, 2, 4, 8, 16, 16],
    [14, 17, 19, 21, 25, 17, 14],
    [4, 12, 4, 4, 4, 4, 14],
    [14, 17, 1, 2, 4, 8, 31],
    [31, 2, 4, 2, 1, 17, 14],
    [2, 6, 10, 18, 31, 2, 2],
    [31, 16, 30, 1, 1, 17, 14],
    [6, 8, 16, 30, 17, 17, 14],
    [31, 1, 2, 4, 8, 8, 8],
    [14, 17, 17, 14, 17, 17, 14],
    [14, 17, 17, 15, 1, 2, 12],
    [0, 12, 12, 0, 12, 12, 0],
    [0, 12, 12, 0, 12, 4, 8],
    [2, 4, 8, 16, 8, 4, 2],
    [0, 0, 31, 0, 31, 0, 0],
    [8, 4, 2, 1, 2, 4, 8],
    [14, 17, 1, 2, 4, 0, 4],
    [14, 17, 23, 21, 23, 16, 14],
    [14, 17, 17, 31, 17, 17, 17],
    [30, 17, 17, 30, 17, 17, 30],
    [14, 17, 16, 16, 16, 17, 14],
    [30, 17, 17, 17, 17, 17, 30],
    [31, 16, 16, 30, 16, 16, 31],
    [31, 16, 16, 30, 16, 16, 16],
    [14, 17, 16, 23, 17, 17, 15],
    [17, 17, 17, 31, 17, 17, 17],
    [14, 4, 4, 4, 4, 4, 14],
    [7, 2, 2, 2, 2, 18, 12],
    [17, 18, 20, 24, 20, 18, 17],
    [16, 16, 16, 16, 16, 16, 31],
    [17, 27, 21, 21, 17, 17, 17],
    [17, 25, 21, 19, 17, 17, 17],
    [14, 17, 17, 17, 17, 17, 14],
    [30, 17, 17, 30, 16, 16, 16],
    [14, 17, 17, 17, 21, 18, 13],
    [30, 17, 17, 30, 20, 18, 17],
    [15, 16, 16, 14, 1, 1, 30],
    [31, 4, 4, 4, 4, 4, 4],
    [17, 17, 17, 17, 17, 17, 14],
    [17, 17, 17, 17, 17, 10, 4],
    [17, 17, 17, 21, 21, 27, 17],
    [17, 17, 10, 4, 10, 17, 17],
    [17, 17, 10, 4, 4, 4, 4],
    [31, 1, 2, 4, 8, 16, 31],
    [14, 8, 8, 8, 8, 8, 14],
    [16, 16, 8, 4, 2, 1, 1],
    [14, 2, 2, 2, 2, 2, 14],
    [4, 10, 17, 0, 0, 0, 0],
    [0, 0, 0, 0, 0, 0, 31],
];

const SCROLL_TEXT: &[u8] = b"          LITTLEDORS MEGADEMO ...  ONE ARMV6-M XAP ON PICOCALC AND KAGURA-HD ...  NO FRAME BUFFER, ONLY SCANLINES ...  ESC RETURNS TO THE SHELL ...          ";
const SCROLL_PX_PER_S: i32 = 150;

const fn modulo<const N: usize>(m: u8) -> [u8; N] {
    let mut t = [0; N];
    let mut i = 0;
    while i < N {
        t[i] = (i as u8) % m;
        i += 1;
    }
    t
}
const MOD6: [u8; 64] = modulo(6);
const MOD7: [u8; 16] = modulo(7);

const CREDITS: [Label<32>; 17] = labels([
    b"LITTLEDORS",
    b"UNIVERSAL MEGADEMO",
    b"",
    b"NATIVE ARMV6-M XAP",
    b"ONE BINARY, FOUR TARGETS",
    b"",
    b"PICOCALC RP2040",
    b"PICOCALC RP2350 ARM",
    b"KAGURA-HD RP2040",
    b"KAGURA-HD RP2350 ARM",
    b"",
    b"DISPLAY ABI 1.0 / 1.1, AUDIO 1.0",
    b"RGB565 AND INDEX4 PALETTE",
    b"MUSIC: SCANLINE DRIVE (ORIGINAL)",
    b"EFFECT IDEAS: KAGURA-HD",
    b"FOUR OPERATORS (APACHE-2.0)",
    b"THANK YOU FOR WATCHING",
]);
const CREDIT_PITCH: i32 = 14;
const CREDIT_SPEED: i32 = 26;

#[derive(Clone, Copy)]
struct Edge {
    x0: i16,
    y0: i16,
    x1: i16,
    y1: i16,
    slope: i32,
    color: u8,
}

#[derive(Clone, Copy)]
struct SceneStat {
    frames: u32,
    sum_us: u64,
    bytes: u32,
    kind: u8,
}

#[derive(Clone, Copy)]
struct Line {
    b: [u8; LINE_BYTES],
    n: usize,
}

impl Line {
    fn clear(&mut self) {
        self.n = 0;
    }
    fn s(&mut self, text: &[u8]) -> &mut Self {
        for &c in text {
            if self.n < LINE_BYTES {
                self.b[self.n] = c;
                self.n += 1;
            }
        }
        self
    }
    fn num(&mut self, mut v: u32, width: usize) -> &mut Self {
        let mut digits = [0u8; 10];
        let mut n = 0;
        loop {
            digits[n] = b'0' + (v % 10) as u8;
            v /= 10;
            n += 1;
            if v == 0 {
                break;
            }
        }
        for _ in n..width {
            self.s(b" ");
        }
        while n > 0 {
            n -= 1;
            self.s(&[digits[n]]);
        }
        self
    }
    /// Fixed point, one decimal place (value in tenths), right aligned.
    fn tenths(&mut self, v: u32, width: usize) -> &mut Self {
        let mut tmp = Line {
            b: [0; LINE_BYTES],
            n: 0,
        };
        tmp.num(v / 10, 0).s(b".").num(v % 10, 0);
        for _ in tmp.n..width {
            self.s(b" ");
        }
        let n = tmp.n;
        self.s(&tmp.b[..n])
    }
}

/// Audio 1.0 session as this demo sees it. Zero: no audio (video only).
#[derive(Clone, Copy)]
struct Au {
    on: bool,
    fm: bool,
    resync: bool,
    backend: u8,
    voices: u8,
    generation: u32,
    latency_us: u32,
    queued: u32,
    underruns: u32,
    error: i32,
}

/// Measured per-frame counters, all from the monotonic timer.
struct Perf {
    last_present_done: u64,
    compute_us: u32,
    xfer_us: u32,
    present_wait_us: u32,
    bytes: u32,
    calls: u32,
    kind: u8,
    sp_min: u32,
    sp_entry: u32,
}

struct St {
    // Display
    w: u16,
    h: u16,
    idx: bool,
    sh: u8,
    lw: i32,
    lh: i32,
    max_bytes: usize,
    partial: bool,
    tag: u8,
    generation: u32,
    // Timeline
    timed: bool,
    fake_us: u64,
    scene: usize,
    scene_t0: u64,
    now: u64,
    next_frame: u64,
    hold: bool,
    looping: bool,
    // Frame machine
    phase: u8,
    ticket: u32,
    started: bool,
    entering: bool,
    skip: bool,
    pending: u8,
    frame_full: bool,
    pal_dirty: bool,
    region: w::Rect,
    next_y: u16,
    stage: [i32; 4],
    cached_ly: i32,
    op_t0: u64,
    perf: Perf,
    stats: [SceneStat; SCENES],
    // Scene state
    seed: u32,
    last_ms: u32,
    pal: [u16; 16],
    pal565: [u16; 16],
    qsin: [i16; 1024],
    edges: [Edge; EDGES],
    nedges: usize,
    stars: [[i16; 3]; STARS],
    balls: [[i16; 4]; BALLS],
    text: [Line; LINES],
    text_ms: u32,
    scroll_px: i32,
    pkt: [u8; w::WORKER_BYTES],
    lrow: [u8; 336],
    // Audio
    au: Au,
    synth: music::Synth,
    mline: Line,
}

/// Every field is valid when zeroed, so this stays in .bss. INIT clears it.
static mut ST: St = unsafe { core::mem::zeroed() };

fn isqrt(mut v: u32) -> u32 {
    let mut r = 0;
    let mut b = 1u32 << 30;
    while b > v {
        b >>= 2;
    }
    while b != 0 {
        if v >= r + b {
            v -= r + b;
            r = (r >> 1) + b;
        } else {
            r >>= 1;
        }
        b >>= 2;
    }
    r
}

fn lerp4(a: u16, b: u16, t: u32) -> u16 {
    let mut out = 0;
    for s in [0u32, 4, 8] {
        let ca = i32::from((a >> s) & 15);
        let cb = i32::from((b >> s) & 15);
        out |= ((ca + ((cb - ca) * t as i32 + 128) / 256) as u16) << s;
    }
    out
}

/// Cyclic gradient over the keys; `pos` spans one cycle in 0..65536.
fn ramp(keys: &[u16; 7], pos: u32) -> u16 {
    let p = (pos & 0xffff) * 7;
    let i = (p >> 16) as usize;
    lerp4(keys[i], keys[(i + 1) % 7], (p >> 8) & 255)
}

fn rgb565(c: u16) -> u16 {
    let (r, g, b) = ((c >> 8) & 15, (c >> 4) & 15, c & 15);
    ((r << 1 | r >> 3) << 11) | ((g << 2 | g >> 2) << 5) | (b << 1 | b >> 3)
}

fn backend_name(backend: u8) -> &'static [u8] {
    match backend {
        2 => b"PWM",
        3 => b"KFB1",
        _ => b"VIRTUAL",
    }
}

fn read_sp() -> u32 {
    let sp: u32;
    unsafe { core::arch::asm!("mov {}, sp", out(reg) sp, options(nomem, nostack)) };
    sp
}

struct Host<'a> {
    api: &'a Api,
    owner: u32,
}

impl Host<'_> {
    fn clock(&self) -> Option<u64> {
        let mut bytes = [0; 8];
        let status = unsafe {
            (self.api.dispatch)(
                self.owner,
                io::MONOTONIC,
                io::VERSION.as_ptr(),
                2,
                bytes.as_mut_ptr(),
                8,
            )
        };
        (status == 0).then(|| u64::from_le_bytes(bytes))
    }

    fn key(&self) -> i32 {
        unsafe {
            (self.api.dispatch)(
                self.owner,
                input::POLL_BYTE,
                core::ptr::null(),
                0,
                core::ptr::null_mut(),
                0,
            )
        }
    }

    fn call(&self, packet: &[u8]) -> Result<[u8; w::RESPONSE], i32> {
        let mut answer = [0; w::RESPONSE];
        let status = unsafe {
            (self.api.dispatch)(
                self.owner,
                w::DISPATCH,
                packet.as_ptr(),
                packet.len() as u32,
                answer.as_mut_ptr(),
                w::RESPONSE as u32,
            )
        };
        if status != 0 {
            return Err(status);
        }
        if answer[..3] != packet[..3] {
            return Err(IO);
        }
        Ok(answer)
    }
}

impl Host<'_> {
    fn audio(&self, packet: &[u8]) -> Result<[u8; au::RESPONSE], i32> {
        let mut answer = [0; au::RESPONSE];
        let status = unsafe {
            (self.api.dispatch)(
                self.owner,
                au::DISPATCH,
                packet.as_ptr(),
                packet.len() as u32,
                answer.as_mut_ptr(),
                au::RESPONSE as u32,
            )
        };
        if status != 0 {
            return Err(status);
        }
        if answer[..3] != packet[..3] {
            return Err(IO);
        }
        Ok(answer)
    }
}

fn word(answer: &[u8; w::RESPONSE], offset: usize) -> u32 {
    u32::from_le_bytes(answer[offset..offset + 4].try_into().unwrap())
}

impl St {
    /// Q14 sine, 1024 steps per turn.
    fn sn(&self, a: i32) -> i32 {
        i32::from(self.qsin[(a & 1023) as usize])
    }

    fn cs(&self, a: i32) -> i32 {
        self.sn(a + 256)
    }

    fn rnd(&mut self) -> i32 {
        self.seed = self.seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (self.seed >> 8) as i32
    }

    /// Bhaskara quarter wave: sin(x) = 16x(pi-x) / (5pi^2 - 4x(pi-x)).
    fn init_tables(&mut self) {
        for i in 0..=256u64 {
            let n = i * (512 - i);
            let den = 1_310_720 - 4 * n;
            let v = ((n << 18) / den) as i16;
            let i = i as usize;
            self.qsin[i] = v;
            self.qsin[512 - i] = v;
            self.qsin[512 + i] = -v;
            self.qsin[(1024 - i) & 1023] = -v;
        }
    }

    fn scene_ms(&self) -> u32 {
        (self.now.saturating_sub(self.scene_t0) / 1000) as u32
    }

    fn make_palette(&mut self, ms: u32) {
        let mut p = [0u16; 16];
        let t = ms;
        match self.scene {
            0 => {
                for i in 0..7u32 {
                    p[1 + i as usize] = ramp(&K_COPPER, i * 9362 + t * 20);
                    p[8 + i as usize] = ramp(&K_RAINBOW, i * 5000 + t * 14);
                }
                p[15] = 0xfff;
            }
            1 => {
                for i in 0..7u32 {
                    p[1 + i as usize] = ramp(&K_RAINBOW, i * 9362 + t * 30);
                    p[8 + i as usize] = SMPTE[i as usize];
                }
                p[15] = 0xfff;
            }
            2 => {
                for i in 0..14u32 {
                    p[1 + i as usize] = ramp(&K_PLASMA, i * 4681 + t * 14);
                }
                p[15] = 0xfff;
            }
            3 => {
                p[1] = 0x235;
                let hue = ramp(&K_SHADE, 40_000 + t * 6);
                for i in 0..6u32 {
                    p[8 + i as usize] = lerp4(0x224, hue, 60 + i * 40);
                }
                p[15] = 0xfff;
            }
            4 => {
                p[1] = 0x235;
                p[2] = 0x69c;
                p[3] = 0xbdf;
                p[4] = 0xfff;
                p[15] = 0xfff;
            }
            5 => {
                p[1] = 0x012;
                p[2] = 0x023;
                p[3] = 0x035;
                for (b, base) in [4usize, 7, 10].into_iter().enumerate() {
                    let c = [0x611u16, 0x161, 0x661][b];
                    p[base] = c;
                    p[base + 1] = lerp4(c, 0xfff, 90);
                    p[base + 2] = lerp4(c, 0xfff, 200);
                }
                p[15] = 0xfff;
            }
            6 => {
                for i in 0..6u32 {
                    p[1 + i as usize] = lerp4(ramp(&K_COPPER, i * 6000 + t * 30), 0, 150);
                }
                p[7] = 0x88c;
                for i in 0..7u32 {
                    p[8 + i as usize] = ramp(&K_RAINBOW, i * 6000 + t * 40);
                }
                p[15] = 0xfff;
            }
            7 => {
                p[10] = 0x446;
                p[11] = 0x889;
                p[12] = 0x4f8;
                p[13] = 0x4df;
                p[14] = 0xfd4;
                p[15] = 0xfff;
            }
            _ => {
                let total = DURATION_MS[8];
                let fade = if t < 800 {
                    t * 256 / 800
                } else if t + 1500 > total {
                    total.saturating_sub(t) * 256 / 1500
                } else {
                    256
                };
                p[12] = lerp4(0, 0x8af, fade);
                p[13] = lerp4(0, 0x4df, fade);
                p[14] = lerp4(0, 0xfc6, fade);
                p[15] = lerp4(0, ramp(&K_RAINBOW, t * 8), fade);
            }
        }
        if p != self.pal {
            self.pal = p;
            self.pal_dirty = true;
            for (o, c) in self.pal565.iter_mut().zip(p) {
                *o = rgb565(c);
            }
        }
    }

    /// Logical rectangle that may change every frame.
    fn compute_stage(&mut self) {
        let (lw, lh) = (self.lw, self.lh);
        let (mut sw, mut sh);
        if self.idx && CYCLE[self.scene] {
            sw = lw;
            sh = lh;
        } else if self.scene == 7 {
            sw = lw;
            sh = (LINES as i32 * 9 + 6).min(lh);
        } else {
            let budget = if self.idx { BUDGET_INDEX } else { BUDGET_RGB } >> (2 * self.sh);
            let (aw, ah) = ASPECT[self.scene];
            sw = (isqrt(budget * aw / ah) as i32).min(lw);
            sh = ((budget / sw as u32) as i32).min(lh);
        }
        sw &= !1;
        sh &= !1;
        let sx = ((lw - sw) / 2) & !1;
        let sy = if self.scene == 7 { 0 } else { (lh - sh) / 2 };
        self.stage = [sx, sy, sx + sw, sy + sh];
    }

    /// Advance dynamic scene state to scene time `ms` (once per frame).
    fn prepare(&mut self, ms: u32) {
        self.perf.sp_min = self.perf.sp_min.min(read_sp());
        self.make_palette(ms);
        match self.scene {
            3 => self.prepare_wire(ms),
            4 => self.prepare_stars(ms),
            5 => self.prepare_balls(ms),
            6 => self.scroll_px = ms as i32 * SCROLL_PX_PER_S / 1000,
            7 => self.prepare_info(ms),
            _ => {}
        }
        self.last_ms = ms;
    }

    fn prepare_wire(&mut self, ms: u32) {
        let [sx0, sy0, sx1, sy1] = self.stage;
        let (cx, cy) = ((sx0 + sx1) / 2, (sy0 + sy1) / 2);
        let a = ((sx1 - sx0).min(sy1 - sy0) / 4).max(8);
        let (ay, ax, az) = ((ms * 7 >> 5) as i32, (ms * 5 >> 5) as i32, (ms * 3 >> 5) as i32);
        let mut n = 0;
        for (k, (size, dir)) in [(a, 1i32), (a * 2 / 5, -1)].into_iter().enumerate() {
            let mut pv = [[0i32; 3]; 8];
            let verts = if k == 0 { 8 } else { 6 };
            for (i, p) in pv.iter_mut().enumerate().take(verts) {
                let (x, y, z) = if k == 0 {
                    (
                        if i & 1 != 0 { size } else { -size },
                        if i & 2 != 0 { size } else { -size },
                        if i & 4 != 0 { size } else { -size },
                    )
                } else {
                    let s = size * 3 / 2;
                    match i {
                        0 => (s, 0, 0),
                        1 => (-s, 0, 0),
                        2 => (0, s, 0),
                        3 => (0, -s, 0),
                        4 => (0, 0, s),
                        _ => (0, 0, -s),
                    }
                };
                let (ya, xa, za) = (ay * dir, ax * dir, az * dir);
                let x1 = (x * self.cs(ya) + z * self.sn(ya)) >> 14;
                let z1 = (-x * self.sn(ya) + z * self.cs(ya)) >> 14;
                let y2 = (y * self.cs(xa) - z1 * self.sn(xa)) >> 14;
                let z2 = (y * self.sn(xa) + z1 * self.cs(xa)) >> 14;
                let x3 = (x1 * self.cs(za) - y2 * self.sn(za)) >> 14;
                let y3 = (x1 * self.sn(za) + y2 * self.cs(za)) >> 14;
                let d = 5 * a + z2;
                *p = [cx + x3 * 5 * a / d, cy + y3 * 5 * a / d, z2];
            }
            let pairs: &[(usize, usize)] = if k == 0 {
                &[
                    (0, 1), (2, 3), (4, 5), (6, 7), (0, 2), (1, 3), (4, 6), (5, 7),
                    (0, 4), (1, 5), (2, 6), (3, 7),
                ]
            } else {
                &[
                    (0, 2), (0, 3), (0, 4), (0, 5), (1, 2), (1, 3),
                    (1, 4), (1, 5), (2, 4), (2, 5), (3, 4), (3, 5),
                ]
            };
            for &(i, j) in pairs {
                let (p, q) = (pv[i], pv[j]);
                // Larger z is farther: dim far edges, bright near edges.
                let depth = (p[2] + q[2]) / 2 + 2 * a;
                let shade = (depth * 6 / (4 * a + 1)).clamp(0, 5) as u8;
                let (mut x0, mut y0, mut x1, mut y1) = (p[0], p[1], q[0], q[1]);
                if y0 > y1 {
                    core::mem::swap(&mut x0, &mut x1);
                    core::mem::swap(&mut y0, &mut y1);
                }
                let slope = if y1 > y0 { ((x1 - x0) << 16) / (y1 - y0) } else { 0 };
                self.edges[n] = Edge {
                    x0: x0 as i16,
                    y0: y0 as i16,
                    x1: x1 as i16,
                    y1: y1 as i16,
                    slope,
                    color: 13 - shade,
                };
                n += 1;
            }
        }
        self.nedges = n;
    }

    fn prepare_stars(&mut self, ms: u32) {
        let dt = ms.saturating_sub(self.last_ms).min(100) as i32;
        if self.stars[0][2] == 0 {
            for i in 0..STARS {
                let x = self.rnd() % 1024 - 512;
                let y = self.rnd() % 700 - 350;
                let z = 64 + self.rnd() % 960;
                self.stars[i] = [x as i16, y as i16, z as i16];
            }
        }
        let [sx0, sy0, sx1, sy1] = self.stage;
        let (hw, hh) = ((sx1 - sx0) / 2, (sy1 - sy0) / 2);
        for i in 0..STARS {
            let [x, y, z] = self.stars[i];
            let z = i32::from(z) - dt * 9 / 10;
            let (px, py) = if z > 24 {
                (i32::from(x) * 160 / z, i32::from(y) * 160 / z)
            } else {
                (hw * 2, 0)
            };
            if z <= 24 || px.abs() >= hw - 2 || py.abs() >= hh - 2 {
                let nx = self.rnd() % 1024 - 512;
                let ny = self.rnd() % 700 - 350;
                self.stars[i] = [nx as i16, ny as i16, 1023];
            } else {
                self.stars[i][2] = z as i16;
            }
        }
    }

    fn prepare_balls(&mut self, ms: u32) {
        let [sx0, sy0, sx1, sy1] = self.stage;
        let (cx, cy) = ((sx0 + sx1) / 2, (sy0 + sy1) / 2);
        let (ax, ay) = ((sx1 - sx0) / 2 - 20, (sy1 - sy0) / 2 - 20);
        let t = ms as i32;
        for i in 0..BALLS {
            let k = i as i32;
            let bx = cx + (ax * self.sn(t * (3 + k) / 10 + k * 150) >> 14);
            let by = cy + (ay * self.sn(t * (5 + k) / 12 + k * 90 + 200) >> 14);
            self.balls[i] = [bx as i16, by as i16, (10 + (k * 3) % 8) as i16, k as i16];
        }
    }

    /// Rebuild the system and performance text at 4 Hz.
    fn prepare_info(&mut self, ms: u32) {
        if self.text_ms != 0 && ms.saturating_sub(self.text_ms) < 250 {
            self.skip = true;
            return;
        }
        self.text_ms = ms.max(1);
        let (w, h, idx, partial) = (self.w, self.h, self.idx, self.partial);
        let (lw, lh, sh, timed) = (self.lw, self.lh, self.sh, self.timed);
        let p = &self.perf;
        let (compute, xfer, wait, bytes, calls, kind) =
            (p.compute_us, p.xfer_us, p.present_wait_us, p.bytes, p.calls, p.kind);
        let stack = p.sp_entry.saturating_sub(p.sp_min);
        let image_end = core::ptr::addr_of!(ST) as u32 + core::mem::size_of::<St>() as u32;
        let image = image_end.saturating_sub(module_entry as *const () as usize as u32 & !1);
        let stats = self.stats;
        let a = self.au;
        let t = &mut self.text;
        for l in t.iter_mut() {
            l.clear();
        }
        t[0].s(b"LITTLEDORS MEGADEMO  SYSTEM / PERFORMANCE");
        t[1].s(b"DISPLAY ").num(u32::from(w), 0).s(b"X").num(u32::from(h), 0).s(if idx {
            &b" INDEX4 PAL 16X12BIT"[..]
        } else {
            &b" RGB565"[..]
        });
        t[2].s(b"LOGICAL ").num(lw as u32, 0).s(b"X").num(lh as u32, 0).s(b" SHIFT ").num(u32::from(sh), 0).s(
            if partial { &b"  PARTIAL PRESENT"[..] } else { &b"  FULL PRESENT"[..] },
        );
        t[3].s(if timed {
            &b"CLOCK   MONOTONIC US (MEASURED)"[..]
        } else {
            &b"CLOCK   NONE: FRAME CLOCK, NO FPS"[..]
        });
        t[4].s(b"AUDIO   ");
        if a.on {
            t[4].s(backend_name(a.backend)).s(if a.fm { &b" FM"[..] } else { &b" PCM"[..] }).s(b" V").num(u32::from(a.voices), 0);
            t[4].s(b" Q").num(a.queued, 0).s(b" UNDERRUN ").num(a.underruns, 0);
        } else if a.error != 0 {
            t[4].s(b"STOPPED ERR -").num(a.error.unsigned_abs(), 0);
        } else {
            t[4].s(b"NONE: VIDEO ONLY");
        }
        t[5].s(b"SCENE      UPD   FPS    MS   KB");
        for (i, s) in stats.iter().enumerate() {
            let l = &mut t[6 + i];
            l.num(i as u32 + 1, 0).s(b" ").s(NAMES[i].text());
            while l.n < 11 {
                l.s(b" ");
            }
            if s.frames == 0 {
                l.s(b"--");
            } else {
                l.s(match s.kind {
                    0 => b"PAL",
                    1 => b"PRT",
                    _ => b"FUL",
                });
                if timed && s.frames > 1 {
                    let avg = (s.sum_us / u64::from(s.frames - 1)).max(1) as u32;
                    l.s(b" ").tenths(10_000_000 / avg, 5).s(b" ").tenths(avg / 100, 5);
                    l.s(b" ").tenths(s.bytes * 10 / 1024, 4);
                }
            }
        }
        t[15].s(b"LAST FRAME CPU ").num(compute / 1000, 0).s(b".").num(compute / 100 % 10, 0).s(b"MS XFER ").num(
            xfer / 1000,
            0,
        ).s(b"MS PRES ").num(wait / 1000, 0).s(b"MS");
        t[16].s(b"BYTES ").num(bytes, 0).s(b" CALLS ").num(calls, 0).s(b" ").s(match kind {
            0 => &b"PALETTE"[..],
            1 => &b"PARTIAL"[..],
            _ => &b"FULL"[..],
        });
        t[17].s(b"XAP ").num(image, 0).s(b" OF ").num(SLOT_BYTES, 0).s(b"B  STACK>=").num(stack, 0);
    }

    // ------------------------------------------------------ scanline render

    #[allow(clippy::too_many_arguments)]
    fn put_text(&mut self, ly: i32, x0: i32, x1: i32, tx: i32, ty: i32, scale: i32, text: &[u8], color: u8, grad: bool) {
        let r = ly - ty;
        if r < 0 || r >= 7 * scale {
            return;
        }
        let row = (r / scale) as usize;
        let color = if grad { 8 + row as u8 } else { color };
        for (i, &c) in text.iter().enumerate() {
            let g = FONT[usize::from(c.clamp(32, 95)) - 32][row];
            let gx = tx + i as i32 * 6 * scale;
            if gx + 5 * scale <= x0 || gx >= x1 {
                continue;
            }
            for col in 0..5 {
                if g >> (4 - col) & 1 != 0 {
                    for k in 0..scale {
                        let x = gx + col * scale + k;
                        if x >= x0 && x < x1 {
                            self.lrow[x as usize] = color;
                        }
                    }
                }
            }
        }
    }

    /// Render one logical scanline of the current scene into `lrow[x0..x1]`.
    /// Only the stage changes between frames; everything else is decoration.
    fn row(&mut self, ly: i32, x0: i32, x1: i32) {
        self.perf.sp_min = self.perf.sp_min.min(read_sp());
        let [sx0, sy0, sx1, sy1] = self.stage;
        let (a, b) = (sx0.max(x0), sx1.min(x1));
        for v in &mut self.lrow[x0 as usize..x1 as usize] {
            *v = 0;
        }
        let ms = self.last_ms as i32;
        let scene = self.scene;
        if scene == 1 && ly >= 24 && ly + 6 < sy0 {
            let inv = 7 * 65536 / self.lw;
            for x in x0..x1 {
                self.lrow[x as usize] = 8 + ((x * inv) >> 16) as u8;
            }
        }
        if ly >= sy0 && ly < sy1 && a < b {
            match scene {
                0 => self.row_logo(ly, a, b),
                1 => {
                    let top = self.lh * 3 / 10;
                    let inv = 7 * 65536 / self.lw;
                    let r7 = ((ly >> 1) + 8) % 7;
                    for x in a..b {
                        self.lrow[x as usize] = if ly < 14 {
                            0
                        } else if ly < top {
                            8 + ((x * inv) >> 16) as u8
                        } else {
                            let w4 = (self.sn(x * 6 + ly * 9) >> 12) + 4;
                            1 + MOD7[(r7 + w4) as usize]
                        };
                    }
                }
                2 => {
                    let (cx, cy) = (self.lw / 2, self.lh / 2);
                    let sy = self.sn(ly * 7) + self.sn(ly * 13 - 40);
                    for x in a..b {
                        let (dx, dy) = ((x - cx).abs(), (ly - cy).abs());
                        let r = dx.max(dy) + (dx.min(dy) >> 1);
                        let v = sy + self.sn(x * 5) + self.sn((x + ly) * 3) + self.sn(r * 6) + self.sn(x * 2 - ly * 5);
                        let q = ((v + 5 * 16384) * 456) >> 20;
                        self.lrow[x as usize] = 1 + (q - 14 * ((q * 4682) >> 16)) as u8;
                    }
                }
                3 => {
                    for e in 0..self.nedges {
                        let e = self.edges[e];
                        let (y0, y1) = (i32::from(e.y0), i32::from(e.y1));
                        if ly < y0 || ly > y1 {
                            continue;
                        }
                        let (x0e, x1e) = (i32::from(e.x0), i32::from(e.x1));
                        let (lo, hi) = (x0e.min(x1e), x0e.max(x1e));
                        let (xa, xb) = if y0 == y1 {
                            (lo, hi)
                        } else {
                            let xa = x0e + (((ly - y0) * e.slope) >> 16);
                            let xb = if ly + 1 > y1 { x1e } else { x0e + (((ly + 1 - y0) * e.slope) >> 16) };
                            (xa.min(xb).clamp(lo, hi), xa.max(xb).clamp(lo, hi))
                        };
                        for x in xa.max(a)..=xb.min(b - 1) {
                            self.lrow[x as usize] = e.color;
                        }
                    }
                }
                4 => {
                    let (cx, cy) = ((sx0 + sx1) / 2, (sy0 + sy1) / 2);
                    for i in 0..STARS {
                        let [x, y, z] = self.stars[i];
                        let z = i32::from(z);
                        if z <= 24 {
                            continue;
                        }
                        let near = i32::from(z < 300);
                        let py = cy + i32::from(y) * 160 / z;
                        if ly < py || ly > py + near {
                            continue;
                        }
                        let px = cx + i32::from(x) * 160 / z;
                        let c = if z < 300 { 4 } else if z < 650 { 3 } else { 2 };
                        for k in 0..=near {
                            if px + k >= a && px + k < b {
                                self.lrow[(px + k) as usize] = c;
                            }
                        }
                    }
                }
                5 => {
                    for x in a..b {
                        self.lrow[x as usize] = 1 + ((ly - sy0) * 3 / (sy1 - sy0)) as u8;
                    }
                    for i in 0..BALLS {
                        let [bx, by, r, k] = self.balls[i];
                        let (bx, by, r) = (i32::from(bx), i32::from(by), i32::from(r));
                        let dy = ly - by;
                        if dy.abs() >= r {
                            continue;
                        }
                        let dx = isqrt((r * r - dy * dy) as u32) as i32;
                        let base = 4 + (k % 3) as u8 * 3;
                        let shade = if dy < -r / 2 { 2 } else if dy < r / 4 { 1 } else { 0 };
                        for x in (bx - dx).max(a)..(bx + dx).min(b) {
                            self.lrow[x as usize] = base + shade;
                        }
                    }
                }
                6 => {
                    let r3 = (ly - sy0) / 3;
                    for x in a..b {
                        self.lrow[x as usize] = 1 + MOD6[(r3 + (x >> 5)) as usize];
                    }
                    let k = if sy1 - sy0 >= 56 { 3 } else { 2 };
                    let base = (sy0 + sy1) / 2 - 7 * k / 2;
                    let amp = ((sy1 - sy0) - 7 * k) / 2 - 3;
                    let adv = 6 * k;
                    let t23 = ms * 2 / 3;
                    let ax = a + self.scroll_px;
                    let (mut ch, rem) = ((ax / adv) as usize, ax % adv);
                    let (mut gc, mut sub) = (rem / k, rem % k);
                    // One bounce per glyph column keeps every font pixel a rigid block.
                    let mut wave = (self.sn((a - sub) * 3 + t23) * amp) >> 14;
                    for x in a..b {
                        if ch < SCROLL_TEXT.len() && gc < 5 {
                            let dy = ly - base - wave;
                            if dy >= 0 && dy < 7 * k {
                                let r = (dy / k) as usize;
                                let g = FONT[usize::from(SCROLL_TEXT[ch].clamp(32, 95)) - 32][r];
                                if g >> (4 - gc) & 1 != 0 {
                                    self.lrow[x as usize] = 8 + r as u8;
                                }
                            }
                        }
                        sub += 1;
                        if sub == k {
                            sub = 0;
                            wave = (self.sn((x + 1) * 3 + t23) * amp) >> 14;
                            gc += 1;
                            if gc == 6 {
                                gc = 0;
                                ch += 1;
                            }
                        }
                    }
                }
                7 => {
                    for i in 0..LINES {
                        let ty = 4 + i as i32 * 9;
                        if self.text[i].n != 0 && ly >= ty && ly < ty + 7 {
                            let line = self.text[i];
                            let color = if i == 0 { 14 } else if i == 5 { 13 } else if i >= 15 { 12 } else { 15 };
                            self.put_text(ly, a, b, 6, ty, 1, &line.b[..line.n], color, false);
                        }
                    }
                }
                _ => {
                    let height = sy1 - sy0;
                    let off = (ms * CREDIT_SPEED / 1000 - height).min((CREDITS.len() as i32 - 1) * CREDIT_PITCH - height / 2);
                    let world = ly - sy0 + off;
                    if world >= 0 {
                        let (line, r) = ((world / CREDIT_PITCH) as usize, world % CREDIT_PITCH);
                        if line < CREDITS.len() && r < 7 {
                            let text = CREDITS[line].text();
                            let tw = (text.len() as i32 * 6 - 1).max(0);
                            let color = if line < 2 { 15 } else if line > 13 { 14 } else { 13 };
                            self.put_text(r, a, b, (self.lw - tw) / 2, 0, 1, text, color, false);
                        }
                    }
                }
            }
            let bc = BORDER[scene];
            if bc != 0 {
                if ly == sy0 || ly + 1 == sy1 {
                    for x in a..b {
                        self.lrow[x as usize] = bc;
                    }
                } else {
                    if sx0 >= x0 {
                        self.lrow[sx0 as usize] = bc;
                    }
                    if sx1 <= x1 {
                        self.lrow[(sx1 - 1) as usize] = bc;
                    }
                }
            }
        }
        if scene != 0 && scene != 7 && (4..11).contains(&ly) {
            self.put_text(ly, x0, x1, 6, 4, 1, TITLES[scene].text(), 15, false);
        }
        if scene == 0 {
            // Music line: below the stage when there is room, else inside it.
            let my = if sy1 + 13 <= self.lh { sy1 + 6 } else { sy1 - 14 };
            if ly >= my && ly < my + 7 {
                let m = self.mline;
                self.put_text(ly, x0, x1, (self.lw - (m.n as i32 * 6 - 1)) / 2, my, 1, &m.b[..m.n], 15, false);
            }
        }
    }

    fn row_logo(&mut self, ly: i32, a: i32, b: i32) {
        let [_, sy0, _, sy1] = self.stage;
        let height = sy1 - sy0;
        let bar = if self.idx { height / 6 } else { 3 };
        let d = (ly - sy0).min(sy1 - 1 - ly);
        for x in a..b {
            self.lrow[x as usize] = if d < bar { 1 + ((d / 3) % 7) as u8 } else { 0 };
        }
        let k = if height >= 100 { 4 } else { 3 };
        let block = 7 * k + 4 + 14 + 4 + 7;
        let ty = sy0 + ((height - block) / 2).max(bar + 1);
        let word = 8 * 6 * k;
        let tx = (self.lw - (word + 12 + 5 * k)) / 2;
        self.put_text(ly, a, b, tx, ty, k, b"LITTLEDO", 0, true);
        self.put_text(ly, a, b, tx + word, ty - 4, 2, b"R", 0, true);
        self.put_text(ly, a, b, tx + word + 12, ty, k, b"S", 0, true);
        let sub = b"UNIVERSAL MEGADEMO";
        let sy = ty + 7 * k + 4;
        self.put_text(ly, a, b, (self.lw - (sub.len() as i32 * 12 - 2)) / 2, sy, 2, sub, 15, false);
        let hint = b"ESC: SHELL  SPACE: NEXT  P: BACK  1-9: SCENE";
        self.put_text(ly, a, b, (self.lw - (hint.len() as i32 * 6 - 1)) / 2, sy + 18, 1, hint, 15, false);
    }
}

// ------------------------------------------------------------- frame machine

const P_IDLE: u8 = 0;
const P_BAND: u8 = 1;
const P_XFER: u8 = 2;
const P_PALETTE: u8 = 3;
const P_PAL_WAIT: u8 = 4;
const P_PRESENT: u8 = 5;
const P_PRES_WAIT: u8 = 6;

impl St {
    fn start(&mut self, h: &Host<'_>, arg: u32) -> Result<(), i32> {
        let caps = h.call(&w::header(w::QUERY, 0, 0, 0, EMPTY, 0))?;
        let field = |i: usize| u16::from_le_bytes([caps[i], caps[i + 1]]);
        let format = w::Format::try_from(caps[3])?;
        self.idx = format == w::Format::Index4;
        if !self.idx && format != w::Format::Rgb565 {
            return Err(UNSUPPORTED);
        }
        self.w = field(8);
        self.h = field(10);
        self.tag = caps[3];
        self.max_bytes = usize::from(field(16)).min(w::MAX_TRANSFER);
        self.partial = field(18) & 1 != 0;
        let stride = (usize::from(self.w) * format.bits() as usize).div_ceil(8);
        if self.w < 160 || self.h < 120 || self.w > 640 || self.max_bytes < stride {
            return Err(UNSUPPORTED);
        }
        self.sh = u8::from(self.w >= 640);
        self.lw = i32::from(self.w >> self.sh);
        self.lh = i32::from(self.h >> self.sh);
        if self.lw > 330 {
            return Err(UNSUPPORTED);
        }
        let answer = h.call(&w::header(w::ACQUIRE, 0, 0, 0, EMPTY, 0))?;
        self.generation = word(&answer, 8);
        if self.idx {
            let mut query = w::header(w::PALETTE_QUERY, 0, 0, 0, EMPTY, 0);
            query[..2].copy_from_slice(&w::PALETTE_VERSION);
            if h.call(&query)?[3..5] != [16, 12] {
                return Err(UNSUPPORTED);
            }
        }
        self.init_tables();
        self.looping = arg & 1 != 0;
        let first = ((arg >> 8) & 0xff) as usize;
        self.scene = if (1..=SCENES).contains(&first) { first - 1 } else { 0 };
        self.audio_open(h, arg);
        let now = h.clock();
        self.timed = now.is_some();
        self.now = now.unwrap_or(0);
        self.scene_t0 = self.now + self.audio_delay();
        self.entering = true;
        self.started = true;
        Ok(())
    }

    // ---------------------------------------------------------------- audio

    fn audio_call(&mut self, h: &Host<'_>, op: u8, arg0: u32, arg1: u32) -> Result<au::Status, i32> {
        let s = au::Status::decode(&h.audio(&au::header(op, self.au.generation, arg0, arg1))?);
        self.audio_note(s)
    }

    fn audio_note(&mut self, s: au::Status) -> Result<au::Status, i32> {
        if s.state == au::STATE_FAULTED {
            return Err(if s.error != 0 { s.error } else { IO });
        }
        self.au.queued = s.queued;
        self.au.underruns = s.underruns;
        Ok(s)
    }

    /// Capability discovery and session setup. Any failure: video only.
    fn audio_open(&mut self, h: &Host<'_>, arg: u32) {
        let mut m = Line { b: [0; LINE_BYTES], n: 0 };
        // QUERY layout: see `au::Caps`. Needs a backend, 16 kHz, stereo PCM.
        if let Ok(q) = h.audio(&au::header(au::QUERY, 0, 0, 0)) {
            let word = |i: usize| u32::from_le_bytes([q[i], q[i + 1], q[i + 2], q[i + 3]]);
            let fm = arg & 2 != 0 && q[15] & au::CAP_FM != 0;
            let source = u32::from(if fm { au::SOURCE_FM } else { au::SOURCE_PCM });
            if q[3] != 0 && word(4) == music::RATE && q[12] >= 2 && q[15] & au::CAP_PCM != 0 {
                if let Ok(s) = self.audio_call(h, au::ACQUIRE, music::RATE, 2 | source << 8) {
                    self.au = Au {
                        on: true,
                        fm,
                        backend: q[3],
                        voices: q[13].clamp(4, music::VOICES as u8),
                        generation: s.value,
                        // Session frames at 16 kHz: 62.5 us each.
                        latency_us: word(20) * 125 / 2,
                        ..self.au
                    };
                    self.synth.voices = self.au.voices;
                    self.audio_restart(h);
                }
            }
        }
        if self.au.on {
            m.s(b"MUSIC: ").s(if self.au.fm { &b"FMSYNTH (CORE 1)"[..] } else { &b"SCANLINE DRIVE"[..] });
            m.s(b"  ").s(backend_name(self.au.backend)).s(b" 16KHZ ").num(u32::from(self.au.voices), 0).s(b"V");
        } else {
            m.s(b"NO AUDIO: VIDEO ONLY");
        }
        self.mline = m;
    }

    /// Flush, seek the music to the start of the current scene, pre-fill the
    /// ring and play. FMSYNTH runs its own song and is left playing.
    fn audio_restart(&mut self, h: &Host<'_>) {
        self.au.resync = false;
        if !self.au.on {
            return;
        }
        let result = (|| {
            self.audio_call(h, au::STOP, 0, 0)?;
            if !self.au.fm {
                self.synth.seek(self.scene, 0);
                self.audio_fill(h, 64)?;
            }
            self.audio_call(h, au::START, 0, 0).map(|_| ())
        })();
        self.audio_check(h, result);
    }

    /// Render and WRITE whole 128-frame chunks while the ring has room.
    fn audio_fill(&mut self, h: &Host<'_>, max_writes: u32) -> Result<(), i32> {
        let mut free = self.audio_call(h, au::STATUS, 0, 0)?.free;
        let mut writes = 0;
        while free >= AUDIO_CHUNK && writes < max_writes && !self.au.fm {
            // `pkt` is free outside build_band: Display copies every request.
            let packet = &mut self.pkt[..au::HEADER + au::MAX_WRITE];
            self.synth.render(&mut packet[au::HEADER..], self.hold, self.looping);
            packet[..au::HEADER].copy_from_slice(&au::header(au::WRITE, self.au.generation, 0, 0));
            let s = au::Status::decode(&h.audio(packet)?);
            free = self.audio_note(s)?.free;
            writes += 1;
        }
        Ok(())
    }

    fn audio_check(&mut self, h: &Host<'_>, result: Result<(), i32>) {
        if let Err(error) = result {
            self.audio_close(h);
            self.au.error = error;
        }
    }

    /// Scene-synchronised music: our own PCM song, not FMSYNTH.
    fn synced(&self) -> bool {
        self.au.on && !self.au.fm
    }

    /// Delay of the visual scene start so that it meets the first sample.
    fn audio_delay(&self) -> u64 {
        if self.synced() { u64::from(self.au.latency_us) } else { 0 }
    }

    /// Stop output and end the session (ESC, demo end, any error).
    fn audio_close(&mut self, h: &Host<'_>) {
        if self.au.on {
            self.au.on = false;
            let _ = self.audio_call(h, au::STOP, 0, 0);
            let _ = self.audio_call(h, au::RELEASE, 0, 0);
        }
    }

    fn time(&mut self, h: &Host<'_>) {
        if self.timed {
            if let Some(now) = h.clock() {
                self.now = now;
            }
        }
    }

    fn handle_key(&mut self, key: i32) -> bool {
        match key as u8 {
            27 => return true,
            b' ' | 13 | b'n' | b'N' => self.pending = ((self.scene + 1) % SCENES) as u8,
            b'p' | b'P' | 8 => self.pending = ((self.scene + SCENES - 1) % SCENES) as u8,
            b'a' | b'A' => self.hold = !self.hold,
            b'l' | b'L' => self.looping = !self.looping,
            c @ b'1'..=b'9' => self.pending = c - b'1',
            _ => {}
        }
        false
    }

    /// Choose scene and update region for the next frame. True: demo is over.
    fn begin_frame(&mut self) -> bool {
        if self.pending != NONE {
            self.scene = usize::from(self.pending);
            self.pending = NONE;
            self.scene_t0 = self.now;
            self.entering = true;
            self.au.resync = self.synced();
        }
        if !self.entering && !self.hold && self.scene_ms() >= DURATION_MS[self.scene] {
            // Keep the timeline exact: the next scene starts where this one
            // ended (frame lateness up to 100 ms is carried over, not lost).
            let over = u64::from((self.scene_ms() - DURATION_MS[self.scene]).min(100)) * 1000;
            if self.scene + 1 < SCENES {
                self.scene += 1;
            } else if self.looping {
                self.scene = 0;
            } else {
                return true;
            }
            self.scene_t0 = self.now - over;
            self.entering = true;
            // The music already crossed into this section unless a hold or
            // loop change made the two diverge.
            self.au.resync = self.synced() && usize::from(self.synth.section) != self.scene;
        }
        let ms = if self.entering { 0 } else { self.scene_ms() };
        self.compute_stage();
        self.frame_full = self.entering;
        self.pal_dirty = self.entering;
        self.skip = false;
        if self.entering {
            for l in self.text.iter_mut() {
                l.n = 0;
            }
            self.text_ms = 0;
            self.stars[0][2] = 0;
            self.last_ms = 0;
        }
        self.prepare(ms);
        self.entering = false;
        if self.skip && !self.frame_full {
            return false;
        }
        let [sx0, sy0, sx1, sy1] = self.stage;
        let d = 1i32 << self.sh;
        self.region = if self.frame_full {
            w::Rect { x: 0, y: 0, width: self.w, height: self.h }
        } else if self.idx && CYCLE[self.scene] {
            EMPTY
        } else if self.scene == 7 {
            w::Rect {
                x: 0,
                y: (INFO_TOP * d) as u16,
                width: self.w,
                height: ((sy1 - INFO_TOP) * d) as u16,
            }
        } else {
            w::Rect {
                x: (sx0 * d) as u16,
                y: (sy0 * d) as u16,
                width: ((sx1 - sx0) * d) as u16,
                height: ((sy1 - sy0) * d) as u16,
            }
        };
        self.perf.kind = if self.frame_full { 2 } else if self.region.width == 0 { 0 } else { 1 };
        self.perf.compute_us = 0;
        self.perf.xfer_us = 0;
        self.perf.present_wait_us = 0;
        self.perf.bytes = 0;
        self.perf.calls = 0;
        self.cached_ly = -1;
        self.next_y = self.region.y;
        false
    }

    fn build_band(&mut self, h: &Host<'_>) -> Result<(), i32> {
        let started = self.now;
        self.perf.sp_min = self.perf.sp_min.min(read_sp());
        let r = self.region;
        let bits = if self.idx { 4 } else { 16 };
        let stride = (usize::from(r.width) * bits).div_ceil(8);
        let rows = (self.max_bytes / stride).clamp(1, usize::from(r.y + r.height - self.next_y));
        let band = w::Rect { x: r.x, y: self.next_y, width: r.width, height: rows as u16 };
        let lx0 = i32::from(r.x >> self.sh);
        let lx1 = (i32::from(r.x) + i32::from(r.width) + (1 << self.sh) - 1) >> self.sh;
        self.pkt[..w::HEADER].copy_from_slice(&w::header(
            w::TRANSFER,
            self.tag,
            self.generation,
            0,
            band,
            stride as u32,
        ));
        for dr in 0..rows {
            let ly = (i32::from(self.next_y) + dr as i32) >> self.sh;
            if ly != self.cached_ly {
                self.row(ly, lx0, lx1);
                self.cached_ly = ly;
            }
            let x0 = usize::from(r.x);
            let out = &mut self.pkt[w::HEADER + dr * stride..w::HEADER + (dr + 1) * stride];
            if self.idx {
                if self.sh == 1 {
                    for (i, o) in out.iter_mut().enumerate() {
                        *o = self.lrow[(x0 >> 1) + i] * 17;
                    }
                } else {
                    for (i, o) in out.iter_mut().enumerate() {
                        *o = self.lrow[x0 + 2 * i] << 4 | self.lrow[x0 + 2 * i + 1];
                    }
                }
            } else {
                for (i, o) in out.chunks_exact_mut(2).enumerate() {
                    o.copy_from_slice(&self.pal565[usize::from(self.lrow[x0 + i] & 15)].to_le_bytes());
                }
            }
        }
        self.next_y += rows as u16;
        self.perf.bytes += (stride * rows) as u32;
        self.perf.calls += 1;
        let end = w::HEADER + stride * rows;
        let ready = if self.timed { h.clock().unwrap_or(started) } else { started };
        self.perf.compute_us += ready.saturating_sub(started) as u32;
        self.ticket = word(&h.call(&self.pkt[..end])?, 4);
        self.op_t0 = ready;
        Ok(())
    }

    fn poll(&mut self, h: &Host<'_>, kind: w::Kind) -> Result<bool, i32> {
        let answer = h.call(&w::header(w::POLL, kind as u8, self.generation, self.ticket, EMPTY, 0))?;
        if answer[3] == 0 {
            return Ok(false);
        }
        if answer[3] != w::Outcome::Complete as u8 {
            return Err(IO);
        }
        Ok(true)
    }

    fn step(&mut self, h: &Host<'_>, arg: u32) -> Result<i32, i32> {
        if !self.started {
            self.start(h, arg)?;
            return Ok(CONTINUE);
        }
        let key = h.key();
        if key > 0 && self.handle_key(key) {
            return Ok(0);
        }
        if self.au.on {
            // Top up the ring on every STEP: the music never waits for a frame.
            let result = self.audio_fill(h, 4);
            self.audio_check(h, result);
        }
        self.time(h);
        match self.phase {
            P_IDLE => {
                if !self.timed {
                    self.fake_us += 33_333;
                    self.now = self.fake_us;
                } else if self.now < self.next_frame {
                    return Ok(CONTINUE);
                }
                if self.begin_frame() {
                    return Ok(0);
                }
                if self.au.resync {
                    self.audio_restart(h);
                    if self.timed {
                        if let Some(now) = h.clock() {
                            self.now = now;
                        }
                    }
                    self.scene_t0 = self.now + self.audio_delay();
                }
                if self.skip && !self.frame_full {
                    self.next_frame = self.now + 50_000;
                    return Ok(CONTINUE);
                }
                self.phase = if self.region.width != 0 {
                    P_BAND
                } else if self.idx && self.pal_dirty {
                    P_PALETTE
                } else {
                    P_PRESENT
                };
            }
            P_BAND => {
                self.build_band(h)?;
                self.phase = P_XFER;
            }
            P_XFER => {
                if self.poll(h, w::Kind::Transfer)? {
                    self.perf.xfer_us += self.now.saturating_sub(self.op_t0) as u32;
                    self.phase = if self.next_y < self.region.y + self.region.height {
                        P_BAND
                    } else if self.idx && self.pal_dirty {
                        P_PALETTE
                    } else {
                        P_PRESENT
                    };
                }
            }
            P_PALETTE => {
                let mut packet = [0; w::HEADER + w::PALETTE_BYTES];
                packet[..w::HEADER].copy_from_slice(&w::header(w::PALETTE_SET, 0, self.generation, 0, EMPTY, 0));
                packet[..2].copy_from_slice(&w::PALETTE_VERSION);
                for (o, c) in packet[w::HEADER..].chunks_exact_mut(2).zip(self.pal) {
                    o.copy_from_slice(&c.to_le_bytes());
                }
                self.ticket = word(&h.call(&packet)?, 4);
                self.perf.calls += 1;
                self.perf.bytes += w::PALETTE_BYTES as u32;
                self.phase = P_PAL_WAIT;
            }
            P_PAL_WAIT => {
                if self.poll(h, w::Kind::Palette)? {
                    self.phase = P_PRESENT;
                }
            }
            P_PRESENT => {
                let surface = w::Rect { x: 0, y: 0, width: self.w, height: self.h };
                let rect = if self.partial && self.region.width != 0 && !self.frame_full {
                    self.region
                } else {
                    surface
                };
                self.ticket = word(&h.call(&w::header(w::PRESENT, 0, self.generation, 0, rect, 0))?, 4);
                self.perf.calls += 1;
                self.op_t0 = self.now;
                self.phase = P_PRES_WAIT;
            }
            P_PRES_WAIT => {
                if self.poll(h, w::Kind::Present)? {
                    self.perf.present_wait_us = self.now.saturating_sub(self.op_t0) as u32;
                    let (done, last, full, kind, bytes) =
                        (self.now, self.perf.last_present_done, self.frame_full, self.perf.kind, self.perf.bytes);
                    let s = &mut self.stats[self.scene];
                    if s.frames == 0 {
                        s.frames = 1;
                        s.kind = kind;
                        s.bytes = bytes;
                    } else if self.timed && last != 0 && !full {
                        s.frames += 1;
                        s.sum_us += done.saturating_sub(last);
                        s.kind = kind;
                        s.bytes = bytes;
                    }
                    self.perf.last_present_done = done;
                    self.next_frame = done + if self.scene == 7 { 50_000 } else { MIN_FRAME_US };
                    self.phase = P_IDLE;
                }
            }
            _ => return Err(INVALID),
        }
        Ok(CONTINUE)
    }
}

/// # Safety
/// The loader provides the ABI table and serializes calls to this image.
#[unsafe(no_mangle)]
#[unsafe(link_section = ".text.module_entry")]
pub unsafe extern "C" fn module_entry(api: *const Api, owner: u32, op: u32, arg: u32) -> i32 {
    let Some(api) = (unsafe { api.as_ref() }).filter(|api| api.compatible(0)) else {
        return INVALID;
    };
    let host = Host { api, owner };
    let state = unsafe { &mut *core::ptr::addr_of_mut!(ST) };
    match op {
        INIT => {
            unsafe { core::ptr::write_bytes(state as *mut St, 0, 1) };
            state.perf.sp_min = u32::MAX;
            state.pending = NONE;
            state.seed = 0x1234_5678;
            0
        }
        STEP => {
            state.perf.sp_entry = read_sp();
            let result = state.step(&host, arg).unwrap_or_else(|status| status);
            if result != CONTINUE {
                // ESC, demo end or error: silence before returning to the Shell.
                state.audio_close(&host);
            }
            result
        }
        _ => 0,
    }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    loop {
        core::hint::spin_loop();
    }
}
