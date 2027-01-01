//! Demo A — XMEM Inspector (SDK Demonstrator, official `littledors_sdk::psram` API only).
//! Reports PSRAM availability, capacity, allocated/free/largest free, fragmentation,
//! active profile, SCK clock, and driver statistics.
#![no_std]
#![no_main]

use littledors_sdk::{Api, INIT, INVALID, LOG, STEP, extended_memory as wire, psram::PsramClient};

struct Line {
    buf: [u8; 80],
    len: usize,
}

impl Line {
    fn new(s: &str) -> Self {
        let mut l = Self { buf: [0; 80], len: 0 };
        l.str(s);
        l
    }
    fn str(&mut self, s: &str) -> &mut Self {
        for &b in s.as_bytes() {
            if self.len < self.buf.len() {
                self.buf[self.len] = b;
                self.len += 1;
            }
        }
        self
    }
    fn u32(&mut self, mut v: u32) -> &mut Self {
        let mut tmp = [0u8; 10];
        let mut n = 0;
        loop {
            tmp[n] = b'0' + (v % 10) as u8;
            n += 1;
            v /= 10;
            if v == 0 { break; }
        }
        for &d in tmp[..n].iter().rev() {
            if self.len < self.buf.len() {
                self.buf[self.len] = d;
                self.len += 1;
            }
        }
        self
    }
    fn send(&mut self, api: &Api, owner: u32) {
        self.str("\r\n");
        unsafe { (api.dispatch)(owner, LOG, self.buf.as_ptr(), self.len as u32, core::ptr::null_mut(), 0); }
    }
}

#[unsafe(no_mangle)]
#[unsafe(link_section = ".text.module_entry")]
pub unsafe extern "C" fn module_entry(api: *const Api, owner: u32, op: u32, _arg: u32) -> i32 {
    let Some(api) = (unsafe { api.as_ref() }).filter(|a| a.compatible(0)) else {
        return INVALID;
    };
    if op == INIT {
        return 0;
    }
    if op != STEP {
        return 0;
    }
    let xmem = PsramClient::new(api, owner);
    let Ok(caps) = xmem.capabilities() else {
        Line::new("XMEM: UNAVAILABLE").send(api, owner);
        return 0;
    };
    if !caps.present {
        Line::new("XMEM: NOT DETECTED (fallback to SRAM/SD)").send(api, owner);
        return 0;
    }
    let prof = match caps.profile {
        wire::PROFILE_SAFE => "SAFE",
        wire::PROFILE_PRODUCT => "PRODUCT",
        wire::PROFILE_STRETCH => "STRETCH",
        _ => "UNKNOWN",
    };
    Line::new("XMEM: ONLINE profile=").str(prof).str(" sck_mhz=").u32(caps.sck_hz / 1_000_000)
        .str(" cap_kib=").u32(caps.capacity_bytes / 1024).send(api, owner);

    if let Ok(info) = xmem.info() {
        let frag_pct = if info.free > 0 {
            100u32.saturating_sub(info.largest_free.saturating_mul(100) / info.free)
        } else { 0 };
        Line::new("XMEM: alloc=").u32(info.allocated).str(" free=").u32(info.free)
            .str(" largest=").u32(info.largest_free).str(" frag%=").u32(frag_pct).send(api, owner);
    }
    if let Ok(st) = xmem.stats() {
        Line::new("XMEM: r=").u32(st.reads).str(" w=").u32(st.writes)
            .str(" f=").u32(st.fills).str(" err=").u32(st.errors).send(api, owner);
    }
    0
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    loop { core::hint::spin_loop(); }
}
