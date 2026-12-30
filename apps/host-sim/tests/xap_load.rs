//! The packed XAPs against the Core's own loader code (littledors-runtime),
//! on the host. This checks format, checksum, relocation table and that a
//! load at another base reproduces what the linker produced for that base.
//! It does not execute the module (no instruction model here).
use littledors_runtime::Module;
use std::path::PathBuf;

fn repo() -> PathBuf {
    host_sim::repo()
}

fn image_at(m: &Module<'_>, base: u32, ram: usize) -> Vec<u8> {
    let mut dest = vec![0u8; ram];
    let loaded = m.load(&mut dest, base).expect("load");
    assert_eq!(loaded.base, base);
    dest
}

#[test]
fn packed_xaps_load_and_relocate_like_a_native_link() {
    let out = repo().join("target/standard-apps");
    let elf = |bin: &str, base: &str| repo().join(format!("apps/xap/target/app-{base}/thumbv6m-none-eabi/release/{bin}"));
    let mut report = String::new();
    for bin in ["calc", "launcher", "files", "edit", "notes", "sheet", "organizer"] {
        let path = out.join(format!("{}.XAP", bin.to_uppercase()));
        let Ok(bytes) = std::fs::read(&path) else {
            eprintln!("{} missing: run apps/xap/build-xaps.sh (NOT RUN)", path.display());
            return;
        };
        let m = Module::parse(&bytes).unwrap_or_else(|e| panic!("{bin}: {e:?}"));
        // Reference: the same program linked at 0x20040000 and packed absolute.
        let alt = std::env::temp_dir().join(format!("stdapps-{bin}-alt.xap"));
        let packer = repo().join(format!("target/release/littledors-pack{}", std::env::consts::EXE_SUFFIX));
        let status = std::process::Command::new(&packer)
            .args(["pack", "app"]).arg(elf(bin, "0x20040000")).arg(&alt).arg("8192")
            .status().expect("packer");
        assert!(status.success());
        let alt_bytes = std::fs::read(&alt).unwrap();
        let reference = Module::parse(&alt_bytes).unwrap();
        let ram = 256 * 1024;
        let relocated = image_at(&m, 0x2004_0000, ram);
        let native = image_at(&reference, 0x2004_0000, ram);
        let image_len = alt_bytes.len() - 64;
        assert_eq!(relocated[..image_len], native[..image_len], "{bin}: relocation differs from a native link");
        // And any other 8-aligned base loads.
        let _ = image_at(&m, 0x2005_8000, ram);
        report.push_str(&format!("{bin}: {} B file, relocated to 0x20040000 == native link ({image_len} B image)\n", bytes.len()));
    }
    host_sim::report("xap-load.txt", report);
}
