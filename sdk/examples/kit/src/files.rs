// SPDX-License-Identifier: Apache-2.0
//! Small files in `/sd/data`, the only folder that applications may write to.
//!
//! Writing takes time, so it is spread over many steps: call [`Files::save`]
//! once and look at [`Files::state`] later. The new content first goes to
//! `NAME~`. Only when that file is complete and closed does it take the place
//! of the old one, so one complete version always has a name. [`load`] looks
//! at both. Put a checksum in files that matter: the first save of all may be
//! cut off.
//!
//! This does not make it safe to switch the device off, or to take the card
//! out, while a file is being written.
use crate::Host;
use littledors_sdk::vfs::{self, v11};
use littledors_sdk::{BUSY, INVALID, IO, NOT_FOUND};

pub const DIR: &str = "/sd/data";
/// The largest file that [`Files::save`] takes.
pub const MAX: usize = 1024;
const NAME: usize = 32;
/// Another program may use the card for a moment: try again this long.
const PATIENCE_US: u64 = 3_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Save {
    Idle,
    Running,
    Done,
    Failed(i32),
}

#[derive(Clone, Copy, PartialEq)]
enum Stage {
    None,
    Folder,
    DropTemp,
    Open,
    Write,
    Sync,
    DropOld,
    Rename,
}

pub struct Files {
    stage: Stage,
    /// The answer of the last save: 0 none yet, 1 done, negative an error.
    /// (Not an `Option`: a start value that is not all zeros would put the
    /// whole state, with the picture, into the application file.)
    result: i32,
    data: [u8; MAX],
    len: usize,
    sent: usize,
    name: [u8; NAME],
    name_len: usize,
    file: Option<vfs::FileId>,
    running: Option<v11::Completion>,
    waiting_since: Option<u64>,
}

fn client<'a>(host: &Host<'a>) -> vfs::Client<'a> {
    // SAFETY: the table and owner of the running call.
    unsafe { vfs::Client::new(host.api, host.owner) }
}

/// `/sd/data/NAME`, or `/sd/data/NAME~`.
struct Path([u8; DIR.len() + 2 + NAME], usize);

impl Path {
    fn new(name: &[u8], temporary: bool) -> Self {
        let mut path = Self([0; DIR.len() + 2 + NAME], 0);
        path.add(DIR.as_bytes()).add(b"/").add(name);
        if temporary {
            path.add(b"~");
        }
        path
    }
    fn add(&mut self, part: &[u8]) -> &mut Self {
        self.0[self.1..self.1 + part.len()].copy_from_slice(part);
        self.1 += part.len();
        self
    }
    fn get(&self) -> &str {
        core::str::from_utf8(&self.0[..self.1]).unwrap_or("")
    }
}

fn valid(name: &str) -> bool {
    !name.is_empty() && name.len() <= NAME && name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}

pub(crate) fn load(host: &Host<'_>, name: &str, into: &mut [u8]) -> Result<usize, i32> {
    if !valid(name) {
        return Err(INVALID);
    }
    let vfs = client(host);
    let file = match vfs.open(Path::new(name.as_bytes(), false).get()) {
        Err(NOT_FOUND) => vfs.open(Path::new(name.as_bytes(), true).get())?,
        other => other?,
    };
    let mut length = 0;
    let result = loop {
        let end = into.len().min(length + 512);
        match vfs.read(file, &mut into[length..end]) {
            Ok(0) => break Ok(length),
            Ok(n) => length += n,
            Err(error) => break Err(error),
        }
        if length == into.len() {
            break Ok(length);
        }
    };
    vfs.close(file)?;
    result
}

impl Files {
    pub(crate) const fn new() -> Self {
        Self {
            stage: Stage::None,
            result: 0,
            data: [0; MAX],
            len: 0,
            sent: 0,
            name: [0; NAME],
            name_len: 0,
            file: None,
            running: None,
            waiting_since: None,
        }
    }

    pub fn state(&self) -> Save {
        match (self.stage, self.result) {
            (Stage::None, 0) => Save::Idle,
            (Stage::None, 1) => Save::Done,
            (Stage::None, error) => Save::Failed(error),
            _ => Save::Running,
        }
    }

    pub(crate) fn busy(&self) -> bool {
        self.stage != Stage::None
    }

    /// Begin to write `data` to `/sd/data/NAME`. `false` when another file is
    /// still being written, or the name or the length will not do.
    pub fn save(&mut self, name: &str, data: &[u8]) -> bool {
        if self.busy() || !valid(name) || data.len() > MAX {
            return false;
        }
        self.name[..name.len()].copy_from_slice(name.as_bytes());
        self.name_len = name.len();
        self.data[..data.len()].copy_from_slice(data);
        (self.len, self.sent) = (data.len(), 0);
        (self.stage, self.result, self.waiting_since) = (Stage::Folder, 0, None);
        true
    }

    pub(crate) fn close(&mut self, host: &Host<'_>) {
        if let Some(file) = self.file.take() {
            let _ = client(host).close(file);
        }
        self.running = None;
        self.stage = Stage::None;
    }

    /// One request, or one look at a running request.
    pub(crate) fn step(&mut self, host: &Host<'_>, now_us: u64) {
        if self.stage == Stage::None {
            return;
        }
        let mut token = [0; 8];
        let answer = match self.running {
            Some(completion) => match client(host).poll(completion, &mut token) {
                Ok(None) => return,
                Ok(Some(n)) => Ok(n),
                Err(error) => Err(error),
            },
            None => match self.request(host) {
                Ok(v11::Started::Pending(completion)) => {
                    self.running = Some(completion);
                    return;
                }
                Ok(v11::Started::Done(n)) => Ok(n),
                Err(error) => Err(error),
            },
        };
        self.running = None;
        if answer == Err(BUSY) && now_us - *self.waiting_since.get_or_insert(now_us) < PATIENCE_US {
            return;
        }
        self.waiting_since = None;
        if let Err(error) = self.advance(host, answer, &token) {
            self.close(host);
            self.result = error;
        }
    }

    fn request(&self, host: &Host<'_>) -> Result<v11::Started, i32> {
        let vfs = client(host);
        let name = &self.name[..self.name_len];
        let (path, temp) = (Path::new(name, false), Path::new(name, true));
        match self.stage {
            Stage::Folder => match vfs.stat(DIR) {
                Ok(_) => Ok(v11::Started::Done(0)),
                Err(NOT_FOUND) => vfs.mkdir(DIR),
                Err(error) => Err(error),
            },
            Stage::DropTemp => vfs.remove(temp.get()),
            Stage::Open => vfs.open_ex(temp.get(), v11::OPEN_WRITE | v11::OPEN_CREATE | v11::OPEN_EXCLUSIVE),
            Stage::Write => {
                let end = self.len.min(self.sent + v11::MAX_IO);
                vfs.write(self.file.ok_or(IO)?, &self.data[self.sent..end])
            }
            Stage::Sync => vfs.sync(self.file.ok_or(IO)?),
            Stage::DropOld => vfs.remove(path.get()),
            Stage::Rename => vfs.rename(temp.get(), path.get()),
            Stage::None => Err(INVALID),
        }
    }

    fn advance(&mut self, host: &Host<'_>, answer: Result<usize, i32>, token: &[u8]) -> Result<(), i32> {
        self.stage = match self.stage {
            Stage::Folder => match answer {
                Ok(_) | Err(v11::EXISTS) => Stage::DropTemp,
                Err(error) => return Err(error),
            },
            // No such file: nothing to remove.
            Stage::DropTemp if answer == Err(NOT_FOUND) => Stage::Open,
            Stage::DropOld if answer == Err(NOT_FOUND) => Stage::Rename,
            Stage::DropTemp => answer.map(|_| Stage::Open)?,
            Stage::DropOld => answer.map(|_| Stage::Rename)?,
            Stage::Open => {
                answer?;
                self.file = Some(vfs::Client::opened(token)?);
                if self.len == 0 { Stage::Sync } else { Stage::Write }
            }
            Stage::Write => {
                self.sent += answer?;
                if self.sent < self.len { Stage::Write } else { Stage::Sync }
            }
            Stage::Sync => {
                answer?;
                client(host).close(self.file.take().ok_or(IO)?)?;
                Stage::DropOld
            }
            Stage::Rename => {
                answer?;
                self.result = 1;
                Stage::None
            }
            Stage::None => Stage::None,
        };
        Ok(())
    }
}
