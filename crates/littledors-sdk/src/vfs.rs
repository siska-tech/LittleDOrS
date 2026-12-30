//! VFS protocol 1.0. All integers are little endian. Paths and names are UTF-8.

use crate::{Api, INVALID};

pub const VERSION: [u8; 2] = [1, 0];
pub const DISCOVER: u32 = 0x0007_0000;
pub const OPEN: u32 = DISCOVER + 1;
pub const CLOSE: u32 = DISCOVER + 2;
pub const READ: u32 = DISCOVER + 3;
pub const SEEK: u32 = DISCOVER + 4;
pub const STAT: u32 = DISCOVER + 5;
pub const READDIR: u32 = DISCOVER + 6;
pub const GETCWD: u32 = DISCOVER + 7;
pub const CHDIR: u32 = DISCOVER + 8;

pub const FILE: u8 = 1;
pub const DIRECTORY: u8 = 2;
pub const READ_ONLY: u8 = 1;
pub const STAT_BYTES: usize = 6;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileId(u64);

impl FileId {
    pub const fn from_token(token: u64) -> Self {
        Self(token)
    }

    pub const fn token(self) -> u64 {
        self.0
    }
}

pub struct Metadata {
    pub directory: bool,
    pub read_only: bool,
    pub size: u32,
}

pub struct Client<'a> {
    api: &'a Api,
    context: u32,
}

impl<'a> Client<'a> {
    /// # Safety
    /// The API and context must belong to the current module entry, and all
    /// buffers supplied to the client must be in the loaded module's memory.
    pub const unsafe fn new(api: &'a Api, context: u32) -> Self {
        Self { api, context }
    }

    fn call(&self, op: u32, input: &[u8], output: &mut [u8]) -> Result<usize, i32> {
        let result = unsafe {
            (self.api.dispatch)(
                self.context,
                op,
                input.as_ptr(),
                input.len() as u32,
                output.as_mut_ptr(),
                output.len() as u32,
            )
        };
        if result < 0 {
            return Err(result);
        }
        let count = result as usize;
        if count > output.len() {
            return Err(INVALID);
        }
        Ok(count)
    }

    pub fn discover(&self) -> Result<(), i32> {
        let mut version = [0; 2];
        if self.call(DISCOVER, &[], &mut version)? == version.len() && version == VERSION {
            Ok(())
        } else {
            Err(crate::UNSUPPORTED)
        }
    }

    pub fn open(&self, path: &str) -> Result<FileId, i32> {
        let mut bytes = [0; 8];
        if self.call(OPEN, path.as_bytes(), &mut bytes)? != bytes.len() {
            return Err(INVALID);
        }
        Ok(FileId(u64::from_le_bytes(bytes)))
    }

    pub fn close(&self, id: FileId) -> Result<(), i32> {
        self.call(CLOSE, &id.0.to_le_bytes(), &mut []).map(|_| ())
    }

    pub fn read(&self, id: FileId, output: &mut [u8]) -> Result<usize, i32> {
        self.call(READ, &id.0.to_le_bytes(), output)
    }

    pub fn seek(&self, id: FileId, offset: u32) -> Result<(), i32> {
        let mut request = [0; 12];
        request[..8].copy_from_slice(&id.0.to_le_bytes());
        request[8..].copy_from_slice(&offset.to_le_bytes());
        self.call(SEEK, &request, &mut []).map(|_| ())
    }

    pub fn stat(&self, path: &str) -> Result<Metadata, i32> {
        let mut bytes = [0; STAT_BYTES];
        if self.call(STAT, path.as_bytes(), &mut bytes)? != bytes.len()
            || !matches!(bytes[0], FILE | DIRECTORY)
        {
            return Err(INVALID);
        }
        Ok(Metadata {
            directory: bytes[0] == DIRECTORY,
            read_only: bytes[1] & READ_ONLY != 0,
            size: u32::from_le_bytes(bytes[2..].try_into().unwrap()),
        })
    }

    /// Returns one directory record per call. The request starts with a u32
    /// ordinal. The response is a STAT record followed by the UTF-8 name.
    /// Zero bytes denotes end of directory. An index is valid for one listing.
    pub fn read_dir<'o>(
        &self,
        path: &str,
        index: u32,
        output: &'o mut [u8],
    ) -> Result<Option<(bool, &'o str)>, i32> {
        let mut request = [0; 516];
        if path.len() > 512 {
            return Err(INVALID);
        }
        let end = 4 + path.len();
        let target = request.get_mut(4..end).ok_or(INVALID)?;
        target.copy_from_slice(path.as_bytes());
        request[..4].copy_from_slice(&index.to_le_bytes());
        let count = self.call(READDIR, &request[..end], output)?;
        if count == 0 {
            return Ok(None);
        }
        let name = output.get(STAT_BYTES..count).ok_or(INVALID)?;
        let name = core::str::from_utf8(name).map_err(|_| INVALID)?;
        Ok(Some((output[0] == DIRECTORY, name)))
    }

    pub fn cwd<'o>(&self, output: &'o mut [u8]) -> Result<&'o str, i32> {
        let length = self.call(GETCWD, &[], output)?;
        core::str::from_utf8(&output[..length]).map_err(|_| INVALID)
    }

    pub fn chdir(&self, path: &str) -> Result<(), i32> {
        self.call(CHDIR, path.as_bytes(), &mut []).map(|_| ())
    }

    pub fn discover_immutable(&self) -> Result<(), i32> {
        let mut bytes = [0; 4];
        if self.call(immutable::FEATURES, &[], &mut bytes) == Ok(bytes.len())
            && bytes == immutable::FEATURES_REPLY
        {
            Ok(())
        } else {
            Err(crate::UNSUPPORTED)
        }
    }

    pub fn map_immutable(&self, path: &str) -> Result<immutable::Mapping, i32> {
        let mut bytes = [0; immutable::MAPPING_BYTES];
        if self.call(immutable::MAP, path.as_bytes(), &mut bytes)? != bytes.len() {
            return Err(INVALID);
        }
        immutable::Mapping::decode(&bytes).ok_or(INVALID)
    }

    pub fn unmap_immutable(&self, mapping: immutable::Mapping) -> Result<(), i32> {
        if self.call(immutable::UNMAP, &mapping.lease, &mut [])? == 0 {
            Ok(())
        } else {
            Err(INVALID)
        }
    }
}

/// Opt-in VFS extension. A descriptor conveys an address, and a lease pins
/// the read-only extent until every user of that address has retired.
pub mod immutable {
    pub const FEATURES: u32 = super::v11::POLL + 1;
    pub const MAP: u32 = FEATURES + 1;
    pub const UNMAP: u32 = FEATURES + 2;
    pub const FEATURES_REPLY: [u8; 4] = [1, 0, 1, 0];
    pub const MAPPING_BYTES: usize = 32;

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct Mapping {
        pub address: u32,
        pub offset: u32,
        pub length: u32,
        pub alignment: u32,
        pub(crate) lease: [u8; 12],
    }

    impl Mapping {
        pub fn decode(bytes: &[u8; MAPPING_BYTES]) -> Option<Self> {
            if bytes[..4] != FEATURES_REPLY {
                return None;
            }
            let word = |start: usize| u32::from_le_bytes(bytes[start..start + 4].try_into().unwrap());
            let result = Self {
                address: word(4),
                offset: word(8),
                length: word(12),
                alignment: word(16),
                lease: bytes[20..].try_into().unwrap(),
            };
            (result.address != 0 && result.length != 0 && result.alignment.is_power_of_two()
                && result.address.is_multiple_of(result.alignment)
                && result.address.checked_add(result.length).is_some()
                && word(20) != 0 && word(24) != 0 && word(28) != 0).then_some(result)
        }
    }
}

/// VFS 1.1 (ADR 0009, owner decisions D1–D5, LFS-6). Appended after CHDIR;
/// every 1.0 operation, number, layout, DISCOVER answer (`[1, 0]`) and error
/// mapping is unchanged. A Core without 1.1 answers FEATURES with
/// `UNSUPPORTED`, which a 1.1 client reads as "read-only VFS 1.0".
pub mod v11 {
    /// No input. Output [`FEATURES_BYTES`]: version `[1, 1]`, u32 flags,
    /// u16 maximum path bytes, u16 maximum name bytes, u16 maximum WRITE
    /// payload bytes. Completes synchronously.
    pub const FEATURES: u32 = super::DISCOVER + 9;
    /// u32 [`OPEN_READ`]… flags + UTF-8 path. Output ≥ 8 bytes. Answers
    /// `CONTINUE` with a completion; POLL then yields the 8-byte file token.
    pub const OPEN_EX: u32 = super::DISCOVER + 10;
    /// 8-byte token + 1..=[`MAX_IO`] data bytes, written at the token's
    /// position. `CONTINUE`; POLL yields the byte count.
    pub const WRITE: u32 = super::DISCOVER + 11;
    /// 8-byte token + u32 new size. `CONTINUE`; POLL yields 0.
    pub const TRUNCATE: u32 = super::DISCOVER + 12;
    /// 8-byte token. `CONTINUE`; POLL yields 0 once durable.
    pub const SYNC: u32 = super::DISCOVER + 13;
    /// UTF-8 path. `CONTINUE`; POLL yields 0.
    pub const MKDIR: u32 = super::DISCOVER + 14;
    /// UTF-8 path of a file or an empty directory. `CONTINUE`; POLL yields 0.
    pub const REMOVE: u32 = super::DISCOVER + 15;
    /// u16 old-path length + old path + new path (UTF-8). Replaces an
    /// existing destination of the same kind (directories only if empty).
    /// `CONTINUE`; POLL yields 0.
    pub const RENAME: u32 = super::DISCOVER + 16;
    /// 8-byte completion. Answers `CONTINUE` while the operation runs, then
    /// its result exactly once (output as documented per operation).
    pub const POLL: u32 = super::DISCOVER + 17;

    pub const VERSION: [u8; 2] = [1, 1];
    pub const FEATURES_BYTES: usize = 12;
    pub const COMPLETION_BYTES: usize = 8;
    pub const MAX_IO: usize = 512;

    /// FEATURES flags.
    pub const WRITABLE_VOLUME: u32 = 1;
    pub const WRITE_GRANTED: u32 = 2;
    pub const ASYNC_COMPLETION: u32 = 4;
    pub const EMPTY_CREATE: u32 = 8;
    pub const SHARED_OPEN: u32 = 16;

    /// OPEN_EX flags.
    pub const OPEN_READ: u32 = 1;
    pub const OPEN_WRITE: u32 = 2;
    pub const OPEN_CREATE: u32 = 4;
    pub const OPEN_EXCLUSIVE: u32 = 8;
    pub const OPEN_TRUNCATE: u32 = 16;

    /// Appended result codes, returned only by 1.1 operations (POLL and the
    /// submitting call). Reserved ABI-wide: no other subprotocol reuses them.
    pub const EXISTS: i32 = -8;
    pub const NOT_EMPTY: i32 = -9;
    pub const NO_SPACE: i32 = -10;
    pub const TOO_LARGE: i32 = -11;
    pub const READ_ONLY: i32 = -12;
    pub const RECOVERY_PENDING: i32 = -13;
    pub const CORRUPT: i32 = -14;
    pub const STALE: i32 = -15;

    use super::{Client, FileId};
    use crate::{CONTINUE, INVALID, UNSUPPORTED};

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct Completion([u8; COMPLETION_BYTES]);

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct Features {
        pub flags: u32,
        pub max_path: u16,
        pub max_name: u16,
        pub max_io: u16,
    }

    /// The answer of a 1.1 call: finished, or running under a completion.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Started {
        Done(usize),
        Pending(Completion),
    }

    impl Client<'_> {
        fn raw(&self, op: u32, input: &[u8], output: &mut [u8]) -> i32 {
            unsafe {
                (self.api.dispatch)(
                    self.context,
                    op,
                    input.as_ptr(),
                    input.len() as u32,
                    output.as_mut_ptr(),
                    output.len() as u32,
                )
            }
        }

        fn start(&self, op: u32, input: &[u8]) -> Result<Started, i32> {
            let mut completion = [0; COMPLETION_BYTES];
            match self.raw(op, input, &mut completion) {
                CONTINUE => Ok(Started::Pending(Completion(completion))),
                result if result < 0 => Err(result),
                result => Ok(Started::Done(result as usize)),
            }
        }

        /// `Err(UNSUPPORTED)` on a VFS 1.0 Core.
        pub fn features(&self) -> Result<Features, i32> {
            let mut bytes = [0; FEATURES_BYTES];
            let count = self.raw(FEATURES, &[], &mut bytes);
            if count < 0 {
                return Err(count);
            }
            if count as usize != FEATURES_BYTES || bytes[..2] != VERSION {
                return Err(UNSUPPORTED);
            }
            let half = |at: usize| u16::from_le_bytes([bytes[at], bytes[at + 1]]);
            Ok(Features {
                flags: u32::from_le_bytes(bytes[2..6].try_into().unwrap()),
                max_path: half(6),
                max_name: half(8),
                max_io: half(10),
            })
        }

        pub fn open_ex(&self, path: &str, flags: u32) -> Result<Started, i32> {
            let mut request = [0; 4 + 512];
            let end = 4 + path.len();
            request
                .get_mut(4..end)
                .ok_or(INVALID)?
                .copy_from_slice(path.as_bytes());
            request[..4].copy_from_slice(&flags.to_le_bytes());
            self.start(OPEN_EX, &request[..end])
        }

        pub fn write(&self, id: FileId, data: &[u8]) -> Result<Started, i32> {
            let mut request = [0; 8 + MAX_IO];
            let end = 8 + data.len();
            request
                .get_mut(8..end)
                .ok_or(INVALID)?
                .copy_from_slice(data);
            request[..8].copy_from_slice(&id.token().to_le_bytes());
            self.start(WRITE, &request[..end])
        }

        pub fn truncate(&self, id: FileId, size: u32) -> Result<Started, i32> {
            let mut request = [0; 12];
            request[..8].copy_from_slice(&id.token().to_le_bytes());
            request[8..].copy_from_slice(&size.to_le_bytes());
            self.start(TRUNCATE, &request)
        }

        pub fn sync(&self, id: FileId) -> Result<Started, i32> {
            self.start(SYNC, &id.token().to_le_bytes())
        }

        pub fn mkdir(&self, path: &str) -> Result<Started, i32> {
            self.start(MKDIR, path.as_bytes())
        }

        pub fn remove(&self, path: &str) -> Result<Started, i32> {
            self.start(REMOVE, path.as_bytes())
        }

        pub fn rename(&self, old: &str, new: &str) -> Result<Started, i32> {
            let mut request = [0; 2 + 1024];
            let split = 2 + old.len();
            let end = split + new.len();
            let length = u16::try_from(old.len()).map_err(|_| INVALID)?;
            request
                .get_mut(2..split)
                .ok_or(INVALID)?
                .copy_from_slice(old.as_bytes());
            request
                .get_mut(split..end)
                .ok_or(INVALID)?
                .copy_from_slice(new.as_bytes());
            request[..2].copy_from_slice(&length.to_le_bytes());
            self.start(RENAME, &request[..end])
        }

        /// `Ok(None)` while the operation runs. Otherwise its result: the
        /// byte count or value, with output (an OPEN_EX token) in `output`.
        pub fn poll(
            &self,
            completion: Completion,
            output: &mut [u8],
        ) -> Result<Option<usize>, i32> {
            match self.raw(POLL, &completion.0, output) {
                CONTINUE => Ok(None),
                result if result < 0 => Err(result),
                result => Ok(Some(result as usize)),
            }
        }

        /// Decodes the token an OPEN_EX completion delivered.
        pub fn opened(output: &[u8]) -> Result<FileId, i32> {
            let bytes: [u8; 8] = output.get(..8).ok_or(INVALID)?.try_into().unwrap();
            Ok(FileId::from_token(u64::from_le_bytes(bytes)))
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        /// D4: appended after CHDIR, no gap, no reuse of 1.0 numbers.
        #[test]
        fn numbers_are_appended_and_frozen() {
            assert_eq!(super::super::CHDIR, 0x0007_0008);
            let ops = [
                FEATURES, OPEN_EX, WRITE, TRUNCATE, SYNC, MKDIR, REMOVE, RENAME, POLL,
            ];
            for (i, op) in ops.iter().enumerate() {
                assert_eq!(*op, 0x0007_0009 + i as u32);
            }
            let codes = [
                EXISTS,
                NOT_EMPTY,
                NO_SPACE,
                TOO_LARGE,
                READ_ONLY,
                RECOVERY_PENDING,
                CORRUPT,
                STALE,
            ];
            for (i, code) in codes.iter().enumerate() {
                assert_eq!(*code, -8 - i as i32);
            }
            assert!(codes.iter().all(|code| *code < crate::NOT_FOUND));
            // DISCOVER keeps answering 1.0 (D2).
            assert_eq!(super::super::VERSION, [1, 0]);
        }
    }
}
