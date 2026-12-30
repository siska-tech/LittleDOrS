use std::{cell::RefCell, fs, hint::black_box, time::Instant};

use littledors_runtime::{APP_BASE, APP_BYTES, Kind, boot::service_id};
use littledors_sdk::STEP;
use littledors_storage::{GEOMETRY, Vfs, VirtualFlash, legacy_options};
use littlefs_rust::ImageBuilder;

use crate::{Native, Result, SimDisk, System, debug, read_file, service_dispatch};

pub fn run(path: &str) -> Result<()> {
    const TURNS: usize = 1000;
    const TRANSFER: usize = 128 * 1024;
    let image = fs::read(path).map_err(debug)?;
    let disk = SimDisk(RefCell::new(
        VirtualFlash::from_image(&image).map_err(debug)?,
    ));
    let mut system = System::boot_with_sd(&disk, false, None);
    if let Some(error) = system.recovery {
        return Err(error);
    }
    let app = read_file(&mut system.vfs, "/bin/hello.xap", APP_BYTES)?;
    let start = Instant::now();
    for _ in 0..TURNS {
        black_box(Native::load(&app, Kind::App, APP_BASE, APP_BYTES)?);
    }
    println!(
        "loader: {:.3} us/parse+allocate+load (n={TURNS})",
        start.elapsed().as_secs_f64() * 1e6 / TURNS as f64
    );

    let id = service_id("timer.xsv");
    let start = Instant::now();
    for _ in 0..TURNS {
        black_box(
            system
                .registry
                .call(id, 1, 0, |id, op, arg| {
                    service_dispatch(&mut system.services, id, op, arg)
                })
                .map_err(debug)?,
        );
    }
    println!(
        "IPC: {:.3} us/registry+Thumb TIMER call (n={TURNS})",
        start.elapsed().as_secs_f64() * 1e6 / TURNS as f64
    );

    let mut app = Native::load(&app, Kind::App, APP_BASE, APP_BYTES)?;
    let start = Instant::now();
    for _ in 0..TURNS {
        if app.invoke(0, STEP, 0, |_, _, bytes| {
            black_box(bytes);
            0
        })? != 0
        {
            return Err("HELLO returned an error".into());
        }
    }
    println!(
        "simulator: {:.3} us/Thumb HELLO STEP (n={TURNS})",
        start.elapsed().as_secs_f64() * 1e6 / TURNS as f64
    );

    let mut builder = ImageBuilder::new_with_options(GEOMETRY, legacy_options()).map_err(debug)?;
    builder
        .add_ctz_file("/transfer", &vec![0x3c; TRANSFER])
        .map_err(debug)?;
    let image = builder.build().map_err(debug)?;
    let mut vfs = Vfs::new();
    vfs.mount_image(&image).map_err(debug)?;
    let start = Instant::now();
    const READS: usize = 12;
    for _ in 0..READS {
        let bytes = read_file(&mut vfs, "/transfer", TRANSFER)?;
        if bytes.len() != TRANSFER || bytes.last() != Some(&0x3c) {
            return Err("VFS measurement contents mismatch".into());
        }
        black_box(bytes);
    }
    println!(
        "VFS: {:.2} MiB/s ({} x {} B, 512 B chunks)",
        (TRANSFER * READS) as f64 / (1024.0 * 1024.0) / start.elapsed().as_secs_f64(),
        READS,
        TRANSFER
    );
    Ok(())
}
