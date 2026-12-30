//! LFS-6.1 WP-01 (ADR 0010): host-only migration of a LittleFS partition
//! image between flash layout profiles.
//!
//! Input: a raw partition image of the source profile (for `core-256k` the
//! 1,835,008 bytes from flash offset `0x40000`, e.g. a host dump of
//! `0x10040000..0x10200000`). Output: a new raw partition image of the
//! target profile (for `core-512k` 1,572,864 bytes, to be written at flash
//! offset `0x80000`), containing the same tree, verified byte for byte.
//!
//! It never overwrites an existing file and never talks to a device.

#![forbid(unsafe_code)]

use std::env;
use std::fs;
use std::io::Write;
use std::process::ExitCode;

use littledors_storage::flash_layout::{CORE_256K, CORE_512K, FlashLayout, WIRELESS_2M_EXP};
use littledors_storage::relayout::relayout;

fn profile(name: &str) -> Result<FlashLayout, String> {
    [CORE_256K, CORE_512K, WIRELESS_2M_EXP]
        .into_iter()
        .find(|layout| layout.name == name)
        .ok_or_else(|| format!("unknown profile {name} (core-256k, core-512k, or wireless-2m-exp)"))
}

fn run() -> Result<(), String> {
    let args: Vec<String> = env::args().skip(1).collect();
    let (from, to, input, output) = match args.as_slice() {
        [input, output] => (CORE_256K, CORE_512K, input, output),
        [from, to, input, output] => (profile(from)?, profile(to)?, input, output),
        _ => {
            return Err(
                "usage: littledors-relayout [FROM TO] <source-partition.img> <new-partition.img>\n\
                 FROM/TO: core-256k | core-512k (default core-256k core-512k)"
                    .into(),
            );
        }
    };
    if from == to {
        return Err("source and target profile are the same".into());
    }
    let source = fs::read(input).map_err(|err| format!("read {input}: {err}"))?;
    if source.len() != from.fs_bytes() as usize {
        return Err(format!(
            "{input}: {} bytes, a {} partition is {} bytes (raw partition only)",
            source.len(),
            from.name,
            from.fs_bytes()
        ));
    }
    let (image, report) =
        relayout(&source, from, to).map_err(|err| format!("re-layout failed: {err:?}"))?;
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(output)
        .map_err(|err| format!("create {output} (never overwritten): {err}"))?;
    file.write_all(&image)
        .and_then(|()| file.sync_all())
        .map_err(|err| format!("write {output}: {err}"))?;
    println!(
        "{} -> {}: {} directories, {} files, {} bytes; verified; {} bytes for flash offset {:#x}",
        from.name,
        to.name,
        report.directories,
        report.files,
        report.bytes,
        image.len(),
        to.fs_offset
    );
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("{err}");
            ExitCode::FAILURE
        }
    }
}
