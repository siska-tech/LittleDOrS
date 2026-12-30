#![cfg(feature = "font")]

use littledors_sdk::{
    BUSY, INVALID,
    display::{self as w, Caps, Format, Rect},
    font::{
        Error, Face, Font, Glyph, Source,
        render::{self, Ink, Layout},
    },
};

const BASIC: &[u8] = include_bytes!("../../../sdk/template/assets/phase9/basic.ldf");
const MIXED: &[u8] = include_bytes!("../../../sdk/template/assets/phase9/mixed.ldf");

struct File<'a> {
    bytes: &'a [u8],
    epoch: u64,
    chunk: usize,
    busy: u8,
    calls: u32,
    probes: u32,
    fetched: std::collections::BTreeSet<usize>,
    repeated_bytes: u32,
}

impl<'a> File<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self {
            bytes,
            epoch: 1,
            chunk: 512,
            busy: 0,
            calls: 0,
            probes: 0,
            fetched: Default::default(),
            repeated_bytes: 0,
        }
    }
}

impl Source for File<'_> {
    fn identity(&mut self) -> Result<u64, i32> {
        if self.epoch == 0 {
            Err(INVALID)
        } else {
            Ok(self.epoch)
        }
    }

    fn read_at(&mut self, offset: u32, out: &mut [u8]) -> Result<usize, i32> {
        assert!(out.len() <= 512);
        self.calls += 1;
        if self.busy != 0 {
            self.busy -= 1;
            return Err(BUSY);
        }
        let rest = self.bytes.get(offset as usize..).unwrap_or_default();
        let n = self.chunk.min(rest.len()).min(out.len());
        self.probes += u32::from(out.len() == 4);
        for byte in offset as usize..offset as usize + n {
            self.repeated_bytes += u32::from(!self.fetched.insert(byte));
        }
        out[..n].copy_from_slice(&rest[..n]);
        Ok(n)
    }
}

#[test]
fn multilang_read_profile() {
    let mut font = Font::new();
    let mut file = File::new(MIXED);
    open(&mut font, &mut file);
    for (label, input, max_reads, max_bytes) in [
        (
            "cold",
            "日本語を入力できます。Hello, LittleDOrS!Xin chào Việt Nam!",
            220,
            16_000,
        ),
        (
            "warm",
            "日本語を入力できます。Hello, LittleDOrS!Xin chào Việt Nam!",
            170,
            12_000,
        ),
        ("nearby", "あいうえおかきくけこさしすせそ", 65, 2_500),
    ] {
        let before = font.counters();
        let probes = file.probes;
        let repeated = file.repeated_bytes;
        for ch in input.chars() {
            assert!(matches!(lookup(&mut font, &mut file, ch), Glyph::Bitmap(_)));
        }
        let after = font.counters();
        assert!(after.reads - before.reads <= max_reads, "{label}");
        assert!(after.bytes - before.bytes <= max_bytes, "{label}");
        println!(
            "{label}: hits={} misses={} reads={} bytes={} index_reads={} repeated_bytes={}",
            after.hits - before.hits,
            after.misses - before.misses,
            after.reads - before.reads,
            after.bytes - before.bytes,
            file.probes - probes,
            file.repeated_bytes - repeated,
        );
    }
}

fn open(font: &mut Font, file: &mut File<'_>) -> Face {
    font.reset(file.bytes.len() as u32, 100);
    (0..30)
        .find_map(|tick| font.open(file, 100 + tick).unwrap())
        .unwrap()
}

fn lookup(font: &mut Font, file: &mut File<'_>, scalar: char) -> Glyph {
    for tick in 0..40 {
        let calls = file.calls;
        let result = font.glyph(file, scalar, 200 + tick).unwrap();
        assert!(file.calls - calls <= 1);
        if result != Glyph::Pending {
            return result;
        }
    }
    panic!("lookup never completed");
}

fn bitmap(hex: &str) -> [u8; 32] {
    let mut data = [0; 32];
    for (i, cell) in data.iter_mut().enumerate() {
        *cell = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).unwrap();
    }
    data
}

#[test]
fn borrowed_face_agrees_with_streaming_and_rejects_corrupt_records() {
    use littledors_sdk::font::{BorrowedFace, HEADER, RECORD};

    let face = BorrowedFace::open(MIXED).unwrap();
    let mut font = Font::new();
    let mut file = File::new(MIXED);
    assert_eq!(face.face(), open(&mut font, &mut file));
    for scalar in ['!', 'A', '日', 'ệ', 'が', '𠀀'] {
        match lookup(&mut font, &mut file, scalar) {
            Glyph::Bitmap(bitmap) => assert_eq!(face.glyph(scalar), Ok(Some(&bitmap))),
            Glyph::Missing => assert_eq!(face.glyph(scalar), Ok(None)),
            Glyph::Pending => unreachable!(),
        }
    }

    assert!(BorrowedFace::open(&MIXED[..MIXED.len() - 1]).is_err());
    let mut bad = MIXED.to_vec();
    bad.copy_within(HEADER..HEADER + 4, HEADER + RECORD);
    assert!(BorrowedFace::open(&bad).is_err());
    bad.copy_from_slice(MIXED);
    bad[HEADER + 5] = 1;
    let face = BorrowedFace::open(&bad).unwrap();
    assert_eq!(face.glyph(' '), Err(Error::Invalid));
}

#[test]
fn official_unifont_golden_and_cache_replacement() {
    let mut font = Font::new();
    let mut file = File::new(MIXED);
    open(&mut font, &mut file);
    for (scalar, hex) in [
        (
            '日',
            "00000ff8080808080808080808080ff80808080808080808080808080ff80000",
        ),
        (
            'ệ',
            "0000000018002400000000003c00420042007e004000400042003c0000000800",
        ),
        (
            'が',
            "000202050202020803c43e220221042104200820082010402240018000000000",
        ),
    ] {
        assert_eq!(
            lookup(&mut font, &mut file, scalar),
            Glyph::Bitmap(bitmap(hex))
        );
        assert_eq!(
            littledors_sdk::font::BorrowedFace::open(MIXED)
                .unwrap()
                .glyph(scalar),
            Ok(Some(&bitmap(hex)))
        );
        let before = file.calls;
        assert!(matches!(
            lookup(&mut font, &mut file, scalar),
            Glyph::Bitmap(_)
        ));
        assert_eq!(file.calls, before);
    }
    for scalar in '!'..='A' {
        lookup(&mut font, &mut file, scalar);
    }
    let before = font.counters().misses;
    lookup(&mut font, &mut file, '日');
    assert_eq!(font.counters().misses, before + 1);
    assert_eq!(lookup(&mut font, &mut file, '𠀀'), Glyph::Missing);
    let before = file.calls;
    assert_eq!(lookup(&mut font, &mut file, '𠀀'), Glyph::Missing);
    assert_eq!(file.calls, before);

    let mut file = File::new(BASIC);
    open(&mut font, &mut file);
    assert_eq!(lookup(&mut font, &mut file, '日'), Glyph::Missing);
    assert!(matches!(
        lookup(&mut font, &mut file, 'ệ'),
        Glyph::Bitmap(_)
    ));
    file.epoch += 1;
    assert_eq!(font.glyph(&mut file, 'ệ', 201), Err(Error::Stale));
}

#[test]
fn header_ranges_and_media_eof_fail_closed() {
    let mut header: [u8; 24] = BASIC[..24].try_into().unwrap();
    assert!(Face::parse(&header, BASIC.len() as u32).is_ok());
    for (index, invalid) in [
        (4, 2),
        (6, 0),
        (8, 17),
        (9, 1),
        (15, 255),
        (16, 23),
        (23, 1),
    ] {
        let saved = header[index];
        header[index] = invalid;
        assert_eq!(
            Face::parse(&header, BASIC.len() as u32),
            Err(Error::Invalid)
        );
        header[index] = saved;
    }
    assert_eq!(
        Face::parse(&header, BASIC.len() as u32 - 1),
        Err(Error::Invalid)
    );
    let mut font = Font::new();
    let mut file = File::new(&BASIC[..12]);
    font.reset(BASIC.len() as u32, 100);
    assert_eq!(font.open(&mut file, 201), Ok(None));
    assert_eq!(font.open(&mut file, 202), Err(Error::Invalid));
}

#[test]
fn short_reads_busy_and_invalid_glyph_are_bounded() {
    let mut copy = BASIC.to_vec();
    let first = u32::from_le_bytes(copy[24..28].try_into().unwrap());
    assert_eq!(first, 32);
    copy[29] = 1; // outside the narrow space record's bitmap
    let mut file = File::new(&copy);
    file.chunk = 250;
    file.busy = 3;
    let mut font = Font::new();
    open(&mut font, &mut file);
    assert_eq!(lookup(&mut font, &mut file, ' '), Glyph::Missing);
    let before = file.calls;
    assert_eq!(lookup(&mut font, &mut file, ' '), Glyph::Missing);
    assert_eq!(file.calls, before);

    font.reset(copy.len() as u32, 100);
    file.chunk = 1;
    file.busy = 8;
    for time in 100..107 {
        assert_eq!(font.open(&mut file, time), Ok(None));
    }
    assert_eq!(font.open(&mut file, 107), Err(Error::Timeout));
    open(&mut font, &mut file);
    assert_eq!(font.glyph(&mut file, 'ệ', 202), Ok(Glyph::Pending));
    assert_eq!(font.glyph(&mut file, 'ệ', 500_202), Err(Error::Timeout));
}

#[test]
fn mixed_layout_clips_overflow_and_enlarges_dirty_width() {
    let view = Rect {
        x: 8,
        y: 8,
        width: 24,
        height: 96,
    };
    let mut layout = Layout::new(Face::DEFAULT, view);
    let input = "ab界\r\nか\u{3099}e\u{302}\u{323}\nｶﾞ\t\u{1b}";
    let a = layout.next(input).unwrap();
    assert_eq!(a.rect.width, 8);
    let _b = layout.next(input).unwrap();
    let wide = layout.next(input).unwrap();
    assert_eq!(
        wide.rect,
        Rect {
            x: 8,
            y: 24,
            width: 16,
            height: 16
        }
    );
    let nfd = layout.next(input).unwrap();
    assert_eq!(nfd.scalar, Some('が'));
    let vi = layout.next(input).unwrap();
    assert_eq!(vi.scalar, Some('ệ'));
    let half = layout.next(input).unwrap();
    assert_eq!(half.scalar, Some('ｶ'));
    assert_eq!(half.voicing, Some('ﾞ'));
    let tab = layout.next(input).unwrap();
    assert_eq!(tab.rect.width, 16);
    assert_eq!(layout.next(input).unwrap().scalar, None);
    let dirty = Rect {
        x: 18,
        y: 28,
        width: 1,
        height: 1,
    };
    assert_eq!(
        render::dirty_cells(dirty, view, Face::DEFAULT),
        Some(Rect {
            width: view.width,
            ..wide.rect
        })
    );
}

#[test]
fn rgb565_and_index4_odd_clipping_match_the_mask() {
    let base = Rect {
        x: 0,
        y: 0,
        width: 8,
        height: 16,
    };
    let clip = Rect {
        x: 1,
        y: 0,
        width: 3,
        height: 1,
    };
    let cell = render::Cell {
        rect: base,
        scalar: Some('A'),
        voicing: None,
    };
    let mut pixels = [0; 32];
    pixels[0] = 0b0101_0000;
    let mut packet = [0; w::WORKER_BYTES];
    let caps = |format| Caps {
        format,
        width: 16,
        height: 16,
        cell_pixels: None,
        max_bytes: 640,
        partial: true,
    };
    let size = render::raster(
        &mut packet,
        caps(Format::Index4),
        7,
        cell,
        clip,
        Face::DEFAULT,
        Some(&pixels),
        None,
        Ink {
            foreground: 0xf,
            background: 2,
        },
    )
    .unwrap();
    assert_eq!(&packet[24..size], &[0xf2, 0xf0]);
    let size = render::raster(
        &mut packet,
        caps(Format::Rgb565),
        7,
        cell,
        clip,
        Face::DEFAULT,
        Some(&pixels),
        None,
        Ink {
            foreground: 0xf81f,
            background: 0x001f,
        },
    )
    .unwrap();
    assert_eq!(&packet[24..size], &[0x1f, 0xf8, 0x1f, 0, 0x1f, 0xf8]);
    let missing = render::Cell {
        scalar: None,
        ..cell
    };
    let size = render::raster(
        &mut packet,
        caps(Format::Index4),
        7,
        missing,
        clip,
        Face::DEFAULT,
        None,
        None,
        Ink {
            foreground: 0xf,
            background: 2,
        },
    )
    .unwrap();
    assert_eq!(&packet[24..size], &[0xff, 0xf0]);
}

#[test]
fn ascii_fallback_matches_the_existing_picocalc_bitmap() {
    let ascii = include_bytes!("../../../sdk/template/src/bin/picocalc/font8x8.bin");
    let viewport = Rect {
        x: 0,
        y: 0,
        width: 8,
        height: 16,
    };
    let caps = Caps {
        format: Format::Rgb565,
        width: 320,
        height: 320,
        cell_pixels: None,
        max_bytes: 640,
        partial: true,
    };
    let mut packet = [0; w::WORKER_BYTES];
    let cells = render::Cell {
        rect: viewport,
        scalar: Some('F'),
        voicing: None,
    };
    let bytes = render::raster(
        &mut packet,
        caps,
        1,
        cells,
        viewport,
        Face::DEFAULT,
        None,
        Some(ascii),
        Ink {
            foreground: 0xffff,
            background: 0,
        },
    )
    .unwrap();
    for (y, row) in packet[w::HEADER..bytes].chunks_exact(16).enumerate() {
        for (column, pixel) in row.chunks_exact(2).enumerate() {
            let on = ascii[usize::from(b'F') * 8 + y / 2] & (1 << column) != 0;
            assert_eq!(pixel, [if on { 255 } else { 0 }; 2]);
        }
    }
}
