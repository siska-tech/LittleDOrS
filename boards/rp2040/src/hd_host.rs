//! KAGURA-HD Host UART0 endpoint. Dedicated wiring replaces the debug TX.
use core::cell::RefCell;
use critical_section::Mutex;
use embassy_rp::{
    Peri,
    pac::UART0 as UART,
    peripherals::{PIN_0, PIN_1, UART0},
    uart::{Blocking, Config, Uart},
};
use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex, channel::Channel};
use embassy_time::{Duration, Instant, Timer};
use littledors_xlink::{
    Direction, hd,
    hd_session::{FRAME_BYTES, Input, Nonce, Receiver},
    native,
};

/// Supplies a qualified fresh nonce without blocking. None defers negotiation.
pub type NonceSource = fn() -> Option<Nonce>;

static KEYS: Channel<CriticalSectionRawMutex, u8, 16> = Channel::new();
static HOST: Mutex<RefCell<Option<Endpoint>>> = Mutex::new(RefCell::new(None));

struct Endpoint {
    _uart: Uart<'static, Blocking>,
    receiver: Receiver,
    fresh: Option<NonceSource>,
    pending: [u8; FRAME_BYTES],
    cursor: usize,
    length: usize,
    restart: bool,
    flush_until: u64,
}

pub fn register(
    uart: Peri<'static, UART0>,
    tx: Peri<'static, PIN_0>,
    rx: Peri<'static, PIN_1>,
    source: Option<NonceSource>,
) {
    critical_section::with(|cs| {
        let mut host = HOST.borrow_ref_mut(cs);
        assert!(host.is_none());
        *host = Some(Endpoint {
            _uart: Uart::new_blocking(uart, tx, rx, Config::default()),
            receiver: Receiver::new(),
            fresh: source,
            pending: [0; FRAME_BYTES],
            cursor: 0,
            length: 0,
            restart: true,
            flush_until: Instant::now().as_millis().saturating_add(3),
        });
    });
}

impl Endpoint {
    #[inline(never)]
    fn reset(&mut self, now: u64) {
        self.receiver.transport_error();
        KEYS.clear();
        self.restart = true;
        self.flush_until = now.saturating_add(3);
        self.cursor = 0;
        self.length = 0;
    }

    #[inline(never)]
    fn poll(&mut self, now: u64, raw: &mut u32) -> Option<u8> {
        if self.restart {
            let mut residue = false;
            for _ in 0..32 {
                if UART.uartfr().read().rxfe() {
                    break;
                }
                let _ = UART.uartdr().read();
                residue = true;
            }
            UART.uartrsr().write_value(Default::default());
            if residue || UART.uartfr().read().busy() {
                self.flush_until = now.saturating_add(3);
            }
            if now < self.flush_until {
                return None;
            }
            self.length = if let Some(source) = self.fresh {
                let fresh = source()?;
                self.receiver.begin(now, fresh, &mut self.pending).ok()?.tx
            } else {
                self.receiver.allow_legacy(now);
                native::encode(Direction::ToXiao, hd::HELLO, b"KHD1", &mut self.pending).ok()?
            };
            self.restart = false;
        }

        while self.cursor < self.length && !UART.uartfr().read().txff() {
            UART.uartdr()
                .write(|w| w.set_data(self.pending[self.cursor]));
            self.cursor += 1;
        }
        if self.receiver.tick(now) == Input::Clear {
            self.reset(now);
            *raw = 2;
            return None;
        }
        let mut reply = [0; FRAME_BYTES];
        for _ in 0..32 {
            if UART.uartfr().read().rxfe() {
                break;
            }
            let data = UART.uartdr().read();
            if data.oe() || data.be() || data.pe() || data.fe() {
                self.reset(now);
                *raw = 2;
                return None;
            }
            #[cfg(feature = "kagura-display")]
            let was_connected = self.receiver.legacy_connected();
            let received = self.receiver.byte(now, data.data(), &mut reply).ok()?;
            if received.tx != 0 && self.cursor == self.length {
                self.pending[..received.tx].copy_from_slice(&reply[..received.tx]);
                self.cursor = 0;
                self.length = received.tx;
            }
            if received.input == Input::Clear
                || matches!(received.input, Input::State(state) if !state.connected)
            {
                KEYS.clear();
            }
            #[cfg(all(feature = "remote-maintenance", feature = "kagura-display"))]
            if let Input::Key([usage, modifiers, flags, _]) = received.input
                && crate::system_menu::observe_hid(usage, modifiers, flags)
            {
                KEYS.clear();
                continue;
            }
            #[cfg(feature = "kagura-display")]
            if *raw != 0 {
                use crate::input_abi::pack;
                use littledors_sdk::input::*;
                *raw = match received.input {
                    Input::Clear => u32::from(DISCONNECT),
                    Input::State(state) if !state.connected => u32::from(DISCONNECT),
                    Input::State(state) => pack(CONNECT, 0, state.modifiers, 0),
                    Input::Key([0, modifiers, _, _]) => pack(MODIFIERS, 0, modifiers, 0),
                    Input::Key([usage, modifiers, flags, _]) if usage >= 4 => {
                        let flags = flags & (DOWN | REPEAT);
                        if flags == REPEAT {
                            u32::from(RESET)
                        } else {
                            pack(KEY, usage, modifiers, flags | USAGE)
                        }
                    }
                    _ if !was_connected && self.receiver.legacy_connected() => u32::from(CONNECT),
                    _ => continue,
                };
                if let Input::Key([6, mods, flags, _]) = received.input
                    && mods & 0x11 != 0
                    && flags & 3 == 1
                {
                    return Some(3);
                }
                return None;
            }
            if let Input::Key([usage, modifiers, flags, code]) = received.input
                && flags & 1 != 0
                && usage >= 4
            {
                return match (usage, modifiers & 0x11 != 0) {
                    (4..=0x1d, true) => Some(usage - 3),
                    (_, true) => None,
                    (_, false) if matches!(code, 8 | 13 | 27) || (32..=126).contains(&code) => {
                        Some(code)
                    }
                    _ => None,
                };
            }
        }
        None
    }
}

#[embassy_executor::task]
pub async fn run() {
    loop {
        let now = Instant::now().as_millis();
        if let Some(byte) = critical_section::with(|cs| {
            HOST.borrow_ref_mut(cs)
                .as_mut()
                .and_then(|host| host.poll(now, &mut 0))
        }) && KEYS.try_send(byte).is_err()
        {
            critical_section::with(|cs| {
                if let Some(host) = HOST.borrow_ref_mut(cs).as_mut() {
                    host.reset(now);
                }
            });
        }
        Timer::after(Duration::from_micros(200)).await;
    }
}

#[cfg(feature = "kagura-display")]
pub(crate) fn key() -> Option<u8> {
    KEYS.try_receive().ok().or_else(|| {
        critical_section::with(|cs| {
            HOST.borrow_ref_mut(cs)
                .as_mut()?
                .poll(Instant::now().as_millis(), &mut 0)
        })
    })
}

#[cfg(all(feature = "hd-host-legacy", not(feature = "kagura-display")))]
pub(crate) async fn next() -> u8 {
    KEYS.receive().await
}

#[cfg(feature = "kagura-display")]
pub(crate) fn raw_key() -> (u32, bool) {
    critical_section::with(|cs| {
        let mut host = HOST.borrow_ref_mut(cs);
        let Some(host) = host.as_mut() else {
            return (0, false);
        };
        let mut event = u32::MAX;
        let cancel = host.poll(Instant::now().as_millis(), &mut event) == Some(3);
        (
            match event {
                u32::MAX => 0,
                event => event,
            },
            cancel,
        )
    })
}

#[cfg(feature = "kagura-display")]
pub(crate) fn begin_focus() {
    critical_section::with(|cs| {
        if let Some(host) = HOST.borrow_ref_mut(cs).as_mut() {
            // Purge partial frames and bytes belonging to the old consumer.
            host.reset(Instant::now().as_millis());
        }
    });
}
