//! Audio 1.0 queue maintenance and optional asset storage. The musical clock,
//! effects, speech priority and decompression live in the shared mixer.
use crate::{Host, word};
use littledors_sdk::{
    BUSY, IO, audio as wire,
    vfs::{Client, FileId, immutable::Mapping},
};
use littlevanguard::audio::{BANK_MAX_BYTES, DIRECTORY_BYTES, Mixer, RATE, STREAM_BYTES};

const ASSET: &str = "/assets/LVAUDIO.PAK";
const CARD: &str = "/sd/assets/LVAUDIO.PAK";
const BLOCK: usize = 128;
const LEAD: u32 = 1280;
const SERVICE_US: u64 = 2_000;
const _: () = assert!(BLOCK * 2 <= wire::MAX_WRITE);

struct AssetFile {
    id: FileId,
    position: u32,
}

struct Output {
    session: u32,
    target: u32,
    next: u64,
    playing: bool,
    samples: [i16; BLOCK],
    pending: usize,
    packet: [u8; wire::HEADER + BLOCK * 2],
    last_fill: Option<u64>,
}

pub struct Sound {
    mixer: Mixer,
    output: Output,
    mapping: Option<Mapping>,
    file: Option<AssetFile>,
    source: [u8; STREAM_BYTES],
    first_channel: usize,
    pub underruns: u32,
    pub refill_gap_max: u32,
    pub reads: u32,
}

impl Sound {
    pub const fn new() -> Self {
        Self {
            mixer: Mixer::new(),
            output: Output {
                session: 0,
                target: 0,
                next: 0,
                playing: false,
                samples: [0; BLOCK],
                pending: 0,
                packet: [0; wire::HEADER + BLOCK * 2],
                last_fill: None,
            },
            mapping: None,
            file: None,
            source: [0; STREAM_BYTES],
            first_channel: 0,
            underruns: 0,
            refill_gap_max: 0,
            reads: 0,
        }
    }

    pub fn open_assets(&mut self, host: &Host<'_>) {
        let vfs = host.vfs();
        // The normal distribution runs from SD. An SDK image with a smaller
        // leased Flash bank can use the immutable path without SD transfer.
        if self.open_file(&vfs, CARD) {
            return;
        }
        if let Ok(mapping) = vfs.map_immutable(ASSET) {
            let length = mapping.length as usize;
            if length <= BANK_MAX_BYTES {
                // VFS MAP validates and pins an immutable byte range. Only the
                // mixer reads it, and release_assets clears every such borrow
                // before returning the mapping lease.
                let bytes =
                    unsafe { core::slice::from_raw_parts(mapping.address as *const u8, length) };
                if self.mixer.set_bank(bytes) {
                    self.mapping = Some(mapping);
                    return;
                }
            }
            let _ = vfs.unmap_immutable(mapping);
        }
        let _ = self.open_file(&vfs, ASSET);
    }

    fn open_file(&mut self, vfs: &Client<'_>, path: &str) -> bool {
        let Ok(metadata) = vfs.stat(path) else {
            return false;
        };
        let bytes = metadata.size as usize;
        if metadata.directory || !(DIRECTORY_BYTES..=BANK_MAX_BYTES).contains(&bytes) {
            return false;
        }
        let Ok(id) = vfs.open(path) else { return false };
        let mut directory = [0; DIRECTORY_BYTES];
        let opened = self.reads(vfs, id, &mut directory).is_ok()
            && self.mixer.set_directory(&directory, bytes);
        if opened {
            self.file = Some(AssetFile {
                id,
                position: DIRECTORY_BYTES as u32,
            });
        } else {
            let _ = vfs.close(id);
        }
        opened
    }

    fn reads(&mut self, vfs: &Client<'_>, id: FileId, out: &mut [u8]) -> Result<(), i32> {
        read_exact(vfs, id, out, &mut self.reads)
    }

    pub fn acquire(&mut self, host: &Host<'_>) {
        let result = (|| {
            let caps = wire::Caps::decode(&command(host, wire::QUERY, 0, 0, 0)?)?;
            caps.check(RATE, 1, wire::SOURCE_PCM)?;
            if caps.ring_frames < BLOCK as u32 {
                return Err(IO);
            }
            let token = word(&command(host, wire::ACQUIRE, 0, RATE, 1)?, 4);
            if token == 0 {
                return Err(IO);
            }
            self.output.session = token;
            self.output.target = caps.ring_frames.min(LEAD);
            Ok(())
        })();
        if result.is_err() {
            self.release(host);
            host.log(b"LV: audio output unavailable\r\n");
        }
    }

    pub fn scene(&mut self, scene: u8) {
        self.mixer.scene(scene);
    }

    pub fn cue(&mut self, events: u32) {
        self.mixer.cue(events);
    }

    pub fn service(&mut self, host: &Host<'_>, now: u64) {
        if self.output.session == 0 || now < self.output.next {
            return;
        }
        self.output.next = now + SERVICE_US;
        if !self.output.playing {
            self.prefetch(host);
        }
        if let Err(error) = self.fill(host) {
            if error != BUSY {
                self.release(host);
                host.log(b"LV: audio stopped after an output fault\r\n");
            }
            return;
        }
        self.prefetch(host);
    }

    fn prefetch(&mut self, host: &Host<'_>) {
        let Some(file) = &mut self.file else { return };
        let channels = [self.first_channel, self.first_channel ^ 1];
        for channel in channels {
            let Some((offset, count)) = self.mixer.request(channel) else {
                continue;
            };
            let vfs = host.vfs();
            let valid = count > 0 && count <= self.source.len();
            let loaded = valid
                && (file.position == offset || vfs.seek(file.id, offset).is_ok())
                && read_exact(&vfs, file.id, &mut self.source[..count], &mut self.reads).is_ok();
            if loaded && self.mixer.supply(channel, offset, &self.source[..count]) {
                file.position = offset + count as u32;
                self.first_channel = channel ^ 1;
            } else {
                self.release_assets(host);
                host.log(b"LV: audio assets unreadable; continuing with effects\r\n");
            }
            return;
        }
    }

    fn fill(&mut self, host: &Host<'_>) -> Result<(), i32> {
        let stream = &mut self.output;
        let session = stream.session;
        let status = wire::Status::decode(&command(host, wire::STATUS, session, 0, 0)?);
        self.underruns = status.underruns;
        if matches!(status.state, wire::STATE_FAULTED | wire::STATE_NONE) {
            return Err(IO);
        }
        let mut room = status.free.min(stream.target.saturating_sub(status.queued));
        for _ in 0..LEAD.div_ceil(BLOCK as u32) {
            if room < BLOCK as u32 && (stream.pending == 0 || room == 0) {
                break;
            }
            if stream.pending == 0 {
                self.mixer.render(&mut stream.samples);
                stream.pending = BLOCK;
            }
            let offered = stream.pending.min(room as usize);
            stream.packet[..wire::HEADER].copy_from_slice(&wire::header(
                wire::WRITE,
                session,
                0,
                0,
            ));
            let bytes = &mut stream.packet[wire::HEADER..wire::HEADER + offered * 2];
            let start = BLOCK - stream.pending;
            for (target, sample) in bytes.chunks_exact_mut(2).zip(&stream.samples[start..]) {
                target.copy_from_slice(&sample.to_le_bytes());
            }
            let accepted = word(
                &call(host, &stream.packet[..wire::HEADER + offered * 2])?,
                4,
            );
            if accepted > offered as u32 {
                return Err(IO);
            }
            if accepted == 0 {
                break;
            }
            stream.pending -= accepted as usize;
            room -= accepted;
            let refilled = host.now()?;
            if let Some(last) = stream.last_fill.replace(refilled) {
                let gap = refilled.saturating_sub(last).min(u64::from(u32::MAX)) as u32;
                self.refill_gap_max = self.refill_gap_max.max(gap);
            }
        }
        if !stream.playing && (status.queued > 0 || stream.last_fill.is_some()) {
            command(host, wire::START, session, 0, 0)?;
            stream.playing = true;
        }
        Ok(())
    }

    fn release_assets(&mut self, host: &Host<'_>) {
        self.mixer.clear_bank();
        let vfs = host.vfs();
        if let Some(file) = self.file.take() {
            let _ = vfs.close(file.id);
        }
        if let Some(mapping) = self.mapping.take() {
            let _ = vfs.unmap_immutable(mapping);
        }
    }

    pub fn release(&mut self, host: &Host<'_>) {
        if self.output.session != 0 {
            let session = self.output.session;
            let _ = command(host, wire::RELEASE, session, 0, 0);
            self.output.session = 0;
        }
        self.release_assets(host);
    }
}

fn read_exact(
    vfs: &Client<'_>,
    id: FileId,
    mut out: &mut [u8],
    reads: &mut u32,
) -> Result<(), i32> {
    while !out.is_empty() {
        let count = vfs.read(id, out)?;
        *reads = reads.saturating_add(1);
        if count == 0 || count > out.len() {
            return Err(IO);
        }
        out = &mut out[count..];
    }
    Ok(())
}

fn command(
    host: &Host<'_>,
    op: u8,
    token: u32,
    a: u32,
    b: u32,
) -> Result<[u8; wire::RESPONSE], i32> {
    call(host, &wire::header(op, token, a, b))
}

fn call(host: &Host<'_>, request: &[u8]) -> Result<[u8; wire::RESPONSE], i32> {
    let response: [u8; wire::RESPONSE] = host.exchange(wire::DISPATCH, request)?;
    if response[..3] == request[..3] {
        Ok(response)
    } else {
        Err(IO)
    }
}
