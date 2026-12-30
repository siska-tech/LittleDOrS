use alloc::vec::Vec;
use littlefs_rust::{FileOptions, FilesystemMut};

use crate::vfs::Path;

use crate::{
    BLOCK_COUNT, BLOCK_SIZE, DirEntry, Error, FileType, Filesystem, IMAGE_SIZE, VirtualFlash,
    legacy_options,
};

/// Writable LittleFS v2.1 on a disposable, host-only NOR image.
///
/// Errors from the writer may occur after pages were programmed. Discard or
/// remount the working copy after a fault. Keep the caller's original bytes
/// until the new, synchronized image is ready to publish.
pub struct WritableVolume {
    fs: FilesystemMut<VirtualFlash>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FreeSpace {
    pub used_blocks: usize,
    pub free_blocks: usize,
    /// Physical bytes in unallocated blocks. File data also needs metadata.
    pub unallocated_bytes: usize,
}

impl WritableVolume {
    pub fn mount(image: &[u8]) -> Result<Self, Error> {
        Self::mount_flash(VirtualFlash::from_image(image)?)
    }

    /// Explicitly formats a new, erased virtual image.
    pub fn format() -> Result<Self, Error> {
        let mut flash = VirtualFlash::erased()?;
        Filesystem::format_device_with_options(&mut flash, legacy_options())?;
        Self::mount_flash(flash)
    }

    pub fn mount_flash(flash: VirtualFlash) -> Result<Self, Error> {
        let fs = Filesystem::mount_device_mut_with_options(flash, legacy_options())?;
        if fs.info().block_count as usize != BLOCK_COUNT {
            return Err(Error::InvalidConfig);
        }
        Ok(Self { fs })
    }

    /// Creates a new file and rejects an existing destination.
    pub fn create(&mut self, path: &str, contents: &[u8]) -> Result<(), Error> {
        check_length(contents.len())?;
        self.fs
            .create_file(Path::resolve("/", path)?.as_str(), contents)
    }

    /// Creates or replaces a file.
    pub fn write(&mut self, path: &str, contents: &[u8]) -> Result<(), Error> {
        check_length(contents.len())?;
        self.fs
            .write_file(Path::resolve("/", path)?.as_str(), contents)
    }

    pub fn append(&mut self, path: &str, contents: &[u8]) -> Result<(), Error> {
        let normalized = Path::resolve("/", path)?;
        let path = normalized.as_str();
        let entry = self.fs.as_filesystem().stat(path)?;
        if entry.ty != FileType::File {
            return Err(Error::IsDir);
        }
        check_length((entry.size as usize).saturating_add(contents.len()))?;
        if contents.is_empty() {
            return Ok(());
        }
        // A C-truncated CTZ tail may still contain old programmed bytes past
        // EOF. Replace the complete file so appending never programs that tail.
        let mut complete = self.fs.read_file(path)?;
        complete
            .try_reserve_exact(contents.len())
            .map_err(|_| Error::NoSpace)?;
        complete.extend_from_slice(contents);
        self.fs.write_file(path, &complete)
    }

    pub fn truncate(&mut self, path: &str, len: usize) -> Result<(), Error> {
        check_length(len)?;
        let path = Path::resolve("/", path)?;
        let mut file = self
            .fs
            .open_file(path.as_str(), FileOptions::new().write(true))?;
        file.truncate(len)?;
        file.close()
    }

    pub fn mkdir(&mut self, path: &str) -> Result<(), Error> {
        self.fs.create_dir(Path::resolve("/", path)?.as_str())
    }

    /// Renames a path. Some upstream file moves use copy and delete, which
    /// can leave both complete files visible after interruption.
    pub fn rename(&mut self, from: &str, to: &str) -> Result<(), Error> {
        let from_path = Path::resolve("/", from)?;
        let to_path = Path::resolve("/", to)?;
        let (from, to) = (from_path.as_str(), to_path.as_str());
        let entry = self.fs.as_filesystem().stat(from)?;
        if from == "/" || to == "/" {
            return Err(Error::InvalidPath);
        }
        if from == to {
            return Ok(());
        }
        match entry.ty {
            FileType::File => self.fs.rename_file(from, to),
            FileType::Dir
                if to
                    .strip_prefix(from)
                    .is_some_and(|suffix| suffix.starts_with('/')) =>
            {
                Err(Error::InvalidPath)
            }
            FileType::Dir => self.fs.rename_dir(from, to),
        }
    }

    pub fn remove(&mut self, path: &str) -> Result<(), Error> {
        let normalized = Path::resolve("/", path)?;
        let path = normalized.as_str();
        if path == "/" {
            return Err(Error::InvalidPath);
        }
        match self.fs.as_filesystem().stat(path)?.ty {
            FileType::File => self.fs.remove_file(path),
            FileType::Dir => self.fs.remove_dir(path),
        }
    }

    pub fn stat(&self, path: &str) -> Result<DirEntry, Error> {
        self.fs
            .as_filesystem()
            .stat(Path::resolve("/", path)?.as_str())
    }

    pub fn read_file(&self, path: &str) -> Result<Vec<u8>, Error> {
        self.fs.read_file(Path::resolve("/", path)?.as_str())
    }

    pub fn free_space(&self) -> Result<FreeSpace, Error> {
        let used_blocks = self.fs.used_blocks()?.iter().filter(|&&used| used).count();
        let free_blocks = BLOCK_COUNT.checked_sub(used_blocks).ok_or(Error::Corrupt)?;
        Ok(FreeSpace {
            used_blocks,
            free_blocks,
            unallocated_bytes: free_blocks * BLOCK_SIZE,
        })
    }

    pub fn sync(&mut self) -> Result<(), Error> {
        self.fs.sync()
    }

    /// Sync and publish the image only on success.
    pub fn finish(mut self) -> Result<Vec<u8>, Error> {
        self.sync()?;
        Ok(self.into_image())
    }

    /// Snapshot the device, including partial writes after an injected fault.
    pub fn into_image(self) -> Vec<u8> {
        self.into_flash().into_bytes()
    }

    pub fn into_flash(self) -> VirtualFlash {
        self.fs.into_device()
    }
}

fn check_length(len: usize) -> Result<(), Error> {
    if len > IMAGE_SIZE {
        Err(Error::FileTooLarge)
    } else {
        Ok(())
    }
}
