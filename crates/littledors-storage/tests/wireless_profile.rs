//! Phase 11 M1.5 host qualification for the experimental 2 MiB Pico W
//! `WIRELESS` Flash profile (Core 256 KiB / LittleFS 1,280 KiB [320 blocks] /
//! XIP+Firmware 512 KiB) while preserving `LEGACY` (`CORE_256K`, 448 blocks).
//!
//! Host-only simulation on RAM images; never touches real Flash or devices.

use littledors_storage::lfs_core::streaming::{Error as CoreError, Geometry, ReadDevice, StreamingFs};
use littledors_storage::flash_layout::{
    CORE_256K, FS_BLOCK_SIZE, FlashLayout, PARTITION_END, WIRELESS_2M_EXP, WIRELESS_FW_BYTES,
    WIRELESS_FW_OFFSET, WIRELESS_META_BYTES, WIRELESS_META_OFFSET, WIRELESS_XIP_BYTES,
    WIRELESS_XIP_OFFSET,
};
use littledors_storage::relayout::{mount, relayout};
use littledors_storage::{Config, Filesystem, RamBlockDevice, legacy_options};

struct Slice<'a>(&'a [u8]);

impl ReadDevice for Slice<'_> {
    type Error = ();
    fn read(&mut self, block: u32, offset: u32, output: &mut [u8]) -> Result<(), ()> {
        let start = block as usize * FS_BLOCK_SIZE as usize + offset as usize;
        output.copy_from_slice(self.0.get(start..start + output.len()).ok_or(())?);
        Ok(())
    }
}

fn core_mount(image: &[u8], layout: FlashLayout) -> Result<(), CoreError> {
    let geometry = Geometry {
        block_size: FS_BLOCK_SIZE,
        block_count: layout.fs_blocks,
    };
    StreamingFs::<_, 128>::mount(Slice(image), geometry).map(|_| ())
}

/// 64-byte A/B dual-sector metadata header (`LDWP`) for `WIRELESS_2M_EXP`.
const META_MAGIC: &[u8; 4] = b"LDWP";
const META_VERSION: u16 = 1;
const META_BYTES: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct WirelessMeta {
    generation: u32,
    lfs_blocks: u32,
    active_xip_mask: u32,
    xip_crc32: u32,
    fw_bytes: u32,
    fw_crc32: u32,
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &b in bytes {
        crc ^= u32::from(b);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xedb8_8320 & mask);
        }
    }
    !crc
}

impl WirelessMeta {
    fn encode(&self) -> [u8; META_BYTES] {
        let mut out = [0u8; META_BYTES];
        out[0..4].copy_from_slice(META_MAGIC);
        out[4..6].copy_from_slice(&META_VERSION.to_le_bytes());
        out[8..12].copy_from_slice(&self.generation.to_le_bytes());
        out[12..16].copy_from_slice(&self.lfs_blocks.to_le_bytes());
        out[16..20].copy_from_slice(&self.active_xip_mask.to_le_bytes());
        out[20..24].copy_from_slice(&self.xip_crc32.to_le_bytes());
        out[24..28].copy_from_slice(&self.fw_bytes.to_le_bytes());
        out[28..32].copy_from_slice(&self.fw_crc32.to_le_bytes());
        let sum = crc32(&out[..60]);
        out[60..64].copy_from_slice(&sum.to_le_bytes());
        out
    }

    fn decode(raw: &[u8]) -> Option<Self> {
        if raw.len() < META_BYTES || &raw[0..4] != META_MAGIC {
            return None;
        }
        let ver = u16::from_le_bytes([raw[4], raw[5]]);
        if ver != META_VERSION {
            return None;
        }
        let expected = u32::from_le_bytes(raw[60..64].try_into().ok()?);
        if crc32(&raw[..60]) != expected {
            return None;
        }
        let generation = u32::from_le_bytes(raw[8..12].try_into().ok()?);
        let lfs_blocks = u32::from_le_bytes(raw[12..16].try_into().ok()?);
        if generation == 0 || lfs_blocks != WIRELESS_2M_EXP.fs_blocks {
            return None;
        }
        Some(Self {
            generation,
            lfs_blocks,
            active_xip_mask: u32::from_le_bytes(raw[16..20].try_into().ok()?),
            xip_crc32: u32::from_le_bytes(raw[20..24].try_into().ok()?),
            fw_bytes: u32::from_le_bytes(raw[24..28].try_into().ok()?),
            fw_crc32: u32::from_le_bytes(raw[28..32].try_into().ok()?),
        })
    }
}

/// Select the newest valid generation from A/B dual metadata sectors.
fn select_meta(slot_a: &[u8], slot_b: &[u8]) -> Option<(usize, WirelessMeta)> {
    match (WirelessMeta::decode(slot_a), WirelessMeta::decode(slot_b)) {
        (Some(a), Some(b)) => {
            if b.generation > a.generation {
                Some((1, b))
            } else {
                Some((0, a))
            }
        }
        (Some(a), None) => Some((0, a)),
        (None, Some(b)) => Some((1, b)),
        (None, None) => None,
    }
}

fn format_legacy_volume(files: &[(&str, &[u8])]) -> Vec<u8> {
    let cfg = Config {
        block_size: FS_BLOCK_SIZE as usize,
        block_count: CORE_256K.fs_blocks as usize,
    };
    let mut dev = RamBlockDevice::new_erased(cfg).unwrap();
    Filesystem::format_device_with_options(&mut dev, legacy_options()).unwrap();
    let mut fs = Filesystem::mount_device_mut_with_options(dev, legacy_options()).unwrap();
    fs.create_dir("/sys").unwrap();
    for &(path, data) in files {
        fs.create_file(path, data).unwrap();
    }
    fs.sync().unwrap();
    fs.into_device().as_bytes().to_vec()
}

#[test]
fn wireless_2m_profile_separates_448_and_320_media_and_supports_backup_restore_and_rollback() {
    let config_sys = b"SHELL=/sys/shell.xap\nSERVICE=/sys/wifi.xsv\n";
    let user_note = b"LittleDOrS Phase 11 M1.5 backup integrity payload";
    let legacy_img = format_legacy_volume(&[
        ("/CONFIG.SYS", config_sys),
        ("/sys/note.txt", user_note),
    ]);

    // 1. Safe distinction: 448-block legacy media is rejected by WIRELESS (320 blocks)
    // on both host relayout::mount and firmware StreamingFs::mount.
    assert!(mount(&legacy_img, CORE_256K).is_ok());
    core_mount(&legacy_img, CORE_256K).unwrap();
    assert!(mount(&legacy_img[..WIRELESS_2M_EXP.fs_bytes() as usize], WIRELESS_2M_EXP).is_err());
    assert_eq!(
        core_mount(&legacy_img[..WIRELESS_2M_EXP.fs_bytes() as usize], WIRELESS_2M_EXP),
        Err(CoreError::GeometryMismatch)
    );

    // 2. Host-side migration (backup tree -> new 320-block image -> full byte-for-byte check).
    let (wireless_img, report) = relayout(&legacy_img, CORE_256K, WIRELESS_2M_EXP).unwrap();
    assert_eq!(wireless_img.len(), 320 * 4096);
    assert_eq!(report.files, 2);
    assert_eq!(report.bytes, config_sys.len() + user_note.len());

    // 3. Safe distinction in reverse: 320-block WIRELESS media (even padded to 448 blocks)
    // is rejected by LEGACY (448 blocks) on both host and firmware mounts.
    assert!(mount(&wireless_img, WIRELESS_2M_EXP).is_ok());
    core_mount(&wireless_img, WIRELESS_2M_EXP).unwrap();
    let mut padded = wireless_img.clone();
    padded.resize(CORE_256K.fs_bytes() as usize, 0xff);
    assert!(mount(&padded, CORE_256K).is_err());
    assert_eq!(core_mount(&padded, CORE_256K), Err(CoreError::GeometryMismatch));

    // 4. Rollback to LEGACY (448 blocks) preserves every file byte-for-byte.
    let (rolled_back, rb_report) = relayout(&wireless_img, WIRELESS_2M_EXP, CORE_256K).unwrap();
    assert_eq!(rolled_back.len(), 448 * 4096);
    assert_eq!(rb_report.files, report.files);
    assert_eq!(rb_report.bytes, report.bytes);
    let rb_fs = mount(&rolled_back, CORE_256K).unwrap();
    assert_eq!(rb_fs.read_file("/CONFIG.SYS").unwrap(), config_sys);
    assert_eq!(rb_fs.read_file("/sys/note.txt").unwrap(), user_note);

    // 5. Capacity enforcement: a 448-block volume carrying > 1,280 KiB refuses migration
    // cleanly without emitting a truncated/corrupt image.
    let huge = vec![0x5Au8; 1_320 * 1024];
    let oversized_legacy = format_legacy_volume(&[("/big.bin", &huge)]);
    assert!(relayout(&oversized_legacy, CORE_256K, WIRELESS_2M_EXP).is_err());
}

#[test]
fn wireless_2m_ab_metadata_crc_generation_and_power_loss_recovery() {
    // Region geometry invariants (exact 2 MiB partition with zero overlap).
    assert_eq!(CORE_256K.core_bytes, 256 * 1024);
    assert_eq!(WIRELESS_2M_EXP.fs_bytes(), 1_280 * 1024);
    assert_eq!(
        WIRELESS_META_BYTES + WIRELESS_XIP_BYTES + WIRELESS_FW_BYTES,
        512 * 1024
    );
    assert_eq!(WIRELESS_FW_OFFSET + WIRELESS_FW_BYTES, PARTITION_END);
    assert_eq!(WIRELESS_FW_BYTES, 256 * 1024); // Fits LDW1 Wi-Fi+CLM+NVRAM+BT (239,228 B = 59 sectors)

    let mut slot_a = [0xffu8; 4096];
    let mut slot_b = [0xffu8; 4096];
    assert_eq!(select_meta(&slot_a, &slot_b), None);

    // Commit generation 1 to Slot A.
    let g1 = WirelessMeta {
        generation: 1,
        lfs_blocks: 320,
        active_xip_mask: 0b001,
        xip_crc32: 0x1122_3344,
        fw_bytes: 233_000,
        fw_crc32: 0x5566_7788,
    };
    slot_a[..META_BYTES].copy_from_slice(&g1.encode());
    assert_eq!(select_meta(&slot_a, &slot_b), Some((0, g1)));

    // Simulate power loss mid-write while updating Slot B to generation 2:
    // torn write at every possible byte prefix must deterministically fall back to Slot A (gen 1).
    let g2 = WirelessMeta {
        generation: 2,
        lfs_blocks: 320,
        active_xip_mask: 0b011,
        xip_crc32: 0xaabb_ccdd,
        fw_bytes: 239_228,
        fw_crc32: 0x9988_7766,
    };
    let g2_enc = g2.encode();
    for cut in 0..META_BYTES {
        slot_b.fill(0xff);
        slot_b[..cut].copy_from_slice(&g2_enc[..cut]);
        assert_eq!(
            select_meta(&slot_a, &slot_b),
            Some((0, g1)),
            "torn write at byte {cut} must fall back to generation 1"
        );
    }

    // Complete write of Slot B -> generation 2 becomes active.
    slot_b[..META_BYTES].copy_from_slice(&g2_enc);
    assert_eq!(select_meta(&slot_a, &slot_b), Some((1, g2)));

    // Single-bit corruption in Slot B falls back cleanly to Slot A (gen 1).
    slot_b[20] ^= 0x01;
    assert_eq!(select_meta(&slot_a, &slot_b), Some((0, g1)));

    // Both slots corrupted -> fail-closed (None).
    slot_a[60] ^= 0x80;
    assert_eq!(select_meta(&slot_a, &slot_b), None);

    // Check offset ordering explicitly.
    assert!(WIRELESS_META_OFFSET < WIRELESS_XIP_OFFSET && WIRELESS_XIP_OFFSET < WIRELESS_FW_OFFSET);
}

#[test]
fn wireless_2m_mid_migration_power_loss_refuses_mount_and_recovers_from_backup() {
    let payload = b"critical user config preserved across interrupted migration";
    let backup_legacy = format_legacy_volume(&[("/CONFIG.SYS", payload)]);
    let (target_wireless, _) = relayout(&backup_legacy, CORE_256K, WIRELESS_2M_EXP).unwrap();

    // Case 1: Power loss after erasing block 0 and writing only 16 bytes (before CRC).
    // Both WIRELESS (320) and LEGACY (448) must refuse the torn superblock cleanly (never auto-format).
    let mut torn_b0 = backup_legacy.clone();
    torn_b0[..4096].fill(0xff);
    torn_b0[..16].copy_from_slice(&target_wireless[..16]);
    assert!(matches!(
        core_mount(&torn_b0[..WIRELESS_2M_EXP.fs_bytes() as usize], WIRELESS_2M_EXP),
        Err(CoreError::Corrupt | CoreError::GeometryMismatch)
    ));
    assert!(core_mount(&torn_b0, CORE_256K).is_err());

    // Case 2: Power loss after erasing both root blocks (0 & 1) and tearing block 0 mid-write.
    // Both LEGACY (448) and WIRELESS (320) must fail cleanly (no silent auto-format).
    let mut torn_both = backup_legacy.clone();
    torn_both[..8192].fill(0xff);
    torn_both[..16].copy_from_slice(&target_wireless[..16]);
    assert!(core_mount(&torn_both, CORE_256K).is_err());
    assert!(core_mount(&torn_both[..WIRELESS_2M_EXP.fs_bytes() as usize], WIRELESS_2M_EXP).is_err());

    // Recovery option A: complete migration by re-flashing the host-built 320-block image.
    let recovered_wireless = target_wireless.clone();
    core_mount(&recovered_wireless, WIRELESS_2M_EXP).unwrap();
    assert_eq!(
        mount(&recovered_wireless, WIRELESS_2M_EXP)
            .unwrap()
            .read_file("/CONFIG.SYS")
            .unwrap(),
        payload
    );

    // Recovery option B: roll back to 448-block LEGACY using the untouched host backup.
    core_mount(&backup_legacy, CORE_256K).unwrap();
    assert_eq!(
        mount(&backup_legacy, CORE_256K)
            .unwrap()
            .read_file("/CONFIG.SYS")
            .unwrap(),
        payload
    );
}
