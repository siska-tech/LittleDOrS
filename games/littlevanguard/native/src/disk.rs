//! A two-slot journal avoids relying on replace-rename support of FAT.
use crate::Host;
use littledors_sdk::{
    IO,
    vfs::{Client, FileId, v11 as wire},
};
use littlevanguard::Save;

const CARD: [&str; 2] = ["/sd/data/LVA.SAV", "/sd/data/LVB.SAV"];
const INTERNAL: [&str; 2] = ["/LVA.SAV", "/LVB.SAV"];
const WRITE_FLAGS: u32 = wire::OPEN_WRITE | wire::OPEN_CREATE | wire::OPEN_TRUNCATE;

#[derive(Clone, Copy)]
enum Phase {
    Idle,
    Open,
    Write,
    Sync,
}

pub struct Journal {
    paths: [&'static str; 2],
    slot: usize,
    saved: Save,
    record: [u8; 16],
    cursor: usize,
    phase: Phase,
    file: Option<FileId>,
    pending: Option<wire::Completion>,
    allowed: bool,
}

impl Journal {
    pub const fn new() -> Self {
        Self {
            paths: CARD,
            slot: 0,
            saved: Save::EMPTY,
            record: [0; 16],
            cursor: 0,
            phase: Phase::Idle,
            file: None,
            pending: None,
            allowed: false,
        }
    }

    pub fn read(&mut self, host: &Host<'_>) -> Save {
        let client = host.vfs();
        self.paths = if client.stat("/").is_ok_and(|meta| !meta.read_only) {
            INTERNAL
        } else {
            CARD
        };
        let flags = wire::WRITABLE_VOLUME | wire::WRITE_GRANTED;
        self.allowed = client
            .features()
            .is_ok_and(|caps| caps.flags & flags == flags)
            && (self.paths == INTERNAL
                || client
                    .stat("/sd/data")
                    .is_ok_and(|meta| meta.directory && !meta.read_only));
        let a = record(&client, self.paths[0]);
        let b = record(&client, self.paths[1]);
        (self.slot, self.saved) = match (a, b) {
            (Some(old), Some(new)) if newer(new.generation, old.generation) => (1, new),
            (Some(old), _) => (0, old),
            (None, Some(new)) => (1, new),
            (None, None) => (1, Save::EMPTY),
        };
        self.saved
    }

    pub fn begin(&mut self, save: Save) {
        if self.allowed && save != self.saved {
            self.record = save.encode();
            self.cursor = 0;
            self.phase = Phase::Open;
        }
    }

    pub fn step(&mut self, host: &Host<'_>) -> Result<bool, i32> {
        let client = host.vfs();
        let mut output = [0; 8];
        let count = if let Some(ticket) = self.pending {
            let Some(count) = client.poll(ticket, &mut output)? else {
                return Ok(false);
            };
            self.pending = None;
            count
        } else {
            let started = match self.phase {
                Phase::Idle => return Ok(true),
                Phase::Open => client.open_ex(self.paths[self.slot ^ 1], WRITE_FLAGS),
                Phase::Write => client.write(self.file.ok_or(IO)?, &self.record[self.cursor..]),
                Phase::Sync => client.sync(self.file.ok_or(IO)?),
            }?;
            match started {
                wire::Started::Pending(ticket) => {
                    self.pending = Some(ticket);
                    return Ok(false);
                }
                // The public 1.1 Rust start helper copies a completion, not a
                // file token. OPEN_EX is asynchronous on the supported profile.
                wire::Started::Done(_) if matches!(self.phase, Phase::Open) => return Err(IO),
                wire::Started::Done(count) => count,
            }
        };

        self.phase = match self.phase {
            Phase::Idle => return Ok(true),
            Phase::Open => {
                if count != output.len() {
                    return Err(IO);
                }
                self.file = Some(Client::opened(&output)?);
                Phase::Write
            }
            Phase::Write => {
                if count == 0 || count > self.record.len() - self.cursor {
                    return Err(IO);
                }
                self.cursor += count;
                if self.cursor == self.record.len() {
                    Phase::Sync
                } else {
                    Phase::Write
                }
            }
            Phase::Sync => {
                client.close(self.file.take().ok_or(IO)?)?;
                self.slot ^= 1;
                Phase::Idle
            }
        };
        Ok(matches!(self.phase, Phase::Idle))
    }

    pub fn close(&mut self, host: &Host<'_>) {
        if let Some(file) = self.file.take() {
            let _ = host.vfs().close(file);
        }
    }
}

fn newer(a: u16, b: u16) -> bool {
    let difference = a.wrapping_sub(b);
    difference != 0 && difference < 32768
}

fn record(client: &Client<'_>, path: &str) -> Option<Save> {
    let id = client.open(path).ok()?;
    let mut bytes = [0; 17];
    let mut length = 0;
    let result = loop {
        match client.read(id, &mut bytes[length..]) {
            Ok(0) => break Save::decode(&bytes[..length]),
            Ok(count) if count < bytes.len() - length => length += count,
            _ => break None,
        }
    };
    let _ = client.close(id);
    result
}
