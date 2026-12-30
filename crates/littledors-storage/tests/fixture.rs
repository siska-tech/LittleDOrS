use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::{fs, io::Write};

use littledors_storage::{
    BLOCK_SIZE, Error, FLASH_OFFSET, FileType, FlashBlockDevice, GEOMETRY, IMAGE_SIZE, Vfs,
    backup_payload, legacy_options, mount_legacy_image,
};
use littlefs_rust::ImageBuilder;

fn synthetic_image() -> (Vec<u8>, String, Vec<u8>) {
    let long_path = format!("/nested/deeper/{}", "x".repeat(255));
    let contents: Vec<_> = (0..128 * 1024).map(|i| (i % 251) as u8).collect();
    let mut builder = ImageBuilder::new_with_options(GEOMETRY, legacy_options()).unwrap();
    builder.create_dir("/nested").unwrap();
    builder.create_dir("/nested/deeper").unwrap();
    builder.add_inline_file("/empty", b"").unwrap();
    builder.add_inline_file(&long_path, b"long").unwrap();
    builder.add_ctz_file("/nested/large", &contents).unwrap();
    (builder.build().unwrap(), long_path, contents)
}

#[test]
fn mounts_nested_empty_long_and_large_files() {
    let (image, long_path, contents) = synthetic_image();
    let filesystem = mount_legacy_image(&image).unwrap();
    let root = filesystem.read_dir("/").unwrap();
    assert_eq!(root.len(), 2);
    assert!(
        root.iter()
            .any(|entry| entry.name == "nested" && entry.ty == FileType::Dir)
    );
    assert_eq!(filesystem.read_file("/empty").unwrap(), b"");
    assert_eq!(filesystem.read_file(&long_path).unwrap(), b"long");
    assert_eq!(filesystem.read_file("/nested/large").unwrap(), contents);
    let mut chunk = [0; 19];
    let offset = BLOCK_SIZE - 4;
    assert_eq!(
        filesystem
            .read_file_at("/nested/large", offset, &mut chunk)
            .unwrap(),
        chunk.len()
    );
    assert_eq!(chunk, contents[offset..offset + chunk.len()]);
    assert_eq!(filesystem.stat("/nested/missing"), Err(Error::NotFound));
}

#[test]
fn rejects_uninitialized_corrupt_and_wrong_length_images() {
    assert!(mount_legacy_image(&vec![0xff; IMAGE_SIZE]).is_err());
    let (mut image, _, _) = synthetic_image();
    assert!(matches!(
        mount_legacy_image(&image[..IMAGE_SIZE - 1]),
        Err(Error::InvalidConfig)
    ));
    image[..2 * BLOCK_SIZE].fill(0);
    assert!(mount_legacy_image(&image).is_err());
    image.push(0);
    assert!(matches!(
        mount_legacy_image(&image),
        Err(Error::InvalidConfig)
    ));
}

#[test]
fn reads_consistent_state_across_torn_inline_commit() {
    let mut builder = ImageBuilder::new_with_options(GEOMETRY, legacy_options()).unwrap();
    builder.add_inline_file("/state", b"old state").unwrap();
    let mut interrupted = builder.build().unwrap();
    builder.update_inline_file("/state", b"new state").unwrap();
    let committed = builder.build().unwrap();

    let changed: Vec<_> = interrupted
        .iter()
        .zip(&committed)
        .enumerate()
        .filter_map(|(offset, (&old, &new))| (old != new).then_some(offset))
        .collect();
    assert!(changed.len() > 1);
    assert!(changed.iter().all(|&offset| offset < 2 * BLOCK_SIZE));

    let read_state = |image: &[u8]| {
        mount_legacy_image(image)
            .unwrap()
            .read_file("/state")
            .unwrap()
    };
    assert_eq!(read_state(&interrupted), b"old state");
    for offset in changed {
        assert_eq!(interrupted[offset] & committed[offset], committed[offset]);
        interrupted[offset] = committed[offset];
        let state = read_state(&interrupted);
        assert!(
            state == b"old state" || state == b"new state",
            "torn byte {offset}"
        );
    }
    assert_eq!(read_state(&interrupted), b"new state");
}

#[test]
#[ignore = "requires physical LittleDOS backup from existing checkout"]
fn validates_physical_backup_and_rejects_bad_crc() {
    let mut backup = fs::read(legacy_path(
        "development/0.90/physical-kab/restored-readback.k65bk1",
    ))
    .unwrap();
    assert!(mount_legacy_image(backup_payload(&backup).unwrap()).is_ok());
    backup[12345] ^= 1;
    assert_eq!(backup_payload(&backup), Err(Error::Corrupt));
}

fn legacy_path(relative: &str) -> PathBuf {
    std::env::var_os("LITTLEDOS_SOURCE")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../LittleDOS"))
        .join(relative)
}

#[test]
#[ignore = "requires existing LittleDOS WP-42 evidence checkout"]
fn reads_littledos_wp42_evidence() {
    let evidence = legacy_path("work-packets/WP-42-recovery/equal-read.VoD1U3ty/post");
    let path = evidence.join("fixture.img");
    let image = fs::read(&path).unwrap();
    let filesystem = mount_legacy_image(&image).unwrap();
    let expected = fs::read(evidence.join("hello.bin")).unwrap();
    assert_eq!(filesystem.read_file("/hello.bin").unwrap(), expected);

    let tool = env!("CARGO_BIN_EXE_littledors-image");
    let listing = Command::new(tool)
        .arg(&path)
        .args(["dir", "/"])
        .output()
        .unwrap();
    assert!(listing.status.success());
    assert!(
        String::from_utf8(listing.stdout)
            .unwrap()
            .contains("\"hello.bin\"")
    );
    let contents = Command::new(tool)
        .arg(&path)
        .args(["type", "/hello.bin"])
        .output()
        .unwrap();
    assert!(contents.status.success());
    assert_eq!(contents.stdout, expected);
}

#[test]
#[ignore = "requires separately compiled C oracle and an existing C image"]
fn matches_reference_c_in_both_directions() {
    let oracle = std::env::var_os("LITTLEDOS_C_ORACLE").expect("set LITTLEDOS_C_ORACLE");
    let path = std::env::var_os("LITTLEDOS_C_IMAGE").expect("set LITTLEDOS_C_IMAGE");

    let (rust_image, _, _) = synthetic_image();
    for (name, image) in [
        ("legacy", fs::read(path).unwrap()),
        ("synthetic", rust_image),
    ] {
        let partition = if image.len() == IMAGE_SIZE {
            &image
        } else {
            backup_payload(&image).unwrap()
        };
        let reader = |address: u32, out: &mut [u8]| {
            let start = (address - FLASH_OFFSET) as usize;
            out.copy_from_slice(&partition[start..start + out.len()]);
            Ok(())
        };
        let device = FlashBlockDevice::legacy(2 * 1024 * 1024, reader).unwrap();
        let mut vfs = Vfs::new();
        vfs.mount_device(&device).unwrap();
        let mut child = Command::new(&oracle)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(partition).unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success());
        let (directories, files, bytes) = compare_tree(&mut vfs, &output.stdout);
        println!("{name}: {directories} directories, {files} files, {bytes} content bytes");
    }
}

fn compare_tree(vfs: &mut Vfs<'_>, mut oracle_records: &[u8]) -> (usize, usize, usize) {
    use std::collections::BTreeSet;

    let mut expected_paths = BTreeSet::new();
    let (mut directories, mut files, mut bytes) = (0, 0, 0);
    while let Some((&kind, tail)) = oracle_records.split_first() {
        let separator = tail.iter().position(|&byte| byte == 0).unwrap();
        let path = std::str::from_utf8(&tail[..separator]).unwrap();
        let (size, tail) = tail[separator + 1..].split_at(4);
        let size = u32::from_le_bytes(size.try_into().unwrap()) as usize;
        let (contents, tail) = tail.split_at(size);
        oracle_records = tail;

        assert!(expected_paths.insert(path), "duplicate C record: {path}");
        let entry = vfs.stat(path).unwrap();
        match kind {
            b'D' => {
                assert_eq!(entry.ty, FileType::Dir, "{path}");
                assert_eq!(size, 0);
                directories += 1;
            }
            b'F' => {
                assert_eq!(entry.ty, FileType::File, "{path}");
                let handle = vfs.open(path).unwrap();
                let mut buffer = [0; 4096];
                for chunk in contents.chunks(buffer.len()) {
                    let read = vfs.read(handle, &mut buffer).unwrap();
                    assert_eq!(&buffer[..read], chunk, "content mismatch: {path}");
                }
                assert_eq!(vfs.read(handle, &mut buffer).unwrap(), 0);
                vfs.close(handle).unwrap();
                files += 1;
                bytes += size;
            }
            _ => panic!("unexpected C record type: {kind}"),
        }
    }

    let mut directories_to_visit = vec![String::new()];
    let mut visited = BTreeSet::new();
    while let Some(path) = directories_to_visit.pop() {
        vfs.read_dir(&path, |entry| {
            let resolved = format!("{path}/{}", entry.name);
            if entry.ty == FileType::Dir {
                directories_to_visit.push(resolved.clone());
            }
            assert!(visited.insert(resolved));
        })
        .unwrap();
    }
    assert_eq!(
        visited.iter().map(String::as_str).collect::<BTreeSet<_>>(),
        expected_paths
    );
    (directories, files, bytes)
}

#[test]
#[ignore = "requires writable C oracle and an existing C image"]
fn writable_roundtrip_with_reference_c() {
    use littledors_storage::WritableVolume;

    let oracle = std::env::var_os("LITTLEDOS_C_ORACLE").unwrap();
    let image = fs::read(std::env::var_os("LITTLEDOS_C_IMAGE").unwrap()).unwrap();
    let partition = if image.len() == IMAGE_SIZE {
        &image
    } else {
        backup_payload(&image).unwrap()
    };
    let run_oracle = |argument: Option<&str>, image: &[u8]| {
        let mut child = Command::new(&oracle)
            .args(argument)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(image).unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success());
        output.stdout
    };

    let c_image = run_oracle(Some("--mutate"), partition);
    assert_eq!(c_image.len(), IMAGE_SIZE);
    let mut rust = WritableVolume::mount(&c_image).unwrap();
    let path = "/phase3-c-oracle/output";
    let mut expected = (0..BLOCK_SIZE + 30)
        .map(|i| (i % 251) as u8)
        .collect::<Vec<_>>();
    assert!(
        rust.read_file(path).unwrap() == expected,
        "C-authored contents differ"
    );
    rust.append(path, b" from Rust").unwrap();
    expected.extend_from_slice(b" from Rust");
    rust.rename(path, "/phase3-c-oracle/final").unwrap();
    assert_eq!(rust.stat(path), Err(Error::NotFound));

    let rust_image = rust.finish().unwrap();
    assert!(
        mount_legacy_image(&rust_image)
            .unwrap()
            .read_file("/phase3-c-oracle/final")
            .unwrap()
            == expected,
        "Rust-written CTZ contents differ"
    );
    let c_records = run_oracle(None, &rust_image);
    let mut vfs = Vfs::new();
    vfs.mount_image(&rust_image).unwrap();
    let (dirs, files, bytes) = compare_tree(&mut vfs, &c_records);
    println!("C writable roundtrip: {dirs} directories, {files} files, {bytes} content bytes");
}
