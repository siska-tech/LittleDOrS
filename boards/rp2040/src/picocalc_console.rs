use core::fmt::Write;

use crate::{
    display_abi,
    target_shell::{Console, Output, RESPONSE_BYTES},
};

#[cfg(feature = "kagura-display")]
pub fn key(shell: &Console) -> Option<u8> {
    let byte = crate::hd_host::key();
    #[cfg(feature = "remote-maintenance")]
    return crate::system_menu::turn(shell, byte);
    #[cfg(not(feature = "remote-maintenance"))]
    { let _ = shell; byte }
}

#[cfg(feature = "picocalc")]
pub fn key(shell: &Console) -> Option<u8> {
    #[cfg(feature = "remote-maintenance")]
    return crate::system_menu::turn(shell, pico_byte(shell));
    #[cfg(not(feature = "remote-maintenance"))]
    legacy_pico_key(shell)
}

#[cfg(feature = "picocalc")]
fn legacy_pico_key(shell: &Console) -> Option<u8> {
    let id = littledors_runtime::boot::service_id("picocalc-keyboard.xsv");
    match shell.device_service(id, 0) {
        Some(value @ 1..=127) => Some(value as u8),
        _ => None,
    }
}

#[cfg(feature = "picocalc")]
pub fn raw_key(shell: &Console) -> (u32, bool) {
    use crate::input_abi::pack;
    use littledors_sdk::input::*;
    let id = littledors_runtime::boot::service_id("picocalc-keyboard.xsv");
    let raw = shell.device_service(id, 1).unwrap_or(littledors_sdk::IO);
    if raw < 0 {
        return (u32::from(RESET), false);
    }
    if raw == 0 {
        let byte = legacy_pico_key(shell).unwrap_or(0);
        return (
            if byte == 0 {
                0
            } else {
                pack(KEY, byte, 0, DOWN | TRANSLATED)
            },
            byte == 3,
        );
    }
    let [key, state, mods, tag] = raw.to_le_bytes();
    if tag & 4 == 0 {
        return (0, false);
    }
    let event = match (state, key) {
        (0, 0) => pack(CONNECT, 0, mods, 0),
        (1..=3, 0xa5) | (2..=3, 0x7e) => pack(MODIFIERS, 0, mods, 0),
        (1 | 3, 1..=255) => pack(KEY, key, mods, NATIVE | u8::from(state == 1)),
        _ => 0,
    };
    #[cfg(feature = "remote-maintenance")]
    let event = crate::system_menu::observe_pico(event);
    (event, tag & 2 != 0)
}

#[cfg(feature = "kagura-display")]
pub fn raw_key(_: &Console) -> (u32, bool) {
    crate::hd_host::raw_key()
}

#[cfg(all(feature = "picocalc", feature = "remote-maintenance"))]
fn pico_byte(shell: &Console) -> Option<u8> {
    use littledors_sdk::input::*;
    let (event, cancel) = raw_key(shell);
    let [kind, code, mods, flags] = event.to_le_bytes();
    if cancel { return Some(3); }
    if kind != KEY || flags & DOWN == 0 { return None; }
    if flags & TRANSLATED != 0 { return Some(code); }
    match code {
        10 | 13 => Some(13),
        8 | 127 => Some(8),
        0xb1 => Some(27),
        b'a'..=b'z' if mods & 1 != 0 => Some(code - b'a' + 1),
        b'A'..=b'Z' if mods & 1 != 0 => Some(code - b'A' + 1),
        b' '..=b'~' => Some(code),
        _ => None,
    }
}

pub fn foreground_key(shell: &Console) -> Option<u8> {
    #[cfg(all(feature = "remote-maintenance", feature = "picocalc"))]
    let byte = pico_byte(shell);
    #[cfg(all(feature = "remote-maintenance", feature = "kagura-display"))]
    let byte = { let _ = shell; crate::hd_host::key() };
    #[cfg(feature = "remote-maintenance")]
    return if crate::system_menu::open() || crate::maintenance::pending() { Some(3) } else { byte };
    #[cfg(not(feature = "remote-maintenance"))]
    key(shell)
}

pub fn prompt(shell: &Console, prefix: &[u8]) {
    let mut bytes = [0; 544];
    let mut out = Output::new(&mut bytes);
    let _ = out.push(prefix);
    shell.prompt(&mut out);
    display_abi::mirror(shell, out.bytes(), false);
}

/// Name, version, maker and licence, for a fresh terminal.
macro_rules! about {
    ($board:literal, $more:literal) => {
        concat!(
            "LittleDOrS ", env!("CARGO_PKG_VERSION"), " for ", $board, "\r\n",
            "Copyright (C) 2026 Siska Tech Lab.\r\n",
            "Open source, Apache License 2.0\r\n", $more
        )
        .as_bytes()
    };
}

/// A fresh terminal: cleared, with the product name and a prompt.
fn banner(shell: &Console) {
    display_abi::mirror(shell, b"", true);
    prompt(
        shell,
        if cfg!(feature = "kagura-display") {
            about!("KAGURA-HD", "")
        } else {
            about!("PicoCalc", "")
        },
    );
}

pub struct Local {
    line: [u8; 256],
    length: usize,
    overflow: bool,
    #[cfg(feature = "remote-maintenance")]
    maintenance: crate::maintenance::Console,
}

impl Local {
    fn local_command(
        #[cfg(feature = "remote-maintenance")] maintenance: &mut crate::maintenance::Console,
        shell: &Console,
        line: &str,
        out: &mut Output<'_>,
    ) -> bool {
        #[cfg(feature = "remote-maintenance")]
        if let Some(reply) = maintenance.command(line) {
            let _ = out.push(reply);
            return true;
        }
        local_usbfile(shell, line, out)
    }

    pub fn new(shell: Option<&Console>) -> Self {
        if let Some(shell) = shell {
            banner(shell);
        }
        Self {
            line: [0; 256],
            length: 0,
            overflow: false,
            #[cfg(feature = "remote-maintenance")]
            maintenance: crate::maintenance::Console::new(),
        }
    }

    /// One key of the terminal line. True when Enter ended it: the line stays
    /// in `self` until `clear`.
    fn edit(&mut self, shell: &Console) -> bool {
        let Some(byte) = key(shell) else {
            return false;
        };
        match byte {
            3 => {
                self.clear();
                prompt(shell, b"^C\r\n");
            }
            8 if self.length != 0 => {
                self.length -= 1;
                display_abi::mirror(shell, &[8], false);
            }
            13 => {
                display_abi::mirror(shell, b"\r\n", false);
                return true;
            }
            b' '..=b'~' => {
                if let Some(cell) = self.line.get_mut(self.length) {
                    *cell = byte;
                    self.length += 1;
                    display_abi::mirror(shell, &[byte], false);
                } else {
                    self.overflow = true;
                }
            }
            _ => {}
        }
        false
    }

    fn clear(&mut self) {
        self.length = 0;
        self.overflow = false;
    }

    pub fn turn(&mut self, shell: &mut Console) {
        #[cfg(feature = "remote-maintenance")]
        if crate::maintenance::pending() { return; }
        #[cfg(feature = "remote-maintenance")]
        if crate::system_menu::open() {
            self.length = 0;
            self.overflow = false;
            self.maintenance = crate::maintenance::Console::new();
        }
        if !self.edit(shell) {
            return;
        }
        let mut bytes = [0; RESPONSE_BYTES];
        let mut out = Output::new(&mut bytes);
        if !self.overflow
            && let Ok(line) = core::str::from_utf8(&self.line[..self.length])
        {
            if !Self::local_command(
                #[cfg(feature = "remote-maintenance")]
                &mut self.maintenance,
                shell, line, &mut out,
            ) {
                shell.execute(line, &mut out, false);
            }
        } else {
            let _ = out.write_str("Error: line limit or encoding\r\n");
        }
        self.clear();
        shell.prompt(&mut out);
        display_abi::mirror(shell, out.bytes(), false);
    }
}

#[cfg(feature = "usbfile")]
fn local_usbfile(shell: &Console, line: &str, out: &mut Output<'_>) -> bool {
    shell.usbfile_worker()
        .is_some_and(|source| crate::usbfile::local_command(source, line, out))
}

#[cfg(not(feature = "usbfile"))]
fn local_usbfile(_: &Console, _: &str, _: &mut Output<'_>) -> bool {
    false
}

/// The local RUNWAIT transport: no console bytes arrive (keys reach the app
/// through the input ABI on POLL_EVENT) and LOG text goes to the display.
/// One function, so the Shell and home-slot waits share one instance.
#[cfg(feature = "foreground-wait")]
fn local_transfer(
    shell: &Console,
) -> impl for<'io> AsyncFnMut(crate::native_probe::interactive::Transfer<'io>) -> Option<usize> + '_ {
    use crate::native_probe::interactive::Transfer;
    async move |operation: Transfer<'_>| match operation {
        Transfer::Read(_) => core::future::pending().await,
        Transfer::Write(bytes) => {
            display_abi::mirror(shell, bytes, false);
            Some(bytes.len())
        }
    }
}

#[cfg(feature = "interactive-console")]
pub async fn interactive(shell: &mut Console) {
    use crate::native_probe::interactive::{Mode, Session};
    use embassy_time::Timer;
    use littledors_sdk::{CONTINUE, foreground::CANCELLED};

    let mut fallback = Local::new(Some(shell));
    // Home lifecycle (HOME= in CONFIG.SYS): the top of the launch stack runs
    // in the editor slot; its LOG text is discarded and only the structured
    // requests launch_abi validated are applied, never Shell commands.
    #[cfg(feature = "app-lifecycle")]
    let mut home = crate::launch_abi::begin();
    #[cfg(feature = "app-lifecycle")]
    let mut home_path = [0; littledors_sdk::launch::PATH_BYTES];
    loop {
        #[cfg(feature = "remote-maintenance")]
        if crate::system_menu::open() || crate::maintenance::pending() {
            fallback.turn(shell);
            Timer::after_millis(1).await;
            continue;
        }
        // Both the editor and its child use the existing foreground lease.
        // No editor pointers or uncommitted text cross this boundary.
        #[cfg(feature = "app-lifecycle")]
        let path = match home.then(|| crate::launch_abi::top(&mut home_path)).flatten() {
            // launch_abi stores only valid_path bytes (printable ASCII).
            Some(len) => core::str::from_utf8(&home_path[..len]).unwrap_or(""),
            // The command line behind the home app is the terminal itself: one
            // font, and nothing covers what a command printed (D-31).
            None => {
                home = false;
                if !fallback.edit(shell) {
                    shell.poll_services();
                    Timer::after_millis(1).await;
                    continue;
                }
                if fallback.overflow {
                    fallback.clear();
                    prompt(shell, b"Error: line limit or encoding\r\n");
                    continue;
                }
                ""
            }
        };
        #[cfg(not(feature = "app-lifecycle"))]
        let path = "/bin/editor.xap";
        let typed = path.is_empty();
        let result = if typed {
            let entered = (0, b"".as_slice(), fallback.line, fallback.length);
            fallback.clear();
            Some(entered)
        } else { match Session::start(path, shell, Mode::Editor) {
            Ok(mut editor) => {
                let status = loop {
                    let status = editor.step(0);
                    // A home-launched RUNWAIT app (foreground::SUSPENDED)
                    // keeps its lease and continues in the same supervisor
                    // loop as Shell RUNWAIT: local keys reach it through the
                    // input ABI on POLL_EVENT, its LOG text is mirrored, and
                    // its exit status returns to the parent like any other.
                    #[cfg(feature = "app-lifecycle")]
                    if home && status == littledors_sdk::foreground::SUSPENDED {
                        display_abi::mirror(shell, b"", true);
                        break editor.wait(status, &mut local_transfer(shell)).await;
                    }
                    if status != CONTINUE {
                        break status;
                    }
                    embassy_futures::yield_now().await;
                };
                let mut line = [0; 256];
                let mut length = 0;
                let (diagnostic, _) = editor.finish(status, |bytes| {
                    line[..bytes.len()].copy_from_slice(bytes);
                    length = bytes.len();
                });
                Some((status, diagnostic, line, length))
            }
            Err(diagnostic) => {
                #[cfg(feature = "app-lifecycle")]
                if home && diagnostic != b"recovery=app-cleanup\r\n" {
                    let status = if diagnostic == b"native=hello-missing\r\n" {
                        littledors_sdk::launch::NOT_FOUND
                    } else {
                        littledors_sdk::launch::START_FAILED
                    };
                    // A failed child returns to its parent; a failed home
                    // leaves the IME editor (and then the Native Shell).
                    home = crate::launch_abi::start_failed(status);
                    if !home {
                        prompt(shell, b"home=start-failed\r\n");
                    }
                    continue;
                }
                prompt(shell, diagnostic);
                None
            }
        } };
        let Some((status, diagnostic, line, length)) = result else { break };
        if diagnostic == b"recovery=app-cleanup\r\n" {
            prompt(shell, diagnostic);
            break;
        }
        #[cfg(feature = "app-lifecycle")]
        if home {
            use crate::launch_abi::Request;
            // An application that only printed, such as Memory: its text
            // stays on the terminal until a key, or the next frame of the
            // home application would cover it at once.
            if !display_abi::take_used() && length != 0 {
                display_abi::mirror(shell, b"", true);
                display_abi::mirror(shell, &line[..length], false);
                display_abi::mirror(shell, b"\r\n\r\n[press any key]", false);
                while foreground_key(shell).is_none() {
                    shell.poll_services();
                    Timer::after_millis(5).await;
                }
            }
            match crate::launch_abi::exited(status) {
                Request::Exec => {}
                Request::Native => {
                    // Nothing else is printed on this way out, so the last
                    // frame of the home app would stay until a key is typed.
                    banner(shell);
                    break;
                }
                Request::Console => {
                    home = false;
                    display_abi::mirror(shell, b"", true);
                    prompt(shell, about!("PicoCalc", "HOME returns to the home screen\r\n"));
                }
                Request::None => {
                    home = false;
                    prompt(shell, b"home=exit\r\n");
                }
            }
            Timer::after_millis(1).await;
            continue;
        }
        if status == 0 {
            let mut bytes = [0; RESPONSE_BYTES];
            let mut out = Output::new(&mut bytes);
            if let Ok(command) = core::str::from_utf8(&line[..length]) {
                if !typed {
                    let _ = out.push(b"\r\n");
                }
                // HOME returns from the command line to the home app.
                #[cfg(feature = "app-lifecycle")]
                if command.trim().eq_ignore_ascii_case("HOME") && crate::launch_abi::begin() {
                    home = true;
                    display_abi::mirror(shell, out.bytes(), false);
                    continue;
                }
                #[cfg(feature = "stage1-upload")]
                if crate::sd_packages::physical_command(command, &mut out).await {
                    shell.prompt(&mut out);
                    display_abi::mirror(shell, out.bytes(), false);
                    continue;
                }
                if Local::local_command(
                    #[cfg(feature = "remote-maintenance")]
                    &mut fallback.maintenance,
                    shell, command, &mut out,
                ) {
                    shell.prompt(&mut out);
                    display_abi::mirror(shell, out.bytes(), false);
                    Timer::after_millis(1).await;
                    continue;
                }
                #[cfg(feature = "foreground-wait")]
                if let Some(path) = Console::wait_path(command) {
                    shell.wait_app(path, &mut out, &mut local_transfer(shell)).await;
                } else {
                    shell.cooperative(command, &mut out).await;
                }
                #[cfg(not(feature = "foreground-wait"))]
                shell.cooperative(command, &mut out).await;
            }
            shell.prompt(&mut out);
            display_abi::mirror(shell, out.bytes(), false);
        } else if status == CANCELLED {
            prompt(shell, b"^C\r\n");
        } else {
            prompt(shell, diagnostic);
            break;
        }
        Timer::after_millis(1).await;
    }
    loop {
        fallback.turn(shell);
        shell.poll_services();
        Timer::after_millis(1).await;
    }
}
