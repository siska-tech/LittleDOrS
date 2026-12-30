//! Native 6502 boot transfer over the existing XLINK transport.
use core::cell::RefCell;

use embassy_sync::blocking_mutex::ThreadModeMutex;
use embassy_time::Instant;
use littledors_storage::Vfs;
use littledors_xlink::{REPLY_MAX, link::LEGACY_ACK_TIMEOUT_US, native};

#[derive(Clone, Copy)]
struct Segment {
    offset: usize,
    address: u16,
    length: u16,
}

const EMPTY: Segment = Segment {
    offset: 0,
    address: 0,
    length: 0,
};
const CHUNK: usize = 56;
// Byte-for-byte cartridge from LittleDOS firmware/src/menu_image.h.
const MENU: &[u8; 3840] = include_bytes!("k65-boot-menu.bin");

struct Image {
    segments: [Segment; 8],
    count: usize,
}

impl Image {
    fn cartridge(vfs: &mut Vfs<'_>, path: &str, offset: usize, length: usize) -> Option<()> {
        let mut header = [0; 24];
        if !(header.len()..=0x2800).contains(&length) {
            return None;
        }
        exact(vfs, path, offset, &mut header)?;
        if &header[..8] != b"K65BASIC"
            || usize::from(word(&header[10..12])) != 0x9800 + length
            || word(&header[12..14]) != sum(vfs, path, offset + 24, length - 24)?
        {
            return None;
        }
        Some(())
    }

    fn read(vfs: &mut Vfs<'_>, path: &str) -> Option<Self> {
        let size = vfs.stat(path).ok()?.size as usize;
        if !(8..=0xc800).contains(&size) {
            return None;
        }
        let mut head = [0; 8];
        exact(vfs, path, 0, &mut head)?;
        let mut image = Self {
            segments: [EMPTY; 8],
            count: 0,
        };
        if &head == b"K65BASIC" {
            Self::cartridge(vfs, path, 0, size)?;
            image.segments[0] = Segment {
                offset: 0,
                address: 0x9800,
                length: size as u16,
            };
            image.count = 1;
            return Some(image);
        }
        let mut cartridge = false;
        let mut position = 0;
        while position < size {
            if image.count == image.segments.len() || size - position < 7 {
                return None;
            }
            let mut header = [0; 5];
            exact(vfs, path, position, &mut header)?;
            let address = word(&header[1..3]);
            let length = word(&header[3..5]);
            let offset = position + 5;
            let end = u32::from(address) + u32::from(length);
            let mut tail = [0; 2];
            if header[0] != b'L'
                || length == 0
                || size - offset < usize::from(length) + 2
                || !((address >= 0x0300 && end <= 0xd000) || (address >= 0xe000 && end <= 0xf800))
                || image.segments[..image.count].iter().any(|other| {
                    u32::from(address) < u32::from(other.address) + u32::from(other.length)
                        && u32::from(other.address) < end
                })
            {
                return None;
            }
            exact(vfs, path, offset + usize::from(length), &mut tail)?;
            if word(&tail) != sum(vfs, path, offset, usize::from(length))? {
                return None;
            }
            if address == 0x9800 {
                Self::cartridge(vfs, path, offset, usize::from(length))?;
                cartridge = true;
            }
            image.segments[image.count] = Segment {
                offset,
                address,
                length,
            };
            image.count += 1;
            position = offset + usize::from(length) + 2;
        }
        cartridge.then_some(image)
    }
}

fn word(bytes: &[u8]) -> u16 {
    u16::from_le_bytes([bytes[0], bytes[1]])
}

fn exact(vfs: &mut Vfs<'_>, path: &str, offset: usize, bytes: &mut [u8]) -> Option<()> {
    (vfs.read_at(path, offset, bytes).ok()? == bytes.len()).then_some(())
}

fn sum(vfs: &mut Vfs<'_>, path: &str, mut offset: usize, mut length: usize) -> Option<u16> {
    let mut bytes = [0; 256];
    let mut sum = 0u16;
    while length != 0 {
        let count = length.min(bytes.len());
        exact(vfs, path, offset, &mut bytes[..count])?;
        for &byte in &bytes[..count] {
            sum = sum.wrapping_add(u16::from(byte));
        }
        offset += count;
        length -= count;
    }
    Some(sum)
}

fn path(slot: u8, name: bool) -> [u8; 11] {
    let mut bytes = *b"/system.img";
    if slot != 0 {
        bytes = *b"/slot0.img\0";
        bytes[5] += slot;
    }
    if name {
        let start = if slot == 0 { 8 } else { 7 };
        bytes[start..start + 3].copy_from_slice(b"nam");
    }
    bytes
}

fn as_path(bytes: &[u8]) -> &str {
    core::str::from_utf8(bytes.strip_suffix(b"\0").unwrap_or(bytes)).unwrap()
}

struct Boot {
    image: Image,
    slot: Option<u8>,
    segment: usize,
    offset: usize,
    expires: u64,
    pending: usize,
    started: bool,
}

impl Boot {
    fn new(image: Image, slot: Option<u8>, now: u64) -> Self {
        Self {
            image,
            slot,
            segment: 0,
            offset: 0,
            expires: now + LEGACY_ACK_TIMEOUT_US,
            pending: 0,
            started: false,
        }
    }

    fn frame(&mut self, vfs: &mut Vfs<'_>, out: &mut [u8; REPLY_MAX]) -> Option<usize> {
        self.started = true;
        if self.segment == self.image.count {
            self.pending = 0;
            out[0] = 0xe1;
            return Some(1);
        }
        let segment = self.image.segments[self.segment];
        let count = CHUNK.min(usize::from(segment.length) - self.offset);
        out[0] = 0xe0;
        out[1..3].copy_from_slice(&(segment.address + self.offset as u16).to_le_bytes());
        let offset = segment.offset + self.offset;
        let payload = &mut out[3..3 + count];
        if let Some(slot) = self.slot {
            exact(vfs, as_path(&path(slot, false)), offset, payload)?;
        } else {
            payload.copy_from_slice(&MENU[offset..offset + count]);
        }
        self.pending = count;
        Some(3 + count)
    }

    fn acknowledge(&mut self) {
        self.offset += self.pending;
        if self.offset == usize::from(self.image.segments[self.segment].length) {
            self.segment += 1;
            self.offset = 0;
        }
    }
}

static STATE: ThreadModeMutex<RefCell<Option<Boot>>> = ThreadModeMutex::new(RefCell::new(None));

pub fn reset() {
    STATE.borrow().replace(None);
}

pub fn dispatch(request: &[u8], out: &mut [u8; REPLY_MAX]) -> i32 {
    crate::storage::with(|vfs| {
        Ok(handle(vfs, request, out, Instant::now().as_micros()).unwrap_or(0) as i32)
    })
    .unwrap_or(0)
}

fn handle(vfs: &mut Vfs<'_>, request: &[u8], out: &mut [u8; REPLY_MAX], now: u64) -> Option<usize> {
    let mut state = STATE.borrow().borrow_mut();
    if state.as_ref().is_some_and(|boot| now >= boot.expires) {
        *state = None;
    }
    match request {
        [0x81, b'K', b'6', b'5', 2, _] => {
            *state = None;
            let boot = if let Some(image) = Image::read(vfs, "/system.img") {
                if image.segments[..image.count].iter().any(|segment| {
                    segment.address >= 0xe000
                        && u32::from(segment.address) + u32::from(segment.length) > 0xf000
                }) {
                    return None;
                }
                Boot::new(image, Some(0), now)
            } else if (1..8).any(|slot| Image::read(vfs, as_path(&path(slot, false))).is_some()) {
                let mut segments = [EMPTY; 8];
                segments[0] = Segment {
                    offset: 0,
                    address: 0x9800,
                    length: MENU.len() as u16,
                };
                Boot::new(Image { segments, count: 1 }, None, now)
            } else {
                return None;
            };
            *state = Some(boot);
            out[..4].copy_from_slice(&[0xc1, 1, 0, 1]);
            Some(4)
        }
        [0xa1, slot] if state.is_none() => {
            let image = (*slot < 8)
                .then(|| Image::read(vfs, as_path(&path(*slot, false))))
                .flatten();
            let size = image.as_ref().map_or(0, |image| {
                image.segments[..image.count]
                    .iter()
                    .map(|segment| segment.length)
                    .sum::<u16>()
            });
            out[..3].copy_from_slice(&[0xe2, *slot, u8::from(image.is_some())]);
            out[3..5].copy_from_slice(&size.to_le_bytes());
            let name = if image.is_some() {
                vfs.read_at(as_path(&path(*slot, true)), 0, &mut out[5..29])
                    .unwrap_or(0)
            } else {
                0
            };
            let end = out[5..5 + name]
                .iter()
                .position(|byte| *byte == 0)
                .unwrap_or(name);
            Some(5 + end)
        }
        [0xa2, slot @ 0..=7] if state.is_none() => {
            let image = Image::read(vfs, as_path(&path(*slot, false)))?;
            let mut boot = Boot::new(image, Some(*slot), now);
            let length = boot.frame(vfs, out)?;
            *state = Some(boot);
            Some(length)
        }
        [command @ (0xa0 | native::ACK | native::NAK)] => {
            let mut boot = state.take()?;
            match *command {
                0xa0 => {
                    boot.segment = 0;
                    boot.offset = 0;
                }
                native::ACK if boot.started && boot.pending != 0 => boot.acknowledge(),
                native::NAK if boot.started => {}
                native::ACK if boot.started => return None, // END acknowledged.
                _ => {
                    *state = Some(boot);
                    return None;
                }
            }
            let length = boot.frame(vfs, out)?;
            boot.expires = now + LEGACY_ACK_TIMEOUT_US;
            *state = Some(boot);
            Some(length)
        }
        _ => None,
    }
}
