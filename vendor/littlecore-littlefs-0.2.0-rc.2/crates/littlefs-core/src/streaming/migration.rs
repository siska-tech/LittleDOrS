// SPDX-License-Identifier: BSD-3-Clause
//! Copy a supported legacy unlinked namespace into a separate canonical volume.

use super::rw::{RwError, RwFs, VirtualNor};
use super::*;

#[derive(Clone, Copy)]
pub struct CopyFrame {
    directory: DirectoryHandle,
    path_len: usize,
}

impl CopyFrame {
    const fn at(pair: [u32; 2], path_len: usize) -> Self {
        Self {
            directory: DirectoryHandle {
                pair,
                summary: None,
                id: 0,
                tail_hops: 0,
                finished: false,
            },
            path_len,
        }
    }

    pub const fn new() -> Self {
        Self::at([INVALID_BLOCK; 2], 0)
    }
}

impl Default for CopyFrame {
    fn default() -> Self {
        Self::new()
    }
}

pub struct CopyWorkspace {
    pairs: [[u32; 2]; 96],
    name: [u8; MAX_NAME_BYTES],
}

impl CopyWorkspace {
    pub const fn new() -> Self {
        Self {
            pairs: [[INVALID_BLOCK; 2]; 96],
            name: [0; MAX_NAME_BYTES],
        }
    }
}

impl Default for CopyWorkspace {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CopyError {
    Source(Error),
    Destination(RwError),
    UnsupportedSource,
    UnsupportedTag(u16),
    DestinationNotEmpty,
    WorkspaceTooSmall,
}

impl From<Error> for CopyError {
    fn from(error: Error) -> Self {
        Self::Source(error)
    }
}

impl From<RwError> for CopyError {
    fn from(error: RwError) -> Self {
        Self::Destination(error)
    }
}

/// Copy raw names, directories and file contents from a clean v2.1 legacy
/// volume into a fresh, independently formatted destination. Custom tags,
/// including attributes, pending recovery and inconsistent CTZ block
/// ownership or skip pointers are refused. The source and
/// destination must be distinct, nonoverlapping partitions with exclusive
/// access for the duration of the call. The source is accessed only via reads.
///
/// Supply one frame per directory level including root, space for the
/// longest absolute path, and a nonempty transfer buffer. A failed or
/// interrupted copy may leave a valid but incomplete destination. Keep it
/// private until a successful copy and verification, and discard it on error.
pub fn copy_unlinked<S: ReadDevice, D: VirtualNor, const SRC: usize, const DST: usize>(
    source: &mut StreamingFs<S, SRC>,
    destination: &mut RwFs<'_, '_, D, DST>,
    workspace: &mut CopyWorkspace,
    frames: &mut [CopyFrame],
    path: &mut [u8],
    data: &mut [u8],
) -> Result<(), CopyError> {
    if frames.is_empty() || path.is_empty() || data.is_empty() {
        return Err(CopyError::WorkspaceTooSmall);
    }
    let root = source.select_pair(source.root)?;
    if !same_pair(source.root, [0, 1])
        || root.split
        || root.tail != [INVALID_BLOCK; 2]
        || source.next_child(root, 0)?.is_none()
    {
        return Err(CopyError::UnsupportedSource);
    }
    let superblock = source
        .lookup_tag(root, 0, 0x7ff, 0x201)?
        .ok_or(Error::Corrupt)?;
    if source.read_u32_le(root.block, superblock.offset.into())? != 0x0002_0001 {
        return Err(CopyError::UnsupportedSource);
    }
    // Mount has already checked this unlinked tree. Collect the same graph
    // in caller-owned memory without adding that memory to the RO stack.
    workspace.pairs[0] = source.root;
    let mut count = 1;
    let mut index = 0;
    while index < count {
        let summary = source.select_pair(workspace.pairs[index])?;
        if !summary.split && summary.tail != [INVALID_BLOCK; 2] {
            return Err(Error::UnsupportedUnlinkedMetadata.into());
        }
        if summary.recovery_state != [0; 12] {
            return Err(CopyError::UnsupportedSource);
        }
        validate_tags(source, summary)?;
        let mut next = 0;
        while let Some((child, slot)) = source.next_child(summary, next)? {
            if workspace.pairs[..count]
                .iter()
                .any(|known| pairs_overlap(*known, child))
            {
                return Err(Error::Corrupt.into());
            }
            *workspace
                .pairs
                .get_mut(count)
                .ok_or(Error::UnsupportedUnlinkedMetadata)? = child;
            count += 1;
            next = slot + 1;
        }
        index += 1;
    }
    validate_block_ownership(source, &workspace.pairs[..count])?;

    let dir = destination.open_dir(b"/")?;
    let first = destination.read_dir(dir, &mut workspace.name);
    destination.close_dir(dir)?;
    if first?.is_some() {
        return Err(CopyError::DestinationNotEmpty);
    }

    frames[0] = CopyFrame::at(source.root, 0);
    let mut depth = 0;
    let mut state = DirectoryState::new();
    loop {
        let frame = &mut frames[depth];
        let Some(info) =
            source.read_dir_inner(&mut frame.directory, &mut state, &mut workspace.name)?
        else {
            if depth == 0 {
                return Ok(());
            }
            depth -= 1;
            continue;
        };
        let end = frame
            .path_len
            .checked_add(1 + usize::from(info.name_len))
            .ok_or(CopyError::WorkspaceTooSmall)?;
        let absolute = path.get_mut(..end).ok_or(CopyError::WorkspaceTooSmall)?;
        absolute[frame.path_len] = b'/';
        absolute[frame.path_len + 1..]
            .copy_from_slice(&workspace.name[..usize::from(info.name_len)]);
        let entry = source.entry_at(state.summary, frame.directory.id - 1)?;
        if info.kind == FileKindOrDirectory::Directory {
            let pair = source.read_pair(state.summary.block, entry)?;
            let child = frames
                .get_mut(depth + 1)
                .ok_or(CopyError::WorkspaceTooSmall)?;
            destination.mkdir(absolute)?;
            *child = CopyFrame::at(pair, end);
            depth += 1;
        } else {
            let mut file = source.file_handle(state.summary.block, entry)?;
            let output = destination.create(absolute, &[])?;
            while file.position() < file.size() {
                let count = source.read(&mut file, data)?;
                if count == 0 {
                    return Err(Error::Corrupt.into());
                }
                if destination.write(output, &data[..count])? != count {
                    return Err(RwError::Indeterminate.into());
                }
            }
            destination.close(output)?;
        }
    }
}

// Check each occupied 256-block window before writing any destination data.
// Only metadata pairs and live CTZ entries own blocks in this legacy profile.
fn validate_block_ownership<D: ReadDevice, const CACHE: usize>(
    source: &mut StreamingFs<D, CACHE>,
    pairs: &[[u32; 2]],
) -> Result<(), Error> {
    let mut start = 0;
    loop {
        let mut claimed = [0u8; 32];
        let mut next_start = None;
        let block_count = source.geometry.block_count;
        let mut claim = |block: u32| -> Result<bool, Error> {
            if block >= block_count {
                return Err(Error::Corrupt);
            }
            if block < start {
                return Ok(false);
            }
            let offset = (block - start) as usize;
            if offset >= 256 {
                let window = block & !255;
                next_start = Some(next_start.map_or(window, |next: u32| next.min(window)));
                return Ok(false);
            }
            let mask = 1 << (offset % 8);
            let byte = &mut claimed[offset / 8];
            if *byte & mask != 0 {
                return Err(Error::Corrupt);
            }
            *byte |= mask;
            Ok(true)
        };

        for pair in pairs {
            for &block in pair {
                claim(block)?;
            }
        }
        for &pair in pairs {
            let summary = source.select_pair(pair)?;
            for id in 0..summary.count {
                let entry = source.entry_at(summary, id)?;
                if entry.structure_type != 0x202 {
                    continue;
                }
                let file = source.file_handle(summary.block, entry)?;
                if file.size == 0 {
                    continue;
                }
                let mut index = ctz_index(
                    source.geometry.block_size as usize,
                    (file.size - 1) as usize,
                )?
                .0;
                let mut block = file.head_block;
                loop {
                    let in_window = claim(block)?;
                    if index == 0 {
                        break;
                    }
                    let prior = source.read_u32_le(block, 0)?;
                    if in_window {
                        let mut expected = prior;
                        for level in 1..=index.trailing_zeros() {
                            for _ in 0..(1 << (level - 1)) {
                                expected = source.read_u32_le(expected, 0)?;
                            }
                            if source.read_u32_le(block, 4 * level)? != expected {
                                return Err(Error::Corrupt);
                            }
                        }
                    }
                    block = prior;
                    index -= 1;
                }
            }
        }
        match next_start {
            Some(next) => start = next,
            None => return Ok(()),
        }
    }
}

fn validate_tags<D: ReadDevice, const CACHE: usize>(
    source: &mut StreamingFs<D, CACHE>,
    summary: MetadataSummary,
) -> Result<(), CopyError> {
    let mut previous = u32::MAX;
    let mut offset = 4;
    while offset < summary.end_offset {
        let mut bytes = [0; 4];
        source.read_bytes(summary.block, offset, &mut bytes)?;
        let tag = u32::from_be_bytes(bytes) ^ previous;
        let kind = ((tag >> 20) & 0x7ff) as u16;
        if !matches!(
            kind,
            1 | 2 | 0xff | 0x200..=0x202 | 0x401 | 0x4ff | 0x500 | 0x501 | 0x5ff | 0x600 | 0x601
        ) {
            return Err(CopyError::UnsupportedTag(kind));
        }
        previous = if matches!(kind, 0x500 | 0x501) {
            tag ^ (u32::from(kind & 1) << 31)
        } else {
            tag
        };
        offset += 4 + tag_payload_len(tag) as u32;
    }
    Ok(())
}
