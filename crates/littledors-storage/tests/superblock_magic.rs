//! LFS-7.1: the old-volume guard recognises both superblock forms seen on
//! devices (magic at byte 8 and at byte 12).

use littledors_storage::{SUPERBLOCK_PROBE_BYTES, has_superblock_magic};

fn hex(text: &str) -> Vec<u8> {
    (0..text.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(&text[at..at + 2], 16).unwrap())
        .collect()
}

#[test]
fn oracle_format_magic_at_byte_8() {
    // LittleFS C v2.11.3 `lfs_format` (littlecore-littlefs fixtures, seed.img).
    let head = hex("01000000f00ffff76c6974746c6566732fe00010010002000010000040010000");
    assert_eq!(&head[8..16], b"littlefs");
    assert!(has_superblock_magic(&head));
}

#[test]
fn image_builder_magic_at_byte_12() {
    // LittleDOʳS image builder (target/foundation/standalone.img): a CREATE
    // tag precedes the SUPERBLOCK tag.
    let head = hex("01000000bfefffff4fe000086c6974746c6566732fe000100100020000100000");
    assert_eq!(&head[12..20], b"littlefs");
    assert!(has_superblock_magic(&head));
    // The LFS-6.1 check (exactly byte 8) missed this form.
    assert_ne!(&head[8..16], b"littlefs");
}

#[test]
fn erased_directory_and_late_magic_are_not_superblocks() {
    assert!(!has_superblock_magic(&[0xff; 64]));
    // A directory commit (block 2 of the image-builder fixture).
    let dir = hex("01000000bfefffff4000000b636f756e7465722e78737620");
    assert!(!has_superblock_magic(&dir));
    // The name outside the probed window is not counted.
    let mut late = vec![0u8; SUPERBLOCK_PROBE_BYTES];
    late.extend_from_slice(b"littlefs");
    assert!(!has_superblock_magic(&late));
    assert!(!has_superblock_magic(b"littlef"));
}
