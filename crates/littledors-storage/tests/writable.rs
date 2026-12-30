use littledors_storage::{
    BLOCK_COUNT, BLOCK_SIZE, Error, FlashFault, FlashStats, IMAGE_SIZE, VirtualFlash,
    WritableVolume, mount_legacy_image,
};

#[test]
fn virtual_volume_supports_writable_operations_across_remounts() {
    let mut volume = WritableVolume::format().unwrap();
    let empty = volume.free_space().unwrap();
    assert_eq!(empty.used_blocks + empty.free_blocks, BLOCK_COUNT);
    assert_eq!(empty.unallocated_bytes, empty.free_blocks * BLOCK_SIZE);

    volume.mkdir("/parent").unwrap();
    volume.mkdir(r"/parent\nested").unwrap();
    assert_eq!(
        volume.rename("/parent", "/parent/./nested/moved"),
        Err(Error::InvalidPath)
    );
    volume.create("/parent/nested/file", b"").unwrap();
    assert_eq!(
        volume.create("/parent/nested/file", b"no"),
        Err(Error::AlreadyExists)
    );
    let path = "/parent/nested/file";
    let expected = vec![0x55; 3 * BLOCK_SIZE + 7];
    volume.write(path, &expected).unwrap();
    volume.append(path, b"tail").unwrap();
    assert_eq!(&volume.read_file(path).unwrap()[expected.len()..], b"tail");
    assert!(volume.free_space().unwrap().free_blocks < empty.free_blocks);
    assert_eq!(
        volume.truncate(path, IMAGE_SIZE + 1),
        Err(Error::FileTooLarge)
    );
    volume.truncate(path, BLOCK_SIZE + 11).unwrap();
    volume.truncate(path, BLOCK_SIZE + 13).unwrap();
    volume.rename(path, "/parent/new").unwrap();
    assert_eq!(volume.stat(path), Err(Error::NotFound));

    let image = volume.finish().unwrap();
    let mut volume = WritableVolume::mount(&image).unwrap();
    let result = volume.read_file("/parent/new").unwrap();
    assert_eq!(&result[..BLOCK_SIZE + 11], &expected[..BLOCK_SIZE + 11]);
    assert_eq!(&result[BLOCK_SIZE + 11..], [0, 0]);
    assert_eq!(volume.remove("/parent"), Err(Error::NotEmpty));
    volume.remove("/parent/new").unwrap();
    volume.remove("/parent/nested").unwrap();
    volume.remove("/parent").unwrap();
    let image = volume.finish().unwrap();
    let fs = mount_legacy_image(&image).unwrap();
    assert!(fs.root_entries().unwrap().is_empty());
    assert_eq!(
        fs.used_blocks()
            .unwrap()
            .iter()
            .filter(|&&used| used)
            .count(),
        empty.used_blocks
    );
}

#[test]
fn cannot_mount_blank_or_bad_geometry_as_writable() {
    for size in [IMAGE_SIZE - 1, IMAGE_SIZE, IMAGE_SIZE + 1] {
        let bytes = vec![0xff; size];
        assert!(WritableVolume::mount(&bytes).is_err());
        assert!(bytes.iter().all(|&byte| byte == 0xff));
    }
}

#[test]
fn full_volume_preserves_existing_files_and_reuses_space_after_remount() {
    let mut volume = WritableVolume::format().unwrap();
    volume.mkdir("/data").unwrap();
    volume.create("/data/anchor", b"unmodified").unwrap();
    let chunk = vec![0xb7; 16 * BLOCK_SIZE];
    let mut filled = 0;
    for index in 0..BLOCK_COUNT {
        let path = format!("/data/chunk{index}");
        match volume.write(&path, &chunk) {
            Ok(()) => filled += 1,
            Err(Error::NoSpace) => break,
            Err(error) => panic!("unexpected fill result at {path}: {error:?}"),
        }
    }
    assert!(filled > 0 && filled < BLOCK_COUNT);

    let image = volume.finish().unwrap();
    let mut recovered = WritableVolume::mount(&image).unwrap();
    assert_eq!(recovered.read_file("/data/anchor").unwrap(), b"unmodified");
    assert_eq!(recovered.read_file("/data/chunk0").unwrap(), chunk);
    recovered.remove("/data/chunk0").unwrap();
    recovered
        .create("/data/reused", &chunk[..BLOCK_SIZE])
        .unwrap();

    let image = recovered.finish().unwrap();
    let fs = mount_legacy_image(&image).unwrap();
    assert_eq!(fs.read_file("/data/reused").unwrap(), &chunk[..BLOCK_SIZE]);
    assert_eq!(fs.read_file("/data/anchor").unwrap(), b"unmodified");
}

fn baseline() -> Vec<u8> {
    let mut volume = WritableVolume::format().unwrap();
    volume.mkdir("/data").unwrap();
    volume.create("/data/anchor", b"unmodified").unwrap();
    volume
        .write("/data/state", &vec![0x55; 2 * BLOCK_SIZE + 11])
        .unwrap();
    let mut image = volume.finish().unwrap();

    // Leave stale bytes in unallocated blocks, so torn erase is distinguishable
    // from an already erased block.
    let used = mount_legacy_image(&image).unwrap().used_blocks().unwrap();
    for (block, allocated) in image.chunks_mut(BLOCK_SIZE).zip(used) {
        if !allocated {
            block.fill(0x33);
        }
    }
    image
}

#[test]
fn interrupted_cross_directory_file_rename_keeps_one_complete_name() {
    let mut volume = WritableVolume::format().unwrap();
    volume.mkdir("/source").unwrap();
    volume.mkdir("/destination").unwrap();
    let payload = vec![0x55; 2 * BLOCK_SIZE + 11];
    volume.create("/source/module", &payload).unwrap();
    let image = volume.finish().unwrap();
    let rename = |boundary| {
        let mut flash = VirtualFlash::from_image(&image).unwrap();
        if let Some(boundary) = boundary {
            flash.arm_after(FlashFault::PowerCut, boundary);
        }
        let mut volume = WritableVolume::mount_flash(flash).unwrap();
        let result = volume
            .rename("/source/module", "/destination/module")
            .and_then(|()| volume.sync());
        (volume.into_flash(), result)
    };
    let (clean, result) = rename(None);
    result.unwrap();
    let mut outcomes = [false; 2];
    for boundary in 0..clean.stats().write_boundaries() {
        let (mut flash, result) = rename(Some(boundary));
        flash.power_cycle();
        let volume = WritableVolume::mount_flash(flash).unwrap();
        let source = volume.read_file("/source/module");
        let destination = volume.read_file("/destination/module");
        for copy in [&source, &destination] {
            match copy {
                Ok(bytes) => assert_eq!(bytes, &payload),
                Err(error) => assert_eq!(*error, Error::NotFound),
            }
        }
        assert_ne!(source.is_ok(), destination.is_ok(), "boundary {boundary}");
        assert!(result.is_err());
        outcomes[usize::from(destination.is_ok())] = true;
    }
    assert_eq!(outcomes, [true, true]);
}

fn update(
    image: &[u8],
    fault: Option<(FlashFault, usize)>,
    payload: &[u8],
) -> (VirtualFlash, bool) {
    let mut flash = VirtualFlash::from_image(image).unwrap();
    if let Some((fault, after)) = fault {
        flash.arm_after(fault, after);
    }
    let mut volume = WritableVolume::mount_flash(flash).unwrap();
    let succeeded = volume
        .write("/data/state", payload)
        .and_then(|()| volume.sync())
        .is_ok();
    (volume.into_flash(), succeeded)
}

fn check_after_fault(
    mut flash: VirtualFlash,
    succeeded: bool,
    replacement: &[u8],
    fault: FlashFault,
    boundary: usize,
) {
    flash.power_cycle();
    let recovered = WritableVolume::mount_flash(flash).unwrap();
    let state = recovered.read_file("/data/state").unwrap();
    let old = state.len() == 2 * BLOCK_SIZE + 11 && state.iter().all(|&byte| byte == 0x55);
    let new = state == replacement;
    assert!(
        old || new,
        "{fault:?} before boundary {boundary}: invalid state"
    );
    assert!(
        !succeeded || new,
        "{fault:?} before boundary {boundary}: successful but stale"
    );
    assert_eq!(recovered.read_file("/data/anchor").unwrap(), b"unmodified");
}

#[test]
fn power_loss_sweeps_program_erase_and_sync_boundaries() {
    let image = baseline();
    let replacement = vec![0xb5; 3 * BLOCK_SIZE + 15];
    let (clean, succeeded) = update(&image, None, &replacement);
    assert!(succeeded);
    let stats: FlashStats = clean.stats();
    assert!(stats.programs > 3 && stats.erases > 2 && stats.syncs > 0);

    let mut replays = 0;
    for (fault, count) in [
        (FlashFault::PowerCut, stats.write_boundaries()),
        (FlashFault::TornProgram { bytes: 1 }, stats.programs),
        (FlashFault::TornProgram { bytes: 128 }, stats.programs),
        (FlashFault::TornProgram { bytes: 255 }, stats.programs),
        (FlashFault::TornErase { bytes: 1 }, stats.erases),
        (FlashFault::TornErase { bytes: 2048 }, stats.erases),
        (FlashFault::TornErase { bytes: 4095 }, stats.erases),
        (FlashFault::EraseFailure, stats.erases),
    ] {
        for boundary in 0..count {
            let (flash, succeeded) = update(&image, Some((fault, boundary)), &replacement);
            if fault != FlashFault::EraseFailure {
                assert!(
                    !succeeded,
                    "{fault:?} did not interrupt boundary {boundary}"
                );
            }
            check_after_fault(flash, succeeded, &replacement, fault, boundary);
            replays += 1;
        }
    }
    eprintln!("{stats:?}, {replays} fault replays");
}
