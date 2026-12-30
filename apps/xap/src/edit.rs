#![no_std]
#![no_main]

mod shim;

static mut SHELL: shim::Shell<stdapps::edit::Editor, { shim::band(4) }> = shim::Shell::new(stdapps::edit::Editor::new(false));

/// # Safety
/// The native loader serializes calls and supplies the active API table.
#[unsafe(no_mangle)]
#[unsafe(link_section = ".text.module_entry")]
pub unsafe extern "C" fn module_entry(api: *const littledors_sdk::Api, ctx: u32, op: u32, _: u32) -> i32 {
    unsafe { (*core::ptr::addr_of_mut!(SHELL)).entry(api, ctx, op) }
}
