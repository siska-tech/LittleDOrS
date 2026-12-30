#![no_std]
#![no_main]

mod shim;

static mut SHELL: shim::Shell<stdapps::launcher::Launcher> = shim::Shell::new(stdapps::launcher::Launcher::new());

/// Title art buffer. Its own static, so it is `.bss` and not image bytes.
static mut ART: [u8; stdapps::launcher::art::POOL] = [0; stdapps::launcher::art::POOL];

/// # Safety
/// The native loader serializes calls and supplies the active API table.
#[unsafe(no_mangle)]
#[unsafe(link_section = ".text.module_entry")]
pub unsafe extern "C" fn module_entry(api: *const littledors_sdk::Api, ctx: u32, op: u32, _: u32) -> i32 {
    unsafe {
        let shell = &mut *core::ptr::addr_of_mut!(SHELL);
        if op == littledors_sdk::INIT {
            // The only reference to ART; INIT comes once per loaded image.
            shell.app.lend_art(&mut *core::ptr::addr_of_mut!(ART));
        }
        shell.entry(api, ctx, op)
    }
}
