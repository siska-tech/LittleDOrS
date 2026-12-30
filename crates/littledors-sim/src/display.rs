//! Deterministic host models. Image storage here is the simulated panel's GRAM.
use littledors_runtime::display::{Display, Work};
use littledors_runtime::resources::{Capability, CompositeDriver, Id, Leases};
use littledors_runtime::terminal::Router;
use littledors_sdk::display::{Caps, Fence, Format, Handle, Kind, MAX_TRANSFER, Outcome, Rect};

struct Job {
    fence: Fence,
    rect: Rect,
    stride: usize,
    bytes: [u8; MAX_TRANSFER],
    row: u16,
    delay: u8,
}

struct Panel {
    caps: Caps,
    gram: Vec<u8>,
    visible: Vec<u8>,
    job: Option<Job>,
    present_delay: u8,
    fail_present: bool,
    fail_stop: bool,
}

impl Panel {
    pub fn new(format: Format, width: u16, height: u16, present_delay: u8) -> Result<Self, i32> {
        if format == Format::Index4 {
            return Err(littledors_sdk::UNSUPPORTED);
        }
        let caps = Caps {
            format,
            width,
            height,
            cell_pixels: (format == Format::AsciiCell).then_some((5, 8)),
            max_bytes: MAX_TRANSFER as u16,
            partial: present_delay == 0,
        };
        let size = pitch(width, format.bits() as usize)
            .checked_mul(usize::from(height))
            .filter(|size| (1..=153_600).contains(size))
            .ok_or(littledors_sdk::INVALID)?;
        Ok(Self {
            caps,
            gram: vec![0; size],
            visible: vec![0; size],
            job: None,
            present_delay,
            fail_present: false,
            fail_stop: false,
        })
    }

    pub fn capabilities(&self) -> Caps {
        self.caps
    }

    pub fn visible(&self) -> &[u8] {
        &self.visible
    }

    pub fn tick(&mut self, display: &mut Display) {
        if display.capabilities() != self.caps
            || !matches!(
                display.state(),
                littledors_runtime::lifecycle::State::Running(_)
            )
        {
            return;
        }
        if self.job.is_none()
            && let Some(work) = display.take_work()
        {
            self.start(work);
        }
        let Some(job) = self.job.as_mut() else { return };
        let outcome = if display.cancellation_requested(job.fence) {
            Outcome::Cancelled
        } else if job.delay > 0 {
            job.delay -= 1;
            return;
        } else if job.fence.kind == Kind::Transfer {
            let bits = self.caps.format.bits() as usize;
            let pitch = pitch(self.caps.width, bits);
            let src = usize::from(job.row) * job.stride;
            let dst = (usize::from(job.rect.y) + usize::from(job.row)) * pitch;
            copy_pixels(
                &job.bytes[src..],
                &mut self.gram[dst..dst + pitch],
                bits,
                0,
                usize::from(job.rect.x),
                usize::from(job.rect.width),
            );
            job.row += 1;
            if job.row != job.rect.height {
                return;
            }
            Outcome::Complete
        } else if self.fail_present {
            Outcome::Failed
        } else {
            let bits = self.caps.format.bits() as usize;
            let pitch = pitch(self.caps.width, bits);
            let x = usize::from(job.rect.x);
            for y in usize::from(job.rect.y)..usize::from(job.rect.y) + usize::from(job.rect.height)
            {
                let row = y * pitch..(y + 1) * pitch;
                copy_pixels(
                    &self.gram[row.clone()],
                    &mut self.visible[row],
                    bits,
                    x,
                    x,
                    usize::from(job.rect.width),
                );
            }
            Outcome::Complete
        };
        let fence = job.fence;
        self.job = None;
        // A completion racing with a stop is stale. The stop path still owns
        // the reservation and must obtain its own quiescence confirmation.
        let _ = display.complete(fence, outcome);
    }

    fn start(&mut self, work: Work<'_>) {
        let mut bytes = [0; MAX_TRANSFER];
        bytes[..work.bytes.len()].copy_from_slice(work.bytes);
        self.job = Some(Job {
            fence: work.fence,
            rect: work.rect,
            stride: work.stride as usize,
            bytes,
            row: 0,
            delay: if work.fence.kind == Kind::Present {
                self.present_delay
            } else {
                0
            },
        });
    }
}

impl CompositeDriver for Panel {
    fn prepare(&mut self, _: u32, _: Id) -> Result<(), i32> {
        Ok(())
    }

    fn quiesce(&mut self, _: u32, _: Id) -> bool {
        if self.fail_stop {
            return false;
        }
        self.job = None;
        true
    }

    fn release(&mut self, _: u32, _: Id) {}
}

pub struct Virtual {
    display: Display,
    panel: Panel,
    lease: Option<(u32, u32)>,
}

impl Virtual {
    pub fn new(
        id: u32,
        format: Format,
        width: u16,
        height: u16,
        present_delay: u8,
    ) -> Result<Self, i32> {
        if id == 0 {
            return Err(littledors_sdk::INVALID);
        }
        let panel = Panel::new(format, width, height, present_delay)?;
        Ok(Self {
            display: Display::new(id, panel.capabilities()),
            panel,
            lease: None,
        })
    }

    pub fn supervisor(&mut self) -> &mut Display {
        &mut self.display
    }

    pub fn tick(&mut self) {
        self.panel.tick(&mut self.display);
    }

    pub fn visible(&self) -> &[u8] {
        self.panel.visible()
    }

    pub fn fail_present(&mut self) {
        self.panel.fail_present = true;
    }

    pub fn fail_stop(&mut self) {
        self.panel.fail_stop = true;
    }

    pub fn reserve<const N: usize>(
        &mut self,
        leases: &mut Leases<N>,
        owner: u32,
        catalog: &[Capability],
        ids: &[Id],
    ) -> Result<u32, i32> {
        if self.lease.is_some() {
            return Err(littledors_sdk::BUSY);
        }
        let token = leases.acquire_composite(catalog, owner, ids, &mut self.panel)?;
        self.lease = Some((owner, token));
        Ok(token)
    }

    /// Use the same lease manager supplied to reserve.
    pub fn finish_stop<const N: usize>(
        &mut self,
        handle: Handle,
        leases: &mut Leases<N>,
    ) -> Result<(), i32> {
        self.display.stopped(handle, || match self.lease {
            Some((owner, token)) => leases.stop_composite(owner, token, &mut self.panel) == 0,
            None => self.panel.quiesce(0, Id(0, 0)),
        })?;
        self.lease = None;
        Ok(())
    }
}

fn pitch(width: u16, bits: usize) -> usize {
    (usize::from(width) * bits).div_ceil(8)
}

fn copy_pixels(src: &[u8], dst: &mut [u8], bits: usize, from: usize, to: usize, count: usize) {
    if bits >= 8 {
        let bytes = bits / 8;
        dst[to * bytes..(to + count) * bytes]
            .copy_from_slice(&src[from * bytes..(from + count) * bytes]);
        return;
    }
    let mask = ((1u16 << bits) - 1) as u8;
    for i in 0..count {
        let source = (from + i) * bits;
        let target = (to + i) * bits;
        let value = src[source / 8] >> (8 - bits - source % 8) & mask;
        let shift = 8 - bits - target % 8;
        let byte = &mut dst[target / 8];
        *byte = (*byte & !(mask << shift)) | (value << shift);
    }
}

#[derive(Default)]
enum Escape {
    #[default]
    Text,
    Esc,
    Csi,
    CsiTwo,
    Discard,
}

/// ASCII terminal state. A caller can submit each cell row independently.
pub struct Terminal<const W: usize, const H: usize> {
    cells: [[u8; W]; H],
    x: usize,
    y: usize,
    escape: Escape,
    source: Option<(u32, u32)>,
}

impl<const W: usize, const H: usize> Default for Terminal<W, H> {
    fn default() -> Self {
        assert!(W > 0 && H > 0);
        Self {
            cells: [[b' '; W]; H],
            x: 0,
            y: 0,
            escape: Escape::Text,
            source: None,
        }
    }
}

impl<const W: usize, const H: usize> Terminal<W, H> {
    pub fn rows(&self) -> &[[u8; W]; H] {
        &self.cells
    }

    pub fn cursor(&self) -> (usize, usize) {
        (self.x, self.y)
    }

    fn newline(&mut self) {
        self.x = 0;
        if self.y + 1 < H {
            self.y += 1;
        } else {
            self.cells.copy_within(1.., 0);
            self.cells[H - 1].fill(b' ');
        }
    }

    pub fn write(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            let escape = core::mem::take(&mut self.escape);
            self.escape = match (escape, byte) {
                (_, 27) => Escape::Esc,
                (Escape::Esc, b'[') => Escape::Csi,
                (Escape::Csi, b'2') => Escape::CsiTwo,
                (Escape::CsiTwo, b'J') => {
                    self.cells.fill([b' '; W]);
                    Escape::Text
                }
                (Escape::Csi, b'H') => {
                    (self.x, self.y) = (0, 0);
                    Escape::Text
                }
                (Escape::Csi | Escape::CsiTwo | Escape::Discard, 0x20..=0x3f) => Escape::Discard,
                (Escape::Text, _) => {
                    self.write_text(byte);
                    Escape::Text
                }
                _ => Escape::Text,
            };
        }
    }

    fn write_text(&mut self, byte: u8) {
        match byte {
            b'\n' => self.newline(),
            b'\r' => self.x = 0,
            8 => self.x = self.x.saturating_sub(1),
            12 => {
                self.cells.fill([b' '; W]);
                (self.x, self.y) = (0, 0);
            }
            b' '..=b'~' => {
                if self.x == W {
                    self.newline();
                }
                self.cells[self.y][self.x] = byte;
                self.x += 1;
            }
            _ => {}
        }
    }

    /// Host adapter for an explicitly selected terminal stream.
    pub fn pump(&mut self, router: &mut Router, port: u32) -> bool {
        let Some((transfer, length, bytes)) = router.start_write(port) else {
            return false;
        };
        let source = (transfer.id, transfer.generation);
        if self.source != Some(source) {
            self.escape = Escape::Text;
            self.source = Some(source);
        }
        self.write(&bytes[..length]);
        router.complete(transfer, length, &[])
    }
}
