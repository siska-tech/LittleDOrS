use std::{env, fs, path::PathBuf};

// LFS-6.1 WP-01 (ADR 0010): the flash layout table shared with the firmware.
#[allow(dead_code)]
mod layout {
    include!("../../crates/littledors-storage/src/flash_layout.rs");
}

/// `memory.x` with the FLASH region of the selected layout (feature
/// `core-512k`) and a linker check that the region ends exactly where the
/// LittleFS partition starts. `line` must occur once in the template.
fn memory_x(template: &str, line: &str, origin: u32) -> String {
    let layout = if env::var_os("CARGO_FEATURE_CORE_512K").is_some() {
        layout::CORE_512K
    } else {
        layout::CORE_256K
    };
    assert_eq!(template.matches(line).count(), 1, "memory.x FLASH line");
    let length = layout.core_bytes - (origin - layout::XIP_BASE);
    let region = format!("FLASH : ORIGIN = {origin:#010x}, LENGTH = {length:#x}");
    let start = layout::XIP_BASE + layout.fs_offset;
    let mut text = template.replacen(line, &region, 1);
    text.push_str(&format!(
        "\n/* LFS-6.1 (ADR 0010): flash layout {} */\n",
        layout.name
    ));
    text.push_str(&format!("__ld_littlefs_start = {start:#010x};\n"));
    text.push_str(
        "ASSERT(ORIGIN(FLASH) + LENGTH(FLASH) == __ld_littlefs_start, \
         \"Core FLASH region must end at the LittleFS partition\");\n",
    );
    text
}

fn main() {
    println!("cargo:rustc-check-cfg=cfg(littledors_rp2350)");
    println!("cargo:rustc-check-cfg=cfg(littledors_xip)");
    println!("cargo:rustc-check-cfg=cfg(littledors_residual_fixture)");
    // M4.6: the RP2350 profile has only the PicoCalc PIO backend.
    println!("cargo:rustc-check-cfg=cfg(littledors_extended)");
    if env::var_os("CARGO_FEATURE_PSRAM_PIO").is_some() {
        println!("cargo:rustc-cfg=littledors_extended");
    }
    println!("cargo:rustc-check-cfg=cfg(littledors_quad)");
    if env::var("TARGET").as_deref() != Ok("thumbv8m.main-none-eabi") {
        return;
    }
    println!("cargo:rustc-cfg=littledors_rp2350");
    println!("cargo:rustc-cfg=littledors_xip");
    // Every RP2350 build has the quad controller except the PicoCalc PSRAM
    // profile, where GP2-5 belong to the PSRAM.
    if env::var_os("CARGO_FEATURE_PSRAM_PIO").is_none() {
        println!("cargo:rustc-cfg=littledors_quad");
    }
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo sets OUT_DIR"));
    let memory = memory_x(
        include_str!("memory.x"),
        "FLASH : ORIGIN = 0x10000000, LENGTH = 256K",
        0x1000_0000,
    );
    fs::write(out.join("memory.x"), memory).expect("write linker layout");
    println!("cargo:rerun-if-changed=../../crates/littledors-storage/src/flash_layout.rs");
    fs::write(out.join("pico2-image.x"), include_bytes!("pico2-image.x"))
        .expect("write boot layout");
    println!("cargo:rerun-if-changed=pico2-image.x");
    println!("cargo:rerun-if-changed=memory.x");
    println!("cargo:rustc-link-search={}", out.display());
    println!("cargo:rustc-link-arg-bins=--nmagic");
    println!("cargo:rustc-link-arg-bins=-Tlink.x");
    println!("cargo:rustc-link-arg-bins=-Tpico2-image.x");
    // One copy of functions with the same instructions. Nothing in the Core
    // compares the addresses of functions; constants are never folded.
    println!("cargo:rustc-link-arg-bins=--icf=all");
}
