//! Host-only model fixture (APP-21 S-12): add files to a copy of a product
//! medium through the same writable LittleFS path the Core uses, creating
//! missing directories. The bytes after the LittleFS region (XIP slot 0 and
//! the Immutable Asset Window) are copied unchanged. Never a release image.
//!
//! usage: model_fixture BASE OUT [SRC DEST]...
use littledors_storage::{IMAGE_SIZE, WritableVolume};
use std::fs;

fn main() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [base, out, pairs @ ..] = args.as_slice() else {
        return Err("usage: model_fixture BASE OUT [SRC DEST]...".into());
    };
    if pairs.len() % 2 != 0 || fs::metadata(out).is_ok() {
        return Err("SRC DEST pairs required; OUT must not exist".into());
    }
    let medium = fs::read(base).map_err(|e| format!("{base}: {e}"))?;
    if medium.len() < IMAGE_SIZE {
        return Err("base is smaller than the LittleFS region".into());
    }
    let mut volume =
        WritableVolume::mount(&medium[..IMAGE_SIZE]).map_err(|e| format!("mount: {e:?}"))?;
    for pair in pairs.chunks(2) {
        let (src, dest) = (&pair[0], &pair[1]);
        let mut at = 1;
        while let Some(i) = dest[at..].find('/') {
            let dir = &dest[..at + i];
            if volume.stat(dir).is_err() {
                volume
                    .mkdir(dir)
                    .map_err(|e| format!("mkdir {dir}: {e:?}"))?;
            }
            at += i + 1;
        }
        let data = fs::read(src).map_err(|e| format!("{src}: {e}"))?;
        volume
            .create(dest, &data)
            .map_err(|e| format!("create {dest}: {e:?}"))?;
        println!("{dest}: {} B", data.len());
    }
    let free = volume.free_space().map_err(|e| format!("free: {e:?}"))?;
    let mut image = volume.finish().map_err(|e| format!("sync: {e:?}"))?;
    image.extend_from_slice(&medium[IMAGE_SIZE..]);
    fs::write(out, &image).map_err(|e| format!("{out}: {e}"))?;
    println!(
        "LittleFS {} used, {} free; medium {} B",
        free.used_blocks,
        free.free_blocks,
        image.len()
    );
    Ok(())
}
