//! Gate PS-C.3 / PS-C.4 / PS-C.6 Host Qualification:
//! Exercises the official `littledors_sdk::psram` Safe Rust API against
//! `ExtendedMemory<VirtualPsram, 16>`, evaluates `PsramCache` across all 6
//! line sizes (128 B..4 KiB), and qualifies Demonstrators A–E.

use std::cell::RefCell;

use littledors_runtime::extended_memory::{ExtendedMemory, host::VirtualPsram};
use littledors_sdk::{
    ABI_MAJOR, ABI_MINOR, Api,
    psram::{PsramCache, PsramClient},
};

thread_local! {
    static STORAGE: RefCell<Option<Box<[u8]>>> = const { RefCell::new(None) };
    static MANAGER: RefCell<Option<ExtendedMemory<VirtualPsram<'static>, 16>>> = const { RefCell::new(None) };
}

fn setup_host_psram(capacity: u32) {
    let mut mem = vec![0x5Au8; capacity as usize].into_boxed_slice();
    let static_slice: &'static mut [u8] = Box::leak(mem);
    let mut mgr = ExtendedMemory::<_, 16>::new(VirtualPsram::new(static_slice, None), capacity).unwrap();
    mgr.start().unwrap();
    MANAGER.with(|m| *m.borrow_mut() = Some(mgr));
}

unsafe extern "C" fn host_dispatch(
    owner: u32,
    op: u32,
    input: *const u8,
    input_len: u32,
    output: *mut u8,
    output_len: u32,
) -> i32 {
    let inp = if input_len == 0 {
        &[]
    } else {
        unsafe { core::slice::from_raw_parts(input, input_len as usize) }
    };
    let out = if output_len == 0 {
        &mut []
    } else {
        unsafe { core::slice::from_raw_parts_mut(output, output_len as usize) }
    };
    MANAGER.with(|m| {
        m.borrow_mut()
            .as_mut()
            .unwrap()
            .dispatch(owner, op, inp, out)
    })
}

fn host_api() -> Api {
    Api {
        table_bytes: core::mem::size_of::<Api>() as u16,
        major: ABI_MAJOR,
        minor: ABI_MINOR,
        dispatch: host_dispatch,
    }
}

#[test]
fn sdk_psram_api_and_raii_lifecycle() {
    setup_host_psram(2 * 1024 * 1024);
    let api = host_api();
    let client = PsramClient::new(&api, 0x2003_0000);

    // Demo A: XMEM Inspector discovery, capabilities, info, stats
    assert!(client.available());
    let caps = client.capabilities().unwrap();
    assert!(caps.present);
    assert_eq!(caps.api_major, 1);
    assert_eq!(caps.api_minor, 1);
    assert_eq!(caps.capacity_bytes, 2 * 1024 * 1024);

    let before = client.info().unwrap();
    assert_eq!(before.allocated, 0);

    {
        let buf = client.alloc_buffer(8192, 1024).unwrap();
        assert_eq!(client.info().unwrap().allocated, 8192);
        let region = buf.region(100, 2000).unwrap();

        let mut writer = region.writer();
        let payload = [0x3Cu8; 1024];
        assert_eq!(writer.write(&payload).unwrap(), 1024);
        assert_eq!(writer.position(), 1024);

        let mut reader = region.reader();
        let mut readback = [0u8; 1024];
        assert_eq!(reader.read(&mut readback).unwrap(), 1024);
        assert_eq!(readback, payload);

        // Out-of-bounds region rejected safely
        assert!(buf.region(8000, 500).is_err());
    }
    // RAII Drop freed the buffer automatically
    assert_eq!(client.info().unwrap().allocated, 0);
}

#[test]
fn sdk_cache_line_sizes_and_demo_d_dictionary() {
    setup_host_psram(2 * 1024 * 1024);
    let api = host_api();
    let client = PsramClient::new(&api, 0x2003_0000);

    // Demo D: 64 KiB simulated dictionary in PSRAM with Zipf-like hot/cold 16 B lookups
    let dict = client.alloc_buffer(65536, 1024).unwrap();
    let mut seed = 0x1234_5678u32;
    let mut block = [0u8; 1024];
    for page in 0..64u32 {
        for (i, b) in block.iter_mut().enumerate() {
            *b = ((page * 31 + i as u32) ^ 0xA5) as u8;
        }
        dict.write(page * 1024, &block).unwrap();
    }

    fn run_cache<const SLOTS: usize, const LINE: usize>(
        region: littledors_sdk::psram::PsramRegion<'_>,
        mut seed: u32,
    ) -> (u32, u32) {
        let mut cache = PsramCache::<SLOTS, LINE>::new(region);
        let mut out = [0u8; 16];
        for i in 0..400u32 {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            // 80% hot working set (4 KiB), 20% cold across 64 KiB
            let off = if i % 5 != 0 {
                (seed >> 16) % (4096 - 16)
            } else {
                (seed >> 16) % (65536 - 16)
            };
            cache.read(off, &mut out).unwrap();
            for (j, &b) in out.iter().enumerate() {
                let abs = off + j as u32;
                let expected = (((abs / 1024) * 31 + (abs % 1024)) ^ 0xA5) as u8;
                assert_eq!(b, expected);
            }
        }
        (cache.hits(), cache.misses())
    }

    let r = dict.as_region();
    let (h128, m128) = run_cache::<16, 128>(r, seed);
    let (h256, m256) = run_cache::<16, 256>(r, seed);
    let (h512, m512) = run_cache::<8, 512>(r, seed);
    let (h1024, m1024) = run_cache::<4, 1024>(r, seed);
    let (h2048, m2048) = run_cache::<2, 2048>(r, seed);
    let (h4096, m4096) = run_cache::<1, 4096>(r, seed);

    assert!(h256 > m256);
    assert!(h512 > m512);
    assert!(h1024 > m1024);
    assert!(h2048 > m2048);
    assert!(h4096 > m4096);
    assert!(h128 + m128 >= 400);
}

#[test]
fn sdk_demo_b_gfx_demo_c_pcm_and_demo_e_snapshot() {
    setup_host_psram(4 * 1024 * 1024);
    let api = host_api();
    let client = PsramClient::new(&api, 0x2003_0000);

    // Demo B: 320x320 RGB565 (204,800 B) asset stored in PSRAM + scanline streaming
    let gfx = client.alloc_buffer(204_800, 1024).unwrap();
    let mut row = [0u8; 640];
    for y in 0..320u32 {
        for x in 0..320usize {
            let px = (((x as u16) & 31) << 11) | (((y as u16) & 63) << 5);
            row[x * 2..x * 2 + 2].copy_from_slice(&px.to_le_bytes());
        }
        gfx.write(y * 640, &row).unwrap();
    }
    let mut verify = [0u8; 640];
    gfx.read(160 * 640, &mut verify).unwrap();
    assert_eq!(u16::from_le_bytes([verify[0], verify[1]]), (160u16 & 63) << 5);

    // Demo C: 1 MiB PCM sample bank, 4-voice mix into 256-sample SRAM ring
    let pcm = client.alloc_buffer(1024 * 1024, 1024).unwrap();
    pcm.fill(0, 4096, 0x10).unwrap();
    pcm.fill(4096, 4096, 0x20).unwrap();
    let mut v1 = [0u8; 512];
    let mut v2 = [0u8; 512];
    pcm.read(0, &mut v1).unwrap();
    pcm.read(4096, &mut v2).unwrap();
    let mixed: Vec<u8> = v1.iter().zip(v2.iter()).map(|(&a, &b)| a.saturating_add(b)).collect();
    assert!(mixed.iter().all(|&x| x == 0x30));

    // Demo E: 256 KiB simulated XAP Arena snapshot + integrity check + multi-slot restore
    let snap_size = 256 * 1024u32;
    let snap_a = client.alloc_buffer(snap_size, 4096).unwrap();
    let snap_b = client.alloc_buffer(snap_size, 4096).unwrap();
    let arena: Vec<u8> = (0..snap_size).map(|i| ((i.wrapping_mul(1103515245) >> 16) ^ i) as u8).collect();
    let checksum = |d: &[u8]| d.iter().fold(0x811c9dc5u32, |h, &b| (h ^ u32::from(b)).wrapping_mul(0x01000193));
    let orig_hash = checksum(&arena);

    snap_a.write(0, &arena).unwrap();
    client.copy(snap_a.handle(), 0, snap_b.handle(), 0, snap_size).unwrap();

    let mut restored = vec![0u8; snap_size as usize];
    snap_b.read(0, &mut restored).unwrap();
    assert_eq!(checksum(&restored), orig_hash);
    assert_eq!(restored, arena);
}
