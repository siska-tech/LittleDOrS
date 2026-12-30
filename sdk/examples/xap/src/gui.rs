// SPDX-License-Identifier: Apache-2.0
#![no_std]
#![no_main]

// The same shell as the standard apps. It has the panic handler.
#[path = "../../../../apps/xap/src/shim.rs"]
mod shim;

static mut SHELL: shim::Shell<gui_sample::Tip> = shim::Shell::new(gui_sample::Tip::new());

/// # Safety
/// The Core makes one call at a time, with a live table of functions.
#[unsafe(no_mangle)]
#[unsafe(link_section = ".text.module_entry")]
pub unsafe extern "C" fn module_entry(api: *const littledors_sdk::Api, ctx: u32, op: u32, _: u32) -> i32 {
    unsafe { (*core::ptr::addr_of_mut!(SHELL)).entry(api, ctx, op) }
}
