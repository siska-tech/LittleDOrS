//! LFS-6.1 WP-01 (ADR 0010): host-side re-layout of a LittleFS volume
//! between flash layout profiles.
//!
//! The 256 KiB and 512 KiB profiles put different volumes at different
//! offsets (448 vs 384 blocks), so a volume cannot be moved in place: the
//! new firmware covers the old partition's first blocks. This module copies
//! the *tree* of a source image into a freshly formatted image of the target
//! geometry, then re-mounts the result and compares every directory and
//! every file byte for byte, both ways. It runs on the host only, on files;
//! nothing here touches a device, and nothing on target calls it.
//!
//! Not preserved: block placement, wear state, revision counts and any
//! custom attributes (LittleDOS images carry none). The source image is
//! only read.

use alloc::string::String;
use alloc::vec::Vec;
use littlefs_rust::{Config, Filesystem, FilesystemMut, MemoryBlockDevice};

use crate::flash_layout::{FS_BLOCK_SIZE, FlashLayout};
use crate::{Error, FileType, legacy_options};

/// What was copied.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub directories: usize,
    pub files: usize,
    pub bytes: usize,
}

fn config(layout: FlashLayout) -> Config {
    Config {
        block_size: FS_BLOCK_SIZE as usize,
        block_count: layout.fs_blocks as usize,
    }
}

fn join(parent: &str, name: &str) -> String {
    let mut path = String::from(parent);
    if !path.ends_with('/') {
        path.push('/');
    }
    path.push_str(name);
    path
}

/// Mounts `image` with exactly `layout`'s geometry.
pub fn mount(image: &[u8], layout: FlashLayout) -> Result<Filesystem<'_>, Error> {
    if image.len() != layout.fs_bytes() as usize {
        return Err(Error::InvalidConfig);
    }
    let fs = Filesystem::mount_with_options(image, config(layout), legacy_options())?;
    if fs.info().block_count != layout.fs_blocks {
        return Err(Error::InvalidConfig);
    }
    Ok(fs)
}

/// Every entry of `fs` as (path, kind, size), depth first, sorted per
/// directory.
fn tree(fs: &Filesystem<'_>) -> Result<Vec<(String, FileType, usize)>, Error> {
    let mut out = Vec::new();
    let mut pending = alloc::vec![String::from("/")];
    while let Some(directory) = pending.pop() {
        let mut entries = fs.read_dir(&directory)?;
        entries.retain(|entry| entry.name != "." && entry.name != "..");
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        for entry in entries {
            let path = join(&directory, &entry.name);
            if entry.ty == FileType::Dir {
                pending.push(path.clone());
            }
            out.push((path, entry.ty, entry.size as usize));
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(out)
}

/// Copies the tree of `source` (formatted for `from`) into a new image
/// formatted for `to`, verifies it, and returns the new image. Any error
/// (including a tree that does not fit) returns no image.
pub fn relayout(
    source: &[u8],
    from: FlashLayout,
    to: FlashLayout,
) -> Result<(Vec<u8>, Report), Error> {
    let old = mount(source, from)?;
    let entries = tree(&old)?;

    let mut device = MemoryBlockDevice::new_erased(config(to))?;
    Filesystem::format_device_with_options(&mut device, legacy_options())?;
    let mut new: FilesystemMut<MemoryBlockDevice> =
        Filesystem::mount_device_mut_with_options(device, legacy_options())?;
    let mut report = Report::default();
    // Sorted paths list every parent directory before its children.
    for (path, kind, _) in &entries {
        match kind {
            FileType::Dir => {
                new.create_dir(path)?;
                report.directories += 1;
            }
            FileType::File => {
                let contents = old.read_file(path)?;
                new.create_file(path, &contents)?;
                report.files += 1;
                report.bytes += contents.len();
            }
        }
    }
    new.sync()?;
    let image = new.into_device().as_bytes().to_vec();
    verify(&old, &entries, &image, to)?;
    Ok((image, report))
}

/// Re-mounts `image` and compares it with the source tree both ways.
fn verify(
    old: &Filesystem<'_>,
    entries: &[(String, FileType, usize)],
    image: &[u8],
    to: FlashLayout,
) -> Result<(), Error> {
    let new = mount(image, to)?;
    if tree(&new)? != entries {
        return Err(Error::Corrupt);
    }
    for (path, kind, _) in entries {
        if *kind == FileType::File && old.read_file(path)? != new.read_file(path)? {
            return Err(Error::Corrupt);
        }
    }
    Ok(())
}
