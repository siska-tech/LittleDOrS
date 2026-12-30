//! Edit an integrated Pico 2 GENERAL medium (`system.lfs` as written by
//! `littledors-mksys`): the LittleFS partition, the erased XIP slot 0 and the
//! immutable asset extent that follows it.
//!
//! The LittleFS partition is changed only through littlefs2-rust's
//! `ImageEditor` (the same vendored crate as the product Core): it appends
//! commits to the existing metadata pairs and takes CTZ blocks only from
//! blocks the scan finds unreachable, so files that stay keep their blocks.
//! The asset extent is rebuilt in the LDA1 layout of `littledors-mksys
//! --immutable` (`littledors_storage::immutable`), and the result is checked
//! with `immutable::lookup` and byte comparisons. `littledors-mksys
//! --validate-flash ... integrated` remains the authority on the layout.
use littledors_runtime::{checksum, xip};
use littledors_storage::immutable as asset;
use littlefs_rust::{Config, FileType, Filesystem, ImageEditor};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::process::ExitCode;

const BLOCK: usize = littledors_storage::flash_layout::FS_BLOCK_SIZE as usize;
const FS_BYTES: usize = littledors_storage::LAYOUT.fs_bytes() as usize;
const SLOT: usize = xip::SLOT_BYTES as usize;

fn cfg() -> Config {
    Config { block_size: BLOCK, block_count: FS_BYTES / BLOCK }
}

struct Media {
    lfs: Vec<u8>,
    /// The immutable asset extent (sector padded), if the medium has one.
    extent: Option<Vec<u8>>,
}

fn split(bytes: Vec<u8>) -> Result<Media, String> {
    if bytes.len() < FS_BYTES {
        return Err(format!("medium is {} B; the LittleFS partition alone is {FS_BYTES} B", bytes.len()));
    }
    let tail = &bytes[FS_BYTES..];
    let extent = if tail.is_empty() {
        None
    } else {
        if tail.len() <= SLOT || tail[..SLOT].iter().any(|&b| b != 0xff) {
            return Err("this tool handles media whose XIP slot 0 is erased (no XIP XAP)".into());
        }
        Some(tail[SLOT..].to_vec())
    };
    Ok(Media { lfs: bytes[..FS_BYTES].to_vec(), extent })
}

fn join(m: &Media) -> Vec<u8> {
    let mut out = m.lfs.clone();
    if let Some(extent) = &m.extent {
        out.resize(FS_BYTES + SLOT, 0xff);
        out.extend_from_slice(extent);
    }
    out
}

struct Tree {
    files: BTreeMap<String, Vec<u8>>,
    dirs: BTreeSet<String>,
}

fn tree(lfs: &[u8]) -> Result<Tree, String> {
    let fs = Filesystem::mount(lfs, cfg()).map_err(|e| format!("mount: {e:?}"))?;
    let mut t = Tree { files: BTreeMap::new(), dirs: BTreeSet::new() };
    for w in fs.walk("/").map_err(|e| format!("walk: {e:?}"))? {
        match w.entry.ty {
            FileType::File => {
                let data = fs.read_file(&w.path).map_err(|e| format!("{}: {e:?}", w.path))?;
                t.files.insert(w.path, data);
            }
            FileType::Dir => {
                t.dirs.insert(w.path);
            }
        }
    }
    Ok(t)
}

fn blocks(lfs: &[u8]) -> Result<(usize, usize), String> {
    let fs = Filesystem::mount(lfs, cfg()).map_err(|e| format!("mount: {e:?}"))?;
    let used = fs.used_blocks().map_err(|e| format!("used_blocks: {e:?}"))?;
    Ok((used.iter().filter(|u| **u).count(), used.len()))
}

/// Erase every block that no file or directory reaches. Deleting a file only
/// unlinks it: its bytes would otherwise be given away with the medium.
fn scrub(lfs: &mut [u8]) -> Result<usize, String> {
    let used = {
        let fs = Filesystem::mount(&*lfs, cfg()).map_err(|e| format!("mount: {e:?}"))?;
        fs.used_blocks().map_err(|e| format!("used_blocks: {e:?}"))?
    };
    let mut cleaned = 0;
    for (block, used) in lfs.chunks_exact_mut(BLOCK).zip(used) {
        if !used && block.iter().any(|&b| b != 0xff) {
            block.fill(0xff);
            cleaned += 1;
        }
    }
    Ok(cleaned)
}

/// The LDA1 extent of `littledors-mksys --immutable` for these assets.
fn build_extent(assets: &[(String, Vec<u8>)]) -> Result<Vec<u8>, String> {
    if assets.is_empty() || assets.len() > asset::MAX_ASSETS {
        return Err("immutable asset count must be between 1 and 8".into());
    }
    let mut sorted: Vec<&(String, Vec<u8>)> = assets.iter().collect();
    sorted.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    let mut extent = vec![0; asset::HEADER + sorted.len() * asset::RECORD];
    extent[..4].copy_from_slice(asset::MAGIC);
    extent[4..6].copy_from_slice(&[1, sorted.len() as u8]);
    for (index, (name, bytes)) in sorted.iter().enumerate() {
        if !asset::valid_name(name) {
            return Err(format!("invalid immutable asset filename: {name}"));
        }
        let offset = extent.len().next_multiple_of(asset::ALIGNMENT);
        if bytes.is_empty() || bytes.len() > asset::EXTENT_BYTES.saturating_sub(offset) {
            return Err(format!(
                "immutable asset extent overflow: {name} ({} B at offset {offset}; window {} B)",
                bytes.len(),
                asset::EXTENT_BYTES
            ));
        }
        let record = asset::HEADER + index * asset::RECORD;
        extent[record..record + name.len()].copy_from_slice(name.as_bytes());
        let fields = record + asset::NAME_BYTES;
        extent[fields..fields + 4].copy_from_slice(&(offset as u32).to_le_bytes());
        extent[fields + 4..fields + 8].copy_from_slice(&(bytes.len() as u32).to_le_bytes());
        extent[fields + 8..fields + 12].copy_from_slice(&checksum(bytes).to_le_bytes());
        extent.resize(offset, 0xff);
        extent.extend_from_slice(bytes);
    }
    let used = extent.len() as u32;
    extent[8..12].copy_from_slice(&used.to_le_bytes());
    extent.resize(extent.len().next_multiple_of(xip::SECTOR_BYTES as usize), 0xff);
    if extent.len() > asset::EXTENT_BYTES {
        return Err(format!("immutable extent {} B exceeds the {} B window", extent.len(), asset::EXTENT_BYTES));
    }
    Ok(extent)
}

fn extent_records(extent: &[u8]) -> Result<Vec<(String, u32, usize, bool)>, String> {
    let count = *extent.get(5).ok_or("truncated asset header")? as usize;
    let mut out = Vec::new();
    for i in 0..count {
        let r = asset::HEADER + i * asset::RECORD;
        let raw = extent.get(r..r + asset::NAME_BYTES).ok_or("truncated asset records")?;
        let name = String::from_utf8_lossy(raw.split(|&b| b == 0).next().unwrap()).to_string();
        let a = asset::lookup(extent, &format!("{}{name}", asset::PATH_PREFIX)).map_err(|e| format!("{name}: {e:?}"))?;
        out.push((name, a.offset, a.data.len(), checksum(a.data) == a.checksum));
    }
    Ok(out)
}

fn inspect(path: &str) -> Result<(), String> {
    let m = split(fs::read(path).map_err(|e| format!("{path}: {e}"))?)?;
    let t = tree(&m.lfs)?;
    let all: BTreeSet<&String> = t.files.keys().chain(t.dirs.iter()).collect();
    for p in all {
        match t.files.get(p) {
            Some(d) => println!("{:>9}  {p}", d.len()),
            None => println!("{:>9}  {p}/", ""),
        }
    }
    if let Some(c) = t.files.get("/CONFIG.SYS") {
        println!("--- /CONFIG.SYS\n{}---", String::from_utf8_lossy(c));
    }
    let (used, total) = blocks(&m.lfs)?;
    println!("LittleFS: {used} of {total} blocks used, {} free ({} B), block {BLOCK} B", total - used, (total - used) * BLOCK);
    match &m.extent {
        None => println!("immutable extent: none"),
        Some(e) => {
            let used = u32::from_le_bytes(e[8..12].try_into().unwrap());
            println!("immutable extent: {} B on Flash, {used} B used of the {} B window", e.len(), asset::EXTENT_BYTES);
            for (name, offset, len, ok) in extent_records(e)? {
                let copy = t.files.get(&format!("{}{name}", asset::PATH_PREFIX)).map(|c| c.len());
                println!("  {name}: offset {offset}, {len} B, checksum {}, LittleFS copy {copy:?}", if ok { "ok" } else { "BAD" });
            }
        }
    }
    Ok(())
}

fn extract(args: &[String]) -> Result<(), String> {
    let [image, path, out] = args else { return Err("usage: extract IMAGE PATH OUT".into()) };
    let m = split(fs::read(image).map_err(|e| format!("{image}: {e}"))?)?;
    let t = tree(&m.lfs)?;
    let data = t.files.get(path).ok_or(format!("{path}: not in the image"))?;
    if fs::metadata(out).is_ok() {
        return Err(format!("{out} exists"));
    }
    fs::write(out, data).map_err(|e| format!("{out}: {e}"))
}

/// The Immutable Asset Window as written to Flash at the window base (the
/// extent padded to whole sectors); the rest of the 256 KiB stays erased.
fn window(args: &[String]) -> Result<(), String> {
    let [image, out] = args else { return Err("usage: window IMAGE OUT".into()) };
    let m = split(fs::read(image).map_err(|e| format!("{image}: {e}"))?)?;
    let extent = m.extent.ok_or("no immutable extent in the image")?;
    if fs::metadata(out).is_ok() {
        return Err(format!("{out} exists"));
    }
    fs::write(out, &extent).map_err(|e| format!("{out}: {e}"))?;
    println!("window: {} B of {} B", extent.len(), asset::EXTENT_BYTES);
    Ok(())
}

/// CONFIG.SYS must parse as the product Core parses it, every path it names
/// must be in the image, and HOME= only goes with a Core that has the
/// lifecycle (an older Core rejects the directive and enters recovery).
fn check_config(args: &[String]) -> Result<(), String> {
    let [image, core] = args else { return Err("usage: check-config IMAGE CORE_ELF".into()) };
    let m = split(fs::read(image).map_err(|e| format!("{image}: {e}"))?)?;
    let t = tree(&m.lfs)?;
    let text = t.files.get("/CONFIG.SYS").ok_or("/CONFIG.SYS missing")?;
    let config = littledors_runtime::boot::BootConfig::parse(text).map_err(|e| format!("CONFIG.SYS: {e:?}"))?;
    let mut named: Vec<&str> = vec![config.shell];
    named.extend(config.services.iter().flatten().copied());
    named.extend(config.realtime);
    named.extend(config.home);
    for path in &named {
        if !t.files.contains_key(*path) {
            return Err(format!("CONFIG.SYS names {path}, which is not in the image"));
        }
    }
    let elf = fs::read(core).map_err(|e| format!("{core}: {e}"))?;
    let lifecycle = elf.windows(10).any(|w| w == b"launch_abi");
    match (config.home, lifecycle) {
        (Some(home), true) => println!("HOME={home} with a lifecycle Core: ok"),
        (Some(_), false) => return Err("HOME= needs the app-lifecycle Core; this Core would enter recovery".into()),
        (None, _) => println!("no HOME=: boots the shell"),
    }
    println!("CONFIG.SYS ok: memory {:?}, shell {}, {} services", config.memory_profile, config.shell, config.services.iter().flatten().count());
    Ok(())
}

fn ensure_dirs(editor: &mut ImageEditor, dirs: &mut BTreeSet<String>, dest: &str) -> Result<usize, String> {
    let mut made = 0;
    let mut at = 0;
    while let Some(i) = dest[at + 1..].find('/') {
        let dir = &dest[..at + 1 + i];
        if !dirs.contains(dir) {
            editor.create_dir(dir).map_err(|e| format!("mkdir {dir}: {e:?}"))?;
            dirs.insert(dir.to_string());
            made += 1;
        }
        at += 1 + i;
    }
    Ok(made)
}

fn install(args: &[String]) -> Result<(), String> {
    let [base, out, rest0 @ ..] = args else {
        return Err("usage: install BASE OUT [--file SRC DEST]... [--delete PATH]... [--immutable FILE]... [--config-line LINE]...".into());
    };
    if fs::metadata(out).is_ok() {
        return Err(format!("{out} exists: choose a new output"));
    }
    let mut rest: &[String] = rest0;
    let (mut add, mut delete, mut assets, mut lines) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    loop {
        match rest {
            [] => break,
            [flag, src, dest, tail @ ..] if flag == "--file" => {
                if !dest.starts_with('/') || dest.starts_with(asset::PATH_PREFIX) {
                    return Err(format!("{dest}: absolute path outside {} required", asset::PATH_PREFIX));
                }
                add.push((dest.clone(), fs::read(src).map_err(|e| format!("{src}: {e}"))?));
                rest = tail;
            }
            [flag, path, tail @ ..] if flag == "--delete" => {
                delete.push(path.clone());
                rest = tail;
            }
            [flag, src, tail @ ..] if flag == "--immutable" => {
                let name = std::path::Path::new(src).file_name().and_then(|n| n.to_str()).ok_or("asset name")?;
                assets.push((name.to_string(), fs::read(src).map_err(|e| format!("{src}: {e}"))?));
                rest = tail;
            }
            [flag, line, tail @ ..] if flag == "--config-line" => {
                if line.is_empty() || line.contains('\n') || !line.contains('=') {
                    return Err("one KEY=VALUE line per --config-line".into());
                }
                lines.push(line.clone());
                rest = tail;
            }
            _ => return Err(format!("unexpected arguments: {rest:?}")),
        }
    }
    let base_media = split(fs::read(base).map_err(|e| format!("{base}: {e}"))?)?;
    let before = tree(&base_media.lfs)?;
    let (used_before, total) = blocks(&base_media.lfs)?;

    // 1. Deletions (requested files, and the old asset copies when the
    //    extent is replaced), then a fresh scan so their blocks are reusable.
    let mut gone: BTreeSet<String> = BTreeSet::new();
    for p in &delete {
        if !before.files.contains_key(p) {
            return Err(format!("--delete {p}: not a file in the base image"));
        }
        gone.insert(p.clone());
    }
    if !assets.is_empty() {
        for p in before.files.keys().filter(|p| p.starts_with(asset::PATH_PREFIX)) {
            gone.insert(p.clone());
        }
    }
    let mut lfs = base_media.lfs.clone();
    if !gone.is_empty() {
        let mut editor = ImageEditor::open(lfs, cfg()).map_err(|e| format!("open: {e:?}"))?;
        for p in &gone {
            editor.delete_file(p).map_err(|e| format!("delete {p}: {e:?}"))?;
        }
        lfs = editor.into_bytes();
    }

    // 2. New files, the asset copies, CONFIG.SYS.
    let mut editor = ImageEditor::open(lfs, cfg()).map_err(|e| format!("open: {e:?}"))?;
    let mut dirs = before.dirs.clone();
    let mut made = 0;
    for (dest, data) in &add {
        if before.files.contains_key(dest) && !gone.contains(dest) {
            return Err(format!("{dest} is already in the base image: not overwritten (use --delete first)"));
        }
        made += ensure_dirs(&mut editor, &mut dirs, dest)?;
        editor.create_file(dest, data).map_err(|e| format!("create {dest}: {e:?}"))?;
    }
    let mut copies = Vec::new();
    for (name, data) in &assets {
        let dest = format!("{}{name}", asset::PATH_PREFIX);
        made += ensure_dirs(&mut editor, &mut dirs, &dest)?;
        editor.create_file(&dest, data).map_err(|e| format!("create {dest}: {e:?}"))?;
        copies.push((dest, data.clone()));
    }
    let mut config = before.files.get("/CONFIG.SYS").cloned().ok_or("base image has no /CONFIG.SYS")?;
    for line in &lines {
        let key = line.split('=').next().unwrap();
        if String::from_utf8_lossy(&config).lines().any(|l| l.split('=').next() == Some(key)) {
            return Err(format!("CONFIG.SYS already sets {key}=; not changed"));
        }
        if !config.is_empty() && !config.ends_with(b"\n") {
            config.push(b'\n');
        }
        config.extend_from_slice(line.as_bytes());
        config.push(b'\n');
    }
    if !lines.is_empty() {
        editor.update_file("/CONFIG.SYS", &config).map_err(|e| format!("CONFIG.SYS: {e:?}"))?;
    }
    let mut lfs = editor.into_bytes();
    let cleaned = scrub(&mut lfs)?;
    let extent = if assets.is_empty() { base_media.extent.clone() } else { Some(build_extent(&assets)?) };
    let media = Media { lfs, extent };

    // 3. Verification.
    let after = tree(&media.lfs)?;
    let mut expected: BTreeMap<String, Vec<u8>> =
        before.files.iter().filter(|(p, _)| !gone.contains(*p)).map(|(p, d)| (p.clone(), d.clone())).collect();
    expected.insert("/CONFIG.SYS".into(), config.clone());
    for (p, d) in add.iter().chain(copies.iter()) {
        expected.insert(p.clone(), d.clone());
    }
    if after.files != expected {
        let a: BTreeSet<_> = after.files.keys().collect();
        let e: BTreeSet<_> = expected.keys().collect();
        return Err(format!(
            "verification failed: only in result {:?}, missing {:?}, or contents differ",
            a.difference(&e).collect::<Vec<_>>(),
            e.difference(&a).collect::<Vec<_>>()
        ));
    }
    if let Some(extent) = &media.extent {
        for (name, _, len, ok) in extent_records(extent)? {
            let copy = after.files.get(&format!("{}{name}", asset::PATH_PREFIX));
            let a = asset::lookup(extent, &format!("{}{name}", asset::PATH_PREFIX)).unwrap();
            if !ok || copy.map(|c| c.as_slice()) != Some(a.data) || a.data.len() != len {
                return Err(format!("verification failed: asset {name} differs from its LittleFS copy"));
            }
        }
    }
    let (used_after, _) = blocks(&media.lfs)?;
    let bytes = join(&media);
    fs::write(out, &bytes).map_err(|e| format!("{out}: {e}"))?;
    println!(
        "deleted {}, installed {} files and {} assets, {made} new directories, CONFIG.SYS +{} line(s)",
        gone.len(),
        add.len(),
        assets.len(),
        lines.len()
    );
    println!("erased {cleaned} free blocks that held deleted data");
    println!("LittleFS: base {used_before} used; result {used_after} of {total} used, {} free ({} B)", total - used_after, (total - used_after) * BLOCK);
    if let Some(e) = &media.extent {
        let used = u32::from_le_bytes(e[8..12].try_into().unwrap());
        println!("immutable extent: {used} B used, {} B on Flash, window {} B", e.len(), asset::EXTENT_BYTES);
    }
    println!("medium: {} B; verified {} files byte-identical to the expected set", bytes.len(), after.files.len());
    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.as_slice() {
        [cmd, path] if cmd == "inspect" => inspect(path),
        [cmd, rest @ ..] if cmd == "extract" => extract(rest),
        [cmd, rest @ ..] if cmd == "install" => install(rest),
        [cmd, rest @ ..] if cmd == "window" => window(rest),
        [cmd, rest @ ..] if cmd == "check-config" => check_config(rest),
        _ => Err("usage: product-media inspect IMAGE | extract IMAGE PATH OUT | install BASE OUT ... | window IMAGE OUT | check-config IMAGE CORE_ELF".into()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("product-media: {e}");
            ExitCode::FAILURE
        }
    }
}
