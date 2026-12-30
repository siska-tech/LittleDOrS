//! Read-only LittleDOS wire adapter over a mounted LittleDOʳS VFS.

use crate::wire::{self, BODY_MAX, Command, Geometry};
use littledors_storage::{BLOCK_COUNT, BLOCK_SIZE, DirEntry, Error, FileType, Vfs, VfsError};
const PATH_BYTES: usize = 96;
const MAX_NAME: usize = 44;
const MAX_HASH: usize = 51_200;
const MAX_READ: usize = 50;
const NOENT: u8 = 4;
const CORRUPT: u8 = 8;
const BAD_HANDLE: u8 = 10;
const RANGE: u8 = 12;

#[derive(Clone, Copy)]
struct Open {
    path: [u8; PATH_BYTES],
    length: usize,
    size: u32,
    cursor: usize,
    generation: u8,
}

impl Open {
    fn new(path: &str, size: u32, generation: u8) -> Self {
        let mut data = Self {
            path: [0; PATH_BYTES],
            length: path.len(),
            size,
            cursor: 0,
            generation,
        };
        data.path[..path.len()].copy_from_slice(path.as_bytes());
        data
    }

    fn path(&self) -> &str {
        core::str::from_utf8(&self.path[..self.length]).expect("validated XLINK path")
    }
}

pub struct Handles {
    entries: [Option<Open>; 3],
    next: [u8; 3],
}

impl Default for Handles {
    fn default() -> Self {
        Self::new()
    }
}

impl Handles {
    pub const fn new() -> Self {
        Self {
            entries: [None; 3],
            next: [1; 3],
        }
    }

    fn open(&mut self, path: &str, size: u32, directory: bool) -> Result<u8, u8> {
        let pool = if directory { 2..3 } else { 0..2 };
        let slot = pool
            .into_iter()
            .find(|&slot| self.entries[slot].is_none() && self.next[slot] <= 63)
            .ok_or(wire::BUSY)?;
        let generation = self.next[slot];
        self.next[slot] += 1;
        self.entries[slot] = Some(Open::new(path, size, generation));
        Ok(((slot as u8) << 6) | generation)
    }

    fn index(&self, token: u8, directory: bool) -> Result<usize, u8> {
        let slot = usize::from(token >> 6);
        if let Some(entry) = self.entries.get(slot).and_then(Option::as_ref)
            && (slot == 2) == directory
            && token & 63 == entry.generation
        {
            return Ok(slot);
        }
        Err(BAD_HANDLE)
    }
}

pub struct Backend<'h, 'm, 'a> {
    pub vfs: &'m mut Vfs<'a>,
    pub handles: &'h mut Handles,
}

impl wire::Backend for Backend<'_, '_, '_> {
    fn geometry(&mut self) -> Result<Option<Geometry>, u8> {
        let used = match self.vfs.used_blocks() {
            Ok(used) => used,
            // LFS-6: the LITTLEFS.XSV root does not count blocks. The session
            // opens without the geometry capability; reads are unchanged.
            Err(VfsError::Filesystem(Error::Unsupported)) => return Ok(None),
            Err(error) => return Err(status(error)),
        };
        Ok(Some(Geometry {
            block_size: BLOCK_SIZE as u16,
            total: BLOCK_COUNT as u16,
            used: used as u16,
        }))
    }

    fn reset_handles(&mut self) {
        *self.handles = Handles::new();
    }

    fn execute(&mut self, command: Command<'_>, output: &mut [u8; BODY_MAX]) -> Result<usize, u8> {
        match command {
            Command::Open { flags, path } => {
                if flags != 0 {
                    return Err(wire::READ_ONLY);
                }
                let path = path_argument(path)?;
                let (kind, size) = stat(self.vfs, path)?;
                if kind != 1 {
                    return Err(wire::INVALID);
                }
                output[0] = self.handles.open(path, size, false)?;
                Ok(1)
            }
            Command::Close(handle) | Command::CloseDir(handle) => {
                let slot = self
                    .handles
                    .index(handle, matches!(command, Command::CloseDir(_)))?;
                self.handles.entries[slot] = None;
                Ok(0)
            }
            Command::Read {
                handle,
                offset,
                count,
            } => {
                if usize::from(count) > MAX_READ {
                    return Err(wire::INVALID);
                }
                let index = self.handles.index(handle, false)?;
                let entry = self.handles.entries[index].unwrap();
                if offset > entry.size {
                    return Err(RANGE);
                }
                let count = usize::from(count).min((entry.size - offset) as usize);
                let mut actual = 0;
                if count > 0 {
                    actual = read(
                        self.vfs,
                        entry.path(),
                        offset as usize,
                        &mut output[1..1 + count],
                    )?;
                }
                output[0] = actual as u8;
                Ok(actual + 1)
            }
            Command::Seek { handle, offset } => {
                let index = self.handles.index(handle, false)?;
                if offset > self.handles.entries[index].unwrap().size {
                    return Err(RANGE);
                }
                output[..4].copy_from_slice(&offset.to_le_bytes());
                Ok(4)
            }
            Command::Stat(path) => {
                let (kind, size) = stat(self.vfs, path_argument(path)?)?;
                output[0] = kind;
                output[1..5].copy_from_slice(&size.to_le_bytes());
                Ok(5)
            }
            Command::OpenDir(path) => {
                let path = path_argument(path)?;
                if stat(self.vfs, path)?.0 != 2 {
                    return Err(wire::INVALID);
                }
                output[0] = self.handles.open(path, 0, true)?;
                Ok(1)
            }
            Command::ReadDir(handle) => {
                let index = self.handles.index(handle, true)?;
                let entry = self.handles.entries[index].as_mut().unwrap();
                directory(self.vfs, entry, output)
            }
            Command::Hash(path) => {
                let path = path_argument(path)?;
                let (kind, size) = stat(self.vfs, path)?;
                if kind != 1 {
                    return Err(wire::INVALID);
                }
                if size as usize > MAX_HASH {
                    return Err(RANGE);
                }
                let mut crc = 0xffff;
                let mut buffer = [0; 256];
                let mut remaining = size as usize;
                while remaining != 0 {
                    let limit = buffer.len().min(remaining);
                    let offset = size as usize - remaining;
                    let count = read(self.vfs, path, offset, &mut buffer[..limit])?;
                    if count == 0 {
                        return Err(wire::IO);
                    }
                    for &byte in &buffer[..count] {
                        crc ^= u16::from(byte) << 8;
                        for _ in 0..8 {
                            crc = (crc << 1) ^ if crc & 0x8000 != 0 { 0x1021 } else { 0 };
                        }
                    }
                    remaining -= count;
                }
                output[..4].copy_from_slice(&size.to_le_bytes());
                output[4..6].copy_from_slice(&crc.to_le_bytes());
                Ok(6)
            }
        }
    }
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_NAME
        && !matches!(name, "." | "..")
        && name
            .bytes()
            .all(|byte| (0x21..=0x7e).contains(&byte) && !matches!(byte, b'/' | b'\\'))
}

fn path_argument(bytes: &[u8]) -> Result<&str, u8> {
    let path = core::str::from_utf8(bytes).map_err(|_| wire::INVALID)?;
    if path == "/"
        || (bytes.len() <= PATH_BYTES
            && path
                .strip_prefix('/')
                .is_some_and(|rest| rest.split('/').all(valid_name)))
    {
        return Ok(path);
    }
    Err(wire::INVALID)
}

fn physical_slot(slot: u8, name: bool) -> [u8; 11] {
    let mut path = *b"/system.img";
    if slot != b'0' {
        path = *b"/slot0.img\0";
        path[5] = slot;
    }
    if name {
        let start = if slot == b'0' { 8 } else { 7 };
        path[start..start + 3].copy_from_slice(b"nam");
    }
    path
}

fn slot_path(bytes: &[u8]) -> &str {
    core::str::from_utf8(bytes.strip_suffix(&[0]).unwrap_or(bytes)).unwrap()
}

fn mapped<T>(
    vfs: &mut Vfs<'_>,
    path: &str,
    f: impl FnOnce(&mut Vfs<'_>, &str) -> Result<T, u8>,
) -> Result<T, u8> {
    if let Some(suffix) = path.strip_prefix("/slots/") {
        let [slot @ b'0'..=b'7', b'.', extension @ ..] = suffix.as_bytes() else {
            return Err(NOENT);
        };
        let name = match extension {
            b"img" => false,
            b"nam" => true,
            _ => return Err(NOENT),
        };
        let image = physical_slot(*slot, false);
        if name && vfs.stat(slot_path(&image)).map_err(status)?.ty != FileType::File {
            return Err(NOENT);
        }
        let physical = physical_slot(*slot, name);
        let path = slot_path(&physical);
        if vfs.stat(path).map_err(status)?.ty != FileType::File {
            return Err(NOENT);
        }
        return f(vfs, path);
    }
    f(vfs, path)
}

fn stat(vfs: &mut Vfs<'_>, path: &str) -> Result<(u8, u32), u8> {
    if matches!(path, "/" | "/slots") {
        return Ok((2, 0));
    }
    mapped(vfs, path, |vfs, physical| {
        let entry = vfs.stat(physical).map_err(status)?;
        Ok(entry_meta(&entry))
    })
}

fn entry_meta(entry: &DirEntry) -> (u8, u32) {
    match entry.ty {
        FileType::File => (1, entry.size),
        FileType::Dir => (2, 0),
    }
}

fn read(vfs: &mut Vfs<'_>, path: &str, offset: usize, output: &mut [u8]) -> Result<usize, u8> {
    mapped(vfs, path, |vfs, physical| {
        vfs.read_at(physical, offset, output).map_err(status)
    })
}

fn directory(
    vfs: &mut Vfs<'_>,
    entry: &mut Open,
    output: &mut [u8; BODY_MAX],
) -> Result<usize, u8> {
    let path = entry.path();
    if path == "/slots" {
        for index in entry.cursor..16 {
            let name = index % 2 != 0;
            let slot = b'0' + (index / 2) as u8;
            let logical = [
                b'/',
                b's',
                b'l',
                b'o',
                b't',
                b's',
                b'/',
                slot,
                b'.',
                if name { b'n' } else { b'i' },
                if name { b'a' } else { b'm' },
                if name { b'm' } else { b'g' },
            ];
            let logical = slot_path(&logical);
            match stat(vfs, logical) {
                Ok((kind, size)) => {
                    entry.cursor = index + 1;
                    return Ok(dir_reply(output, kind, size, &logical[7..]));
                }
                Err(NOENT) => (),
                Err(error) => return Err(error),
            }
        }
    } else {
        let root = path == "/";
        if root && entry.cursor == 0 {
            entry.cursor += 1;
            return Ok(dir_reply(output, 2, 0, "slots"));
        }
        let mut index = usize::from(root);
        let mut length = None;
        vfs.read_dir(path, |item| {
            if let Ok(name) = core::str::from_utf8(item.name.as_bytes())
                && valid_name(name)
                && !(root && name == "slots")
            {
                if index == entry.cursor {
                    let (kind, size) = entry_meta(&item);
                    length = Some(dir_reply(output, kind, size, name));
                }
                index += 1;
            }
        })
        .map_err(status)?;
        if let Some(length) = length {
            entry.cursor += 1;
            return Ok(length);
        }
    }
    output[..6].fill(0);
    Ok(6)
}

fn dir_reply(output: &mut [u8; BODY_MAX], kind: u8, size: u32, name: &str) -> usize {
    output[0] = kind;
    output[1..5].copy_from_slice(&size.to_le_bytes());
    output[5] = name.len() as u8;
    output[6..6 + name.len()].copy_from_slice(name.as_bytes());
    6 + name.len()
}

fn status(error: VfsError) -> u8 {
    match error {
        VfsError::Filesystem(Error::NotFound) => NOENT,
        VfsError::Filesystem(Error::Io) => wire::IO,
        VfsError::Filesystem(
            Error::InvalidPath | Error::NameTooLong | Error::IsDir | Error::NotDir,
        ) => wire::INVALID,
        VfsError::Filesystem(Error::OutOfBounds) => RANGE,
        VfsError::InvalidHandle => BAD_HANDLE,
        VfsError::TooManyOpenFiles | VfsError::Busy => wire::BUSY,
        _ => CORRUPT,
    }
}
