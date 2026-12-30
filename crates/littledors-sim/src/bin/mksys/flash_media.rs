use std::{collections::HashSet, fs, io::Read, ops::Range};

use littledors_runtime::{HEADER, Kind, checksum, xip};
use littledors_storage::{
    Config, Error, Filesystem,
    flash_layout::{
        self, CORE_256K, CORE_512K, FS_BLOCK_SIZE, FlashLayout, WIRELESS_2M_EXP, XIP_BASE,
    },
    immutable, legacy_options,
};

#[derive(Clone, Copy)]
pub struct Board {
    pub name: &'static str,
    pub bytes: u32,
    family: u32,
}

impl Board {
    pub fn named(name: &str) -> Result<Self, String> {
        let (name, bytes, family) = match name {
            "pico" => ("pico", flash_layout::PICO_FLASH_BYTES, 0xe48bff56),
            "pico-w" => ("pico-w", flash_layout::PICO_W_FLASH_BYTES, 0xe48bff56),
            "xiao-rp2040" => (
                "xiao-rp2040",
                flash_layout::XIAO_RP2040_FLASH_BYTES,
                0xe48bff56,
            ),
            "pico2" => ("pico2", flash_layout::PICO2_FLASH_BYTES, 0xe48bff59),
            "pico2-w" => ("pico2-w", flash_layout::PICO2_W_FLASH_BYTES, 0xe48bff59),
            _ => return Err(format!("unknown Flash board {name}")),
        };
        Ok(Self {
            name,
            bytes,
            family,
        })
    }

    pub fn for_profile(profile: &str, requested: Option<&str>) -> Result<Self, String> {
        let fixed = match profile {
            "picocalc-rp2040" | "kagura-hd-rp2040" => Some("pico"),
            "picocalc-rp2350" | "kagura-hd-rp2350" => Some("pico2"),
            "xiao-pio-usb-dev" | "kagura-hd" => Some("xiao-rp2040"),
            _ => None,
        };
        if let (Some(expected), Some(requested)) = (fixed, requested)
            && expected != requested
        {
            return Err(format!(
                "{profile} requires board {expected}, got {requested}"
            ));
        }
        let default = if profile == "kagura-dev" {
            "xiao-rp2040"
        } else {
            "pico"
        };
        Self::named(requested.or(fixed).unwrap_or(default))
    }

    pub fn check_layout(self, layout: FlashLayout) -> Result<(), String> {
        if layout == WIRELESS_2M_EXP && self.name != "pico-w" {
            return Err(format!("{} requires pico-w", layout.name));
        }
        self.range(
            XIP_BASE,
            layout.fs_offset as usize + layout.fs_bytes() as usize,
        )?;
        Ok(())
    }

    pub fn range(self, start: u32, len: usize) -> Result<Range<u32>, String> {
        let end = u128::from(start) + len as u128;
        let limit = XIP_BASE + self.bytes;
        if end > u128::from(limit) {
            return Err(format!(
                "{} ({} B Flash): requested {start:#010x}..{end:#010x} exceeds Flash by {} B (end {limit:#010x})",
                self.name,
                self.bytes,
                end - u128::from(limit)
            ));
        }
        if start < XIP_BASE || len == 0 {
            return Err(format!(
                "{} ({} B Flash): invalid range {start:#010x}..{end:#010x}",
                self.name, self.bytes
            ));
        }
        Ok(start..end as u32)
    }

    pub fn partition(
        self,
        start: u32,
        len: usize,
        allowed: Range<u32>,
        label: &str,
        alignment: u32,
    ) -> Result<Range<u32>, String> {
        let range = self.range(start, len)?;
        let overlap = if start < allowed.start {
            start..range.end.min(allowed.start)
        } else {
            start.max(allowed.end)..range.end
        };
        if !overlap.is_empty() {
            return Err(format!(
                "{} ({} B Flash): requested {start:#010x}..{:#010x} overlaps {:#010x}..{:#010x} outside {label} {:#010x}..{:#010x}",
                self.name,
                self.bytes,
                range.end,
                overlap.start,
                overlap.end,
                allowed.start,
                allowed.end
            ));
        }
        if !start.is_multiple_of(alignment) || !len.is_multiple_of(alignment as usize) {
            return Err(format!(
                "{} ({} B Flash): {label} {start:#010x}..{:#010x} requires {alignment} B alignment",
                self.name, self.bytes, range.end
            ));
        }
        Ok(range)
    }

    pub fn check_physical(self, bytes: &str) -> Result<(), String> {
        if bytes.parse::<u32>() != Ok(self.bytes) {
            return Err(format!(
                "{}: expected {} B Flash, physical capacity report {bytes:?}",
                self.name, self.bytes
            ));
        }
        Ok(())
    }
}

pub const XAP_START: u32 = xip::FIRST_EXTENT;
pub const ASSET_START: u32 = XIP_BASE + immutable::EXTENT_OFFSET;
pub const ASSET_END: u32 = ASSET_START + immutable::EXTENT_BYTES as u32;
const _: () = assert!(XAP_START == XIP_BASE + flash_layout::PARTITION_END);
const _: () = assert!(XAP_START + xip::SLOT_BYTES == ASSET_START);
const _: () = assert!(ASSET_END == XAP_START + 2 * xip::SLOT_BYTES);

pub fn inspect_app(board: Board, extent: &[u8]) -> Result<(), String> {
    board.partition(
        XAP_START,
        extent.len(),
        XAP_START..ASSET_START,
        "XAP slot",
        FS_BLOCK_SIZE,
    )?;
    let plan = xip::Plan::inspect(extent, XAP_START, board.bytes, Kind::App).map_err(|error| {
        format!(
            "{}: invalid XAP extent at {XAP_START:#010x}: {error:?}",
            board.name
        )
    })?;
    if !plan.dynamic() {
        return Err("MEMORY=GENERAL requires XIP or Hybrid v2".into());
    }
    plan.load(&mut vec![0; super::GENERAL_BYTES], super::GENERAL_BASE)
        .map_err(|error| format!("XAP RAM image: {error:?}"))?;
    let stored = u32::from_le_bytes(extent[56..60].try_into().unwrap()) as usize;
    if extent[stored..].iter().any(|&b| b != 0xff) {
        return Err(format!(
            "{}: non-erased XAP padding at {XAP_START:#010x}",
            board.name
        ));
    }
    Ok(())
}

pub fn validate_media(
    board: Board,
    layout: FlashLayout,
    kind: &str,
    bytes: &[u8],
) -> Result<Range<u32>, String> {
    board.check_layout(layout)?;
    let start = XIP_BASE + layout.fs_offset;
    // Check capacity first, including when the board does not support this media type.
    board.range(start, bytes.len())?;
    let fs_len = layout.fs_bytes() as usize;
    let fs_end = start + layout.fs_bytes();
    let integrated = match kind {
        "littlefs" => false,
        "integrated" if layout == CORE_256K && matches!(board.name, "pico2" | "pico2-w") => true,
        "integrated" => {
            return Err(format!(
                "{}: integrated media requires the Pico 2 CS0 layout and core-256k",
                board.name
            ));
        }
        _ => return Err(format!("unknown media kind {kind}")),
    };
    let limit = if integrated { ASSET_END } else { fs_end };
    let range = board.partition(start, bytes.len(), start..limit, kind, FS_BLOCK_SIZE)?;
    let (image, tail) = bytes.split_at_checked(fs_len).ok_or("truncated LittleFS")?;
    if integrated && tail.is_empty() {
        return Err("missing integrated extents".into());
    }
    let geometry = Config {
        block_size: FS_BLOCK_SIZE as usize,
        block_count: layout.fs_blocks as usize,
    };
    let fs = Filesystem::mount_with_options(image, geometry, legacy_options())
        .map_err(|error| format!("{}: invalid LittleFS: {error:?}", board.name))?;
    if fs.info().block_count != layout.fs_blocks {
        return Err(format!(
            "{}: LittleFS block count differs from {}",
            board.name, layout.name
        ));
    }
    let descriptor = descriptor_file(&fs, "/bin/littwren.xap")?;
    if !integrated {
        if descriptor.is_some() {
            return Err("LittleFS references a missing Littwren XAP extent".into());
        }
        return Ok(range);
    }

    let mut config = [0; FS_BLOCK_SIZE as usize];
    let config_len = fs
        .read_file_into("/CONFIG.SYS", &mut config)
        .map_err(|e| format!("CONFIG.SYS: {e:?}"))?;
    let config = &config[..config_len];
    if !config
        .split(|&b| b == b'\n')
        .any(|line| line == b"MEMORY=GENERAL")
    {
        return Err("integrated media requires MEMORY=GENERAL".into());
    }
    let app_len = if let Some(descriptor) = descriptor {
        let header = &descriptor;
        let (_, extent) = xip::descriptor_extent(header, Kind::App, board.bytes)
            .map_err(|e| format!("invalid XAP descriptor extent: {e:?}"))?;
        let length = extent.len();
        let app = tail.get(..length).ok_or("truncated XAP extent")?;
        if !app.starts_with(header) {
            return Err("XAP descriptor differs from Flash extent".into());
        }
        inspect_app(board, app)?;
        length
    } else {
        0
    };

    let slot_len = xip::SLOT_BYTES as usize;
    if tail.len() != app_len {
        let assets = tail
            .get(slot_len..)
            .filter(|a| !a.is_empty())
            .ok_or("unexpected bytes after XAP extent or truncated immutable extent")?;
        if tail[app_len..slot_len].iter().any(|&b| b != 0xff) {
            return Err("unexpected data in the gap before immutable assets".into());
        }
        validate_assets(&fs, assets)?;
    } else {
        match fs.stat(immutable::PATH_PREFIX.trim_end_matches('/')) {
            Ok(_) => return Err("LittleFS references a missing immutable asset extent".into()),
            Err(Error::NotFound) => (),
            Err(error) => return Err(format!("immutable asset directory: {error:?}")),
        }
    }
    Ok(range)
}

fn descriptor_file(fs: &Filesystem<'_>, path: &str) -> Result<Option<[u8; HEADER]>, String> {
    let mut header = [0; HEADER];
    match fs.read_file_at(path, 0, &mut header) {
        Ok(n) if xip::is_descriptor(&header[..n]) => {
            let size = fs.stat(path).map_err(|e| format!("{path}: {e:?}"))?.size;
            if size as usize != HEADER || n != HEADER {
                return Err(format!("{path}: invalid XAP descriptor size"));
            }
            Ok(Some(header))
        }
        Ok(_) | Err(Error::NotFound) => Ok(None),
        Err(error) => Err(format!("{path}: {error:?}")),
    }
}

fn validate_assets(fs: &Filesystem<'_>, assets: &[u8]) -> Result<(), String> {
    let header = assets
        .first_chunk::<{ immutable::HEADER }>()
        .ok_or("truncated asset header")?;
    let count = usize::from(header[5]);
    let used = u32::from_le_bytes(header[8..12].try_into().unwrap()) as usize;
    if !(1..=immutable::MAX_ASSETS).contains(&count)
        || used.checked_next_multiple_of(FS_BLOCK_SIZE as usize) != Some(assets.len())
    {
        return Err("invalid immutable extent length or record count".into());
    }
    let records = assets
        .get(immutable::HEADER..immutable::HEADER + count * immutable::RECORD)
        .ok_or("truncated asset records")?;
    let mut last_end = 0;
    for record in records.chunks_exact(immutable::RECORD) {
        let name = record[..immutable::NAME_BYTES]
            .split(|&b| b == 0)
            .next()
            .unwrap();
        let name = std::str::from_utf8(name).map_err(|_| "invalid asset name")?;
        let path = format!("{}{name}", immutable::PATH_PREFIX);
        let asset = immutable::lookup(assets, &path).map_err(|e| format!("{path}: {e:?}"))?;
        let mut copy = vec![0; asset.data.len()];
        let bytes = fs
            .read_file_into(&path, &mut copy)
            .map_err(|e| format!("{path}: {e:?}"))?;
        if checksum(asset.data) != asset.checksum || bytes != copy.len() || copy != asset.data {
            return Err(format!(
                "{path}: immutable asset differs from manifest or LittleFS"
            ));
        }
        last_end = asset.offset as usize + asset.data.len();
    }
    if last_end != used || assets[used..].iter().any(|&b| b != 0xff) {
        return Err("unexpected bytes after immutable payload".into());
    }
    Ok(())
}

fn validate_core(board: Board, layout: FlashLayout, bytes: &[u8]) -> Result<Range<u32>, String> {
    board.check_layout(layout)?;
    let allowed = XIP_BASE..XIP_BASE + layout.core_bytes;
    let blocks = bytes.len() / 512;
    if blocks == 0 || !bytes.len().is_multiple_of(512) {
        return Err("empty or truncated Core UF2".into());
    }
    let mut pages = HashSet::new();
    let mut sequence = HashSet::new();
    let mut range = allowed.end..allowed.start;
    for block in bytes.chunks_exact(512) {
        let word = |p| u32::from_le_bytes(block[p..p + 4].try_into().unwrap());
        let start = word(12);
        if word(0) != 0x0a324655
            || word(4) != 0x9e5d5157
            || word(508) != 0x0ab16f30
            || word(8) != 0x2000
            || word(28) != board.family
            || word(16) != 256
            || word(24) as usize != blocks
            || word(20) as usize >= blocks
            || !sequence.insert(word(20))
        {
            return Err(format!(
                "{}: invalid Core UF2 block at {start:#010x}",
                board.name
            ));
        }
        let page = board.partition(start, 256, allowed.clone(), "Core", 256)?;
        if !pages.insert(start) {
            return Err(format!(
                "{}: overlapping Core UF2 page at {start:#010x}",
                board.name
            ));
        }
        range.start = range.start.min(page.start);
        range.end = range.end.max(page.end);
    }
    if range.start != XIP_BASE {
        return Err("Core UF2 is missing the flash boot page".into());
    }
    Ok(range)
}

pub fn cli(args: &[String]) -> Result<(), String> {
    let [board, layout, kind, path, physical @ ..] = args else {
        return Err("usage: littledors-mksys --validate-flash BOARD LAYOUT core|littlefs|integrated FILE [PHYSICAL_BYTES]".into());
    };
    let board = Board::named(board)?;
    let layout = match layout.as_str() {
        "core-256k" => CORE_256K,
        "core-512k" => CORE_512K,
        "wireless-2m-exp" => WIRELESS_2M_EXP,
        _ => return Err(format!("unknown Flash layout {layout}")),
    };
    match physical {
        [] => (),
        [bytes] => board.check_physical(bytes)?,
        _ => return Err("expected at most one physical capacity".into()),
    }
    let file = fs::File::open(path).map_err(|e| format!("{path}: {e}"))?;
    if kind != "core" {
        let start = XIP_BASE + layout.fs_offset;
        let length = usize::try_from(file.metadata().map_err(|e| e.to_string())?.len())
            .map_err(|_| format!("{path}: media length exceeds host address space"))?;
        board.range(start, length)?;
    }
    // A UF2 uses two file bytes per programmed byte. Bound the input even
    // when reading an invalid or concurrently growing file.
    let mut bytes = Vec::new();
    file.take(u64::from(board.bytes) * 2 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    let range = if kind == "core" {
        validate_core(board, layout, &bytes)?
    } else {
        validate_media(board, layout, kind, &bytes)?
    };
    println!(
        "{:#010x} {:#010x} {:#010x}",
        range.start,
        range.end,
        XIP_BASE + board.bytes
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exclusive_flash_end_and_wide_arithmetic() {
        for name in ["pico", "pico-w", "xiao-rp2040", "pico2", "pico2-w"] {
            let board = Board::named(name).unwrap();
            let end = XIP_BASE + board.bytes;
            assert_eq!(board.range(end - 4096, 4096).unwrap().end, end);
            assert!(
                board
                    .range(end - 4096, 4097)
                    .unwrap_err()
                    .contains("by 1 B")
            );
            assert!(board.range(u32::MAX, usize::MAX).is_err());
        }
    }

    #[test]
    fn partition_checks_reject_both_edges_and_misalignment() {
        let board = Board::named("pico2").unwrap();
        let allowed = XAP_START..ASSET_START;
        assert!(
            board
                .partition(XAP_START, 4096, allowed.clone(), "XAP", 4096)
                .is_ok()
        );
        assert!(
            board
                .partition(XAP_START - 4096, 8192, allowed.clone(), "XAP", 4096)
                .is_err()
        );
        assert!(
            board
                .partition(ASSET_START - 4096, 8192, allowed.clone(), "XAP", 4096)
                .is_err()
        );
        assert!(
            board
                .partition(XAP_START + 1, 4096, allowed, "XAP", 4096)
                .is_err()
        );
    }

    #[test]
    fn core_uf2_rejects_overlap_and_invalid_metadata() {
        let board = Board::named("pico2").unwrap();
        let mut uf2 = [0u8; 1024];
        for (index, block) in uf2.chunks_exact_mut(512).enumerate() {
            for (offset, word) in [
                (0, 0x0a324655),
                (4, 0x9e5d5157),
                (8, 0x2000),
                (12, XIP_BASE + index as u32 * 256),
                (16, 256),
                (20, index as u32),
                (24, 2),
                (28, board.family),
                (508, 0x0ab16f30),
            ] {
                block[offset..offset + 4].copy_from_slice(&word.to_le_bytes());
            }
        }
        assert!(validate_core(board, CORE_256K, &uf2).is_ok());
        assert!(validate_core(board, CORE_256K, &uf2[..1023]).is_err());
        uf2[524..528].copy_from_slice(&XIP_BASE.to_le_bytes());
        assert!(
            validate_core(board, CORE_256K, &uf2)
                .unwrap_err()
                .contains("overlapping")
        );
        uf2[524..528].copy_from_slice(&(XIP_BASE + CORE_256K.fs_offset).to_le_bytes());
        assert!(
            validate_core(board, CORE_256K, &uf2)
                .unwrap_err()
                .contains("outside Core")
        );
    }
}
