//! LittleDOʳS native entry and scheduler. Game state and rendering are shared
//! with the host simulator. The only native boundary is the public SDK table.
#![no_std]
#![no_main]

mod disk;
mod keys;
mod screen;
mod sound;

use core::fmt::Write;
use littledors_sdk::{
    Api, BUSY, CONTINUE, DEINIT, EVENT, INIT, INVALID, START, STEP, STOP, UNSUPPORTED, input, io,
    vfs,
};
use littlevanguard::{Game, Input, Save, Screen};

const TICK_US: u64 = 33_333;
const MAX_CATCHUP: u64 = 3;

struct Host<'a> {
    api: &'a Api,
    owner: u32,
}

impl Host<'_> {
    fn dispatch(&self, op: u32, input: &[u8], output: &mut [u8]) -> i32 {
        // SDK dispatch is synchronous with respect to these borrowed buffers.
        unsafe {
            (self.api.dispatch)(
                self.owner,
                op,
                input.as_ptr(),
                input.len() as u32,
                output.as_mut_ptr(),
                output.len() as u32,
            )
        }
    }

    fn exchange<const N: usize>(&self, op: u32, request: &[u8]) -> Result<[u8; N], i32> {
        let mut response = [0; N];
        match self.dispatch(op, request, &mut response) {
            0 => Ok(response),
            error => Err(error),
        }
    }

    fn now(&self) -> Result<u64, i32> {
        self.exchange(io::MONOTONIC, &io::VERSION)
            .map(u64::from_le_bytes)
    }

    fn input(&self) -> input::Client<'_> {
        // The runtime supplied this validated callback table and owner.
        unsafe { input::Client::new(self.api, self.owner) }
    }

    fn vfs(&self) -> vfs::Client<'_> {
        // Same invocation contract as input().
        unsafe { vfs::Client::new(self.api, self.owner) }
    }

    fn log(&self, text: &[u8]) {
        self.dispatch(littledors_sdk::LOG, text, &mut []);
    }
}

struct Stats {
    startup_us: u64,
    presents: u32,
    interval_max: u32,
    previous: u64,
    dropped_ticks: u32,
    histogram_ms: [u32; 64],
}

impl Stats {
    const EMPTY: Self = Self {
        startup_us: 0,
        presents: 0,
        interval_max: 0,
        previous: 0,
        dropped_ticks: 0,
        histogram_ms: [0; 64],
    };

    fn present(&mut self, now: u64, started: u64) {
        if self.presents == 0 {
            self.startup_us = now.saturating_sub(started);
        } else {
            let span = now.saturating_sub(self.previous).min(u64::from(u32::MAX)) as u32;
            self.interval_max = self.interval_max.max(span);
            let bin = (span / 1000).min(63) as usize;
            self.histogram_ms[bin] = self.histogram_ms[bin].saturating_add(1);
        }
        self.previous = now;
        self.presents = self.presents.saturating_add(1);
    }

    fn percentile(&self, pct: u64) -> u32 {
        let count = u64::from(self.presents.saturating_sub(1));
        let rank = (count * pct).div_ceil(100);
        let mut seen = 0;
        for (ms, n) in self.histogram_ms.iter().enumerate() {
            seen += u64::from(*n);
            if seen >= rank {
                return ms as u32;
            }
        }
        0
    }
}

struct LogLine {
    bytes: [u8; 224],
    len: usize,
}

impl LogLine {
    fn new() -> Self {
        Self {
            bytes: [0; 224],
            len: 0,
        }
    }

    fn bytes(&self) -> &[u8] {
        &self.bytes[..self.len]
    }
}

impl Write for LogLine {
    fn write_str(&mut self, value: &str) -> core::fmt::Result {
        let end = self.len + value.len();
        let out = self.bytes.get_mut(self.len..end).ok_or(core::fmt::Error)?;
        out.copy_from_slice(value.as_bytes());
        self.len = end;
        Ok(())
    }
}

struct State {
    game: Game,
    screen: screen::Display,
    keys: keys::Keys,
    audio: sound::Sound,
    disk: disk::Journal,
    start_time: u64,
    tick_due: u64,
    running: bool,
    retiring: bool,
    stats: Stats,
}

impl State {
    const fn new() -> Self {
        Self {
            game: Game::new(Save::EMPTY),
            screen: screen::Display::new(),
            keys: keys::Keys::new(),
            audio: sound::Sound::new(),
            disk: disk::Journal::new(),
            start_time: 0,
            tick_due: 0,
            running: false,
            retiring: false,
            stats: Stats::EMPTY,
        }
    }

    fn initialize(&mut self, host: &Host<'_>) -> Result<(), i32> {
        self.start_time = host.now()?;
        self.game.load_save(self.disk.read(host));
        self.audio.open_assets(host);
        Ok(())
    }

    fn start(&mut self, host: &Host<'_>) -> Result<(), i32> {
        self.keys.acquire(host)?;
        self.screen.acquire(host)?;
        self.audio.acquire(host);
        self.tick_due = host.now()?;
        self.running = true;
        Ok(())
    }

    fn step(&mut self, host: &Host<'_>) -> Result<i32, i32> {
        if self.retiring {
            return match self.disk.step(host) {
                Ok(false) => Ok(CONTINUE),
                Ok(true) => Ok(0),
                Err(_) => {
                    self.disk.close(host);
                    host.log(b"LV: score save unavailable\r\n");
                    Ok(0)
                }
            };
        }
        let now = host.now()?;
        if !self.running {
            match self.start(host) {
                Ok(()) => {}
                Err(BUSY) if now.saturating_sub(self.start_time) < 2_000_000 => {
                    return Ok(CONTINUE);
                }
                Err(error) => return Err(error),
            }
        }

        self.keys.poll(host)?;
        self.audio.service(host, now);
        if self.screen.idle() && now >= self.tick_due {
            let due = 1 + (now - self.tick_due) / TICK_US;
            let batch = due.min(MAX_CATCHUP);
            self.tick_due += due * TICK_US;
            self.stats.dropped_ticks = self
                .stats
                .dropped_ticks
                .saturating_add((due - batch).min(u64::from(u32::MAX)) as u32);
            let mut controls = self.keys.controls();
            for _ in 0..batch {
                self.game.step(controls);
                self.audio.scene(self.game.track());
                self.audio.cue(self.game.take_audio());
                if self.game.screen == Screen::Exit {
                    // A display lease and audio/asset handles can block writable windows.
                    self.release(host);
                    self.disk.begin(self.game.save);
                    self.retiring = true;
                    return Ok(CONTINUE);
                }
                controls = Input {
                    pressed: 0,
                    ..controls
                };
            }
            self.screen.begin(&self.game);
        }
        if self.screen.pump(host, &self.game)? {
            self.stats.present(host.now()?, self.start_time);
        }
        Ok(CONTINUE)
    }

    fn release(&mut self, host: &Host<'_>) {
        self.audio.release(host);
        self.screen.release(host);
        self.keys.release(host);
    }

    fn finish(&mut self, host: &Host<'_>) {
        self.release(host);
        self.disk.close(host);
        if self.stats.presents > 0 {
            let stats = &self.stats;
            let mut msg = LogLine::new();
            let _ = write!(
                msg,
                "LV presents={} startup_us={} period_p50_ms={} period_p95_ms={} period_p99_ms={} period_max_us={} skipped_ticks={} underruns={} refill_gap_max_us={} audio_reads={}\r\n",
                stats.presents,
                stats.startup_us,
                stats.percentile(50),
                stats.percentile(95),
                stats.percentile(99),
                stats.interval_max,
                stats.dropped_ticks,
                self.audio.underruns,
                self.audio.refill_gap_max,
                self.audio.reads,
            );
            host.log(msg.bytes());
            self.stats.presents = 0;
        }
    }
}

// The loader initializes .data and clears .bss. The foreground ABI serializes
// the entry calls, and no dispatch callback reenters this module.
static mut STATE: State = State::new();

#[unsafe(no_mangle)]
#[unsafe(link_section = ".text.module_entry")]
pub unsafe extern "C" fn module_entry(api: *const Api, owner: u32, operation: u32, _: u32) -> i32 {
    // The runtime supplies a readable table. A null or incompatible table is refused.
    let Some(api) = (unsafe { api.as_ref() }).filter(|api| api.compatible(0)) else {
        return INVALID;
    };
    let host = Host { api, owner };
    // One reference for the duration of this invocation, under the ABI guarantee above.
    let state = unsafe { &mut *(&raw mut STATE) };
    let result = match operation {
        INIT => state.initialize(&host).map(|()| 0),
        START | EVENT => Ok(0),
        STEP => state.step(&host),
        STOP | DEINIT => {
            state.finish(&host);
            Ok(0)
        }
        _ => Err(UNSUPPORTED),
    };
    result.unwrap_or_else(|error| {
        state.finish(&host);
        error
    })
}

fn word(bytes: &[u8], index: usize) -> u32 {
    u32::from_le_bytes([
        bytes[index],
        bytes[index + 1],
        bytes[index + 2],
        bytes[index + 3],
    ])
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    // Fault the isolated XAP so the loader can reclaim owner resources.
    unsafe { core::arch::asm!("udf #0", options(noreturn)) }
}
