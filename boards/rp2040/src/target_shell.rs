use core::{
    cell::{Cell, RefCell},
    fmt::{self, Write},
    mem::size_of,
};

use critical_section::Mutex;
use littledors_runtime::{Loaded, SERVICE_SLOTS, invoke};
use littledors_sdk::{ABI_MAJOR, ABI_MINOR, Api, COMMAND, INVALID, STEP};
use littledors_storage::{FileType, MAX_PATH_BYTES};

use crate::native_probe;
use crate::storage;

pub const RESPONSE_BYTES: usize = 2048;
static FRAME: Mutex<RefCell<Option<(Loaded, bool)>>> = Mutex::new(RefCell::new(None));

pub struct Output<'a> {
    bytes: &'a mut [u8],
    pub used: usize,
}

impl<'a> Output<'a> {
    pub fn new(bytes: &'a mut [u8]) -> Self {
        Self { bytes, used: 0 }
    }

    pub fn bytes(&self) -> &[u8] {
        &self.bytes[..self.used]
    }

    pub(crate) fn push(&mut self, bytes: &[u8]) -> fmt::Result {
        let Some(target) = self.bytes.get_mut(self.used..self.used + bytes.len()) else {
            return Err(fmt::Error);
        };
        target.copy_from_slice(bytes);
        self.used += bytes.len();
        Ok(())
    }
}

impl Write for Output<'_> {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        self.push(text.as_bytes())
    }
}

pub struct Console {
    #[cfg(feature = "usbfile-on-demand")]
    pub(crate) deferred_usbfile: Option<crate::usbfile::Deferred>,
    board: &'static str,
    shell: Loaded,
    native: bool,
    modules: [Option<(u32, Loaded)>; SERVICE_SLOTS],
}

unsafe extern "C" fn dispatch(
    context: u32,
    operation: u32,
    input: *const u8,
    length: u32,
    _: *mut u8,
    output_len: u32,
) -> i32 {
    if context != 1 || operation != COMMAND || length != 5 || output_len != 0 {
        return INVALID;
    }
    critical_section::with(|cs| {
        let mut frame = FRAME.borrow_ref_mut(cs);
        let Some((image, accepted)) = frame.as_mut() else {
            return INVALID;
        };
        if *accepted || !image.allows_buffer(input.addr(), 5, false) {
            return INVALID;
        }
        // The shell slot is loaded and uniquely owned throughout STEP.
        let request = unsafe { core::slice::from_raw_parts(input, 5) };
        *accepted = request == b"SHELL";
        if *accepted { 0 } else { INVALID }
    })
}

static API: Api = Api {
    table_bytes: size_of::<Api>() as u16,
    major: ABI_MAJOR,
    minor: ABI_MINOR,
    dispatch,
};

type CommandResult = Result<(), &'static str>;

fn output(result: fmt::Result) -> CommandResult {
    result.map_err(|_| "output limit")
}

impl Console {
    #[cfg(feature = "usbfile")]
    pub(crate) fn usbfile_worker(&self) -> Option<crate::usbfile::Source> {
        #[cfg(feature = "usbfile-on-demand")]
        if let Some(deferred) = self.deferred_usbfile {
            return Some(crate::usbfile::Source::Deferred(deferred));
        }
        crate::native_services::usbfile_worker(&self.modules).map(crate::usbfile::Source::Resident)
    }

    #[cfg(any(
        feature = "device-reference",
        any(
            feature = "picocalc",
            feature = "kagura-display",
            all(feature = "display-reference", not(littledors_rp2350))
        )
    ))]
    pub(crate) fn device_service(&self, id: u32, operation: u32) -> Option<i32> {
        crate::native_services::request_service(&self.modules, id, operation)
    }
    pub fn inventory_module(&self, index: u8) -> Option<(u8, u32, Loaded)> {
        use littledors_sdk::memory_inventory as wire;
        if index == 1 {
            return Some((wire::SHELL_MODULE, 0, self.shell));
        }
        let (id, image) = self
            .modules
            .get(usize::from(index.checked_sub(2)?))
            .copied()
            .flatten()?;
        Some((wire::XSV_MODULE, id, image))
    }

    #[cfg(any(feature = "picocalc", feature = "kagura-display"))]
    pub(crate) fn service_slot_free(&self, slot: usize) -> bool {
        #[cfg(feature = "usbfile-on-demand")]
        if self.deferred_usbfile.is_some_and(|reserved| reserved.slot == slot) {
            return false;
        }
        self.modules.get(slot).is_some_and(Option::is_none)
    }

    pub fn new(
        board: &'static str,
        shell: Loaded,
        native: bool,
        modules: [Option<(u32, Loaded)>; SERVICE_SLOTS],
    ) -> Self {
        Self {
            #[cfg(feature = "usbfile-on-demand")]
            deferred_usbfile: None,
            board,
            shell,
            native,
            modules,
        }
    }

    pub fn execute(&mut self, line: &str, out: &mut Output<'_>, scripted: bool) {
        #[cfg(any(feature = "picocalc", feature = "kagura-display"))]
        if self.ime_command(line, out) {
            return;
        }
        #[cfg(feature = "heap-profile")]
        crate::memory_inventory::capture();
        if line.trim().eq_ignore_ascii_case("SDMSC") {
            let _ = match crate::sd_storage::export() {
                Ok(()) => writeln!(out, "SD MSC ready (read-only)\r"),
                Err(error) => writeln!(out, "Error: {error}\r"),
            };
            return;
        }
        if line.trim().eq_ignore_ascii_case("SDSTATUS") {
            let (state, generation) = crate::sd_storage::ownership();
            let _ = writeln!(out, "SD {state:?} generation={generation}\r");
            return;
        }
        #[cfg(littledors_rp2350)]
        if crate::realtime::command(line.trim(), out) {
            return;
        }
        #[cfg(littledors_rp2350)]
        let resume = line
            .trim()
            .split_once(char::is_whitespace)
            .filter(|(command, _)| command.eq_ignore_ascii_case("RUNRESUME"))
            .map(|(_, args)| self.run_resume(args.trim(), out));
        #[cfg(not(littledors_rp2350))]
        let resume = None;
        let result = if let Some(result) = resume {
            result
        } else if self.native {
            crate::shell_abi::execute(self.shell, self.modules, line, out)
                .and_then(|spawn| spawn.map_or(Ok(()), |spawn| self.spawn(spawn, out)))
        } else {
            self.command(line, out, scripted)
        };
        if let Err(error) = result
            && writeln!(out, "Error: {error}\r").is_err()
            && out.used >= 4
        {
            let tail = out.used - 4;
            out.bytes[tail..out.used].copy_from_slice(b"\r\n!\n");
        }
    }

    #[cfg(feature = "pico-w-hw")]
    pub fn execute_builtin(&mut self, line: &str, out: &mut Output<'_>) {
        let (cmd, args) = line
            .trim()
            .split_once(char::is_whitespace)
            .unwrap_or((line.trim(), ""));
        let op = if cmd.eq_ignore_ascii_case("SYSINFO") {
            7
        } else if cmd.eq_ignore_ascii_case("LFS") {
            12
        } else if cmd.eq_ignore_ascii_case("MD") {
            13
        } else {
            return;
        };
        if let Err(error) = self.run(op, args.trim(), out, false) {
            let _ = writeln!(out, "Error: {error}\r");
        }
    }

    #[cfg(any(feature = "picocalc", feature = "kagura-display"))]
    fn ime_command(&self, line: &str, out: &mut Output<'_>) -> bool {
        use littledors_sdk::ime;
        let mut args = line.split_ascii_whitespace();
        if !args
            .next()
            .is_some_and(|word| word.eq_ignore_ascii_case("IME"))
        {
            return false;
        }
        let arg = args.next().unwrap_or("");
        let message: &[u8] = if args.next().is_some() {
            b"IME [LIST|JP|VI|OFF]\r\n".as_slice()
        } else if arg.is_empty() {
            match crate::ime_product::selected() {
                ime::JP_SERVICE => b"JP\r\n",
                ime::VI_SERVICE => b"VI\r\n",
                _ => b"OFF\r\n",
            }
        } else if arg.eq_ignore_ascii_case("LIST") {
            if crate::ime_product::available(ime::JP_SERVICE) {
                let _ = out.push(b"JP ");
            }
            if crate::ime_product::available(ime::VI_SERVICE) {
                let _ = out.push(b"VI ");
            }
            b"OFF\r\n"
        } else if arg.eq_ignore_ascii_case("JP") {
            crate::ime_product::prefer(ime::JP_SERVICE);
            b"JP selected\r\n"
        } else if arg.eq_ignore_ascii_case("VI") {
            crate::ime_product::prefer(ime::VI_SERVICE);
            b"VI selected\r\n"
        } else if arg.eq_ignore_ascii_case("OFF") {
            crate::ime_product::prefer(0);
            b"OFF\r\n"
        } else {
            b"IME [LIST|JP|VI|OFF]\r\n"
        };
        let _ = out.push(message);
        true
    }

    #[cfg(littledors_rp2350)]
    fn run_resume(&self, args: &str, out: &mut Output<'_>) -> CommandResult {
        use littledors_runtime::boot::MemoryProfile;
        if crate::load_arena::profile() != MemoryProfile::General {
            return Err("RUNRESUME requires MEMORY=GENERAL");
        }
        let (path, value) = args
            .rsplit_once(char::is_whitespace)
            .ok_or("usage: RUNRESUME /path value|CANCEL")?;
        let mut canonical = [0; MAX_PATH_BYTES];
        let path =
            crate::vfs_abi::resolve(crate::vfs_abi::Slot::Shell, path.trim_end(), &mut canonical)
                .map_err(|_| "path")?;
        let mut value = if value.eq_ignore_ascii_case("CANCEL") {
            None
        } else {
            Some(value.parse::<i32>().map_err(|_| "resume Number")?)
        };
        let mut overflow = false;
        let status = native_probe::run_child_with_resume(
            path,
            self,
            &mut || {
                // Service callbacks run on Core after the suspended XAP has
                // returned. A failing subscriber prevents its resume.
                crate::native_services::poll_subscribers(&self.modules)
                    .then(|| value.take())
                    .ok_or(())
            },
            |bytes| {
                overflow |= out.push(bytes).is_err();
            },
        );
        if overflow {
            return Err("output limit");
        }
        output(out.push(status))
    }

    pub fn prompt(&self, out: &mut Output<'_>) {
        if self.native {
            let mut cwd = [0; MAX_PATH_BYTES];
            if let Ok(path) = crate::vfs_abi::resolve(crate::vfs_abi::Slot::Shell, ".", &mut cwd) {
                let _ = write!(out, "A:{path}> ");
            }
            return;
        }
        let _ = storage::with(|vfs| {
            let _ = write!(out, "A:{}> ", vfs.cwd());
            Ok(())
        });
    }

    fn spawn(&self, request: crate::shell_abi::Spawn, out: &mut Output<'_>) -> CommandResult {
        let input = core::str::from_utf8(&request.path[..request.length]).map_err(|_| "path")?;
        let mut canonical = [0; MAX_PATH_BYTES];
        let path = crate::vfs_abi::resolve(crate::vfs_abi::Slot::Shell, input, &mut canonical)
            .map_err(|_| "path")?;
        let mut fallback = [0; MAX_PATH_BYTES];
        let path = if input.contains(['/', '\\']) || storage::with(|vfs| vfs.stat(path)).is_ok() {
            path
        } else {
            let prefix = b"/bin/";
            let end = prefix.len() + input.len();
            let buffer = fallback.get_mut(..end).ok_or("path limit")?;
            buffer[..prefix.len()].copy_from_slice(prefix);
            buffer[prefix.len()..].copy_from_slice(input.as_bytes());
            buffer.make_ascii_lowercase();
            core::str::from_utf8(buffer).map_err(|_| "path")?
        };
        let mut ipc = None;
        let mut overflow = false;
        let status =
            native_probe::run_child(path, &mut ipc, request.argument, Some(self), |bytes| {
                overflow |= out.push(bytes).is_err();
            });
        if overflow {
            return Err("output limit");
        }
        output(out.push(status))?;
        if let Some(native_probe::Request::Service(service)) = ipc {
            let service = service.as_str();
            let id = littledors_runtime::boot::service_id(service);
            let result =
                crate::native_services::request_service(&self.modules, id, request.argument)
                    .ok_or("service unavailable")?;
            output(writeln!(out, "{service} => {result}\r"))?;
        }
        Ok(())
    }

    fn command(&mut self, line: &str, out: &mut Output<'_>, scripted: bool) -> CommandResult {
        // Console exclusively owns the shell slot. The code and API are stable
        // across this call, and the trampoline restores MSP before returning.
        critical_section::with(|cs| FRAME.borrow_ref_mut(cs).replace((self.shell, false)));
        let status = unsafe { invoke(self.shell, &API, 1, STEP, 0) };
        let accepted = critical_section::with(|cs| FRAME.borrow_ref_mut(cs).take())
            .is_some_and(|(_, accepted)| accepted);
        if status != 0 || !accepted {
            return Err("shell step");
        }
        let (command, args) = line
            .trim()
            .split_once(char::is_whitespace)
            .unwrap_or((line.trim(), ""));
        let args = args.trim();
        if command.is_empty() || command.starts_with('#') {
            return Ok(());
        }
        for (name, operation) in [
            ("HELP", 0),
            ("VER", 1),
            ("DIR", 2),
            ("CD", 3),
            ("TYPE", 4),
            ("RUN", 5),
            ("MEM", 6),
            ("SYSINFO", 7),
            ("SERVICES", 8),
            ("MODULES", 8),
            ("LOAD", 9),
            ("MOUNT", 10),
            ("REBOOT", 11),
            ("LFS", 12),
            ("MD", 13),
            ("DEL", 14),
            ("REN", 15),
        ] {
            if command.eq_ignore_ascii_case(name) {
                return self.run(operation, args, out, scripted);
            }
        }
        Err("unknown command")
    }

    fn run(&mut self, op: u8, args: &str, out: &mut Output<'_>, scripted: bool) -> CommandResult {
        match op {
            0 => output(writeln!(
                out,
                "HELP VER DIR CD TYPE RUN MEM SYSINFO SERVICES MODULES LOAD MOUNT REBOOT LFS MD DEL REN\r"
            )),
            1 => output(writeln!(out, "LittleDOʳS {}\r", env!("CARGO_PKG_VERSION"))),
            2 => {
                let overflow = Cell::new(false);
                storage::with(|vfs| {
                    vfs.read_dir(args, |entry| {
                        if writeln!(
                            out,
                            "{}{}\r",
                            entry.name,
                            if entry.ty == FileType::Dir { "/" } else { "" }
                        )
                        .is_err()
                        {
                            overflow.set(true);
                        }
                    })
                })
                .map_err(|_| "directory")?;
                if overflow.get() {
                    Err("output limit")
                } else {
                    Ok(())
                }
            }
            3 => storage::with(|vfs| vfs.chdir(args)).map_err(|_| "directory"),
            4 => {
                let file = storage::with(|vfs| vfs.open(args)).map_err(|_| "open")?;
                let mut buffer = [0; 128];
                let result = loop {
                    match storage::with(|vfs| vfs.read(file, &mut buffer)) {
                        Ok(0) => break output(out.push(b"\r\n")),
                        Ok(count) if out.push(&buffer[..count]).is_ok() => {}
                        Ok(_) => break Err("output limit"),
                        Err(_) => break Err("read"),
                    }
                };
                storage::with(|vfs| vfs.close(file)).map_err(|_| "close")?;
                result
            }
            5 => {
                let (args, argument) = args.split_once(char::is_whitespace).unwrap_or((args, ""));
                let argument = argument.trim();
                let mut fallback = [0; MAX_PATH_BYTES];
                let path =
                    if args.contains(['/', '\\']) || storage::with(|vfs| vfs.stat(args)).is_ok() {
                        args
                    } else {
                        let root = b"/bin/";
                        let length = root.len() + args.len();
                        let path = fallback.get_mut(..length).ok_or("path limit")?;
                        path[..root.len()].copy_from_slice(root);
                        path[root.len()..].copy_from_slice(args.as_bytes());
                        path.make_ascii_lowercase();
                        core::str::from_utf8(path).map_err(|_| "path encoding")?
                    };
                let mut overflow = false;
                let mut request = None;
                let status = native_probe::run_app(path, true, &mut request, Some(self), |bytes| {
                    overflow |= out.push(bytes).is_err();
                });
                if overflow {
                    return Err("output limit");
                }
                output(out.push(status))?;
                match request {
                    Some(native_probe::Request::Command(command)) => {
                        let verb = match command {
                            "DIR" => 2,
                            "TYPE" => 4,
                            "SYSINFO" => 7,
                            _ => return Err("unsupported app command"),
                        };
                        self.run(verb, argument, out, scripted)
                    }
                    Some(native_probe::Request::Service(service)) => {
                        let service = service.as_str();
                        let id = littledors_runtime::boot::service_id(service);
                        let argument = if argument.is_empty() {
                            0
                        } else {
                            argument.parse::<u32>().map_err(|_| "IPC argument")?
                        };
                        let result =
                            crate::native_services::request_service(&self.modules, id, argument)
                                .ok_or("service unavailable")?;
                        output(writeln!(out, "{service} => {result}\r"))
                    }
                    None => Ok(()),
                }
            }
            6 => {
                let argument = littledors_sdk::memory_inventory::command_argument(args)
                    .ok_or("usage: MEM [ /C | /D | /F | /? ]")?;
                if native_probe::foreground_state().0
                    && storage::with(|vfs| vfs.stat("/bin/mem.xap")).is_ok()
                {
                    let mut overflow = false;
                    let status = native_probe::run_child(
                        "/bin/mem.xap",
                        &mut None,
                        argument,
                        Some(self),
                        |bytes| {
                            overflow |= out.push(bytes).is_err();
                        },
                    );
                    if overflow {
                        return Err("output limit");
                    }
                    return if status == b"native=hello-ok\r\n" {
                        Ok(())
                    } else {
                        output(out.push(status))
                    };
                }
                output(writeln!(
                    out,
                    "XAP 32 KiB | XSV 4 x 16 KiB | SHELL 16 KiB | FS heap 48 KiB\r"
                ))?;
                #[cfg(littledors_rp2350)]
                {
                    let (accounting, _) =
                        crate::load_arena::inventory(crate::load_arena::profile());
                    let free = accounting.free;
                    output(writeln!(
                        out,
                        "Arena free {} bytes | largest contiguous {} bytes\r",
                        free.total, free.largest
                    ))?;
                    if accounting.quarantined != 0 {
                        output(writeln!(
                            out,
                            "Arena isolated {} bytes\r",
                            accounting.quarantined
                        ))?;
                    }
                }
                Ok(())
            }
            7 => {
                let writable = storage::with(|vfs| Ok(vfs.service_state()))
                    .ok()
                    .flatten()
                    .is_some_and(|(_, mode)| mode == littledors_storage::Mode::Write);
                output(writeln!(
                    out,
                    "LittleDOʳS {} | ABI 1.0 | LittleFS {}\r",
                    self.board,
                    if writable { "read-write" } else { "read-only" }
                ))
            }
            8 => {
                for (id, image) in self.modules.iter().flatten() {
                    output(writeln!(
                        out,
                        "XSV {id:08X} @{:#010x} {} B\r",
                        image.base, image.bytes
                    ))?;
                }
                Ok(())
            }
            9 => {
                native_probe::verify_service(args)?;
                output(writeln!(
                    out,
                    "XSV verified. Set SERVICE in CONFIG.SYS and reboot.\r"
                ))
            }
            10 if args.is_empty() || args.eq_ignore_ascii_case("A:") => {
                output(writeln!(out, "A: mounted read-only\r"))
            }
            10 => Err("usage: MOUNT [A:]"),
            11 if scripted => Err("REBOOT is interactive"),
            11 => cortex_m::peripheral::SCB::sys_reset(),
            #[cfg(not(any(feature = "legacy-ro-mount", feature = "independent-littlefs")))]
            12..=15 => crate::littlefs_shell::run(op, args, out, scripted),
            _ => Err("unknown command"),
        }
    }
}

#[cfg(feature = "interactive-console")]
impl Output<'_> {
    pub(crate) fn remaining(&mut self) -> &mut [u8] {
        &mut self.bytes[self.used..]
    }
}

#[cfg(feature = "interactive-console")]
impl Console {
    pub(crate) fn poll_services(&self) {
        let _ = crate::native_services::poll_subscribers(&self.modules);
    }

    #[cfg(feature = "foreground-wait")]
    pub(crate) fn check_services(&self) -> Result<(), i32> {
        crate::native_services::poll_subscribers(&self.modules)
            .then_some(())
            .ok_or(littledors_sdk::IO)
    }

    #[cfg(feature = "foreground-wait")]
    pub(crate) fn wait_path(line: &str) -> Option<&str> {
        let line = line.trim();
        let (command, path) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
        command.eq_ignore_ascii_case("RUNWAIT").then_some(path.trim())
    }

    #[cfg(feature = "foreground-wait")]
    pub(crate) async fn wait_app(
        &self,
        path: &str,
        out: &mut Output<'_>,
        transfer: &mut impl for<'io> AsyncFnMut(native_probe::interactive::Transfer<'io>) -> Option<usize>,
    ) {
        use native_probe::interactive::{Mode, Session};
        if path.is_empty() {
            let _ = out.push(b"usage: RUNWAIT /path\r\n");
            return;
        }
        let mut canonical = [0; MAX_PATH_BYTES];
        let Ok(path) = crate::vfs_abi::resolve(crate::vfs_abi::Slot::Shell, path, &mut canonical)
        else {
            let _ = out.push(b"Error: path\r\n");
            return;
        };
        let mut app = match Session::start(path, self, Mode::Wait) {
            Ok(app) => app,
            Err(diagnostic) => {
                let _ = out.push(diagnostic);
                return;
            }
        };
        let status = app.run_wait(transfer).await;
        let (diagnostic, _) = app.finish(status, |bytes| { let _ = out.push(bytes); });
        let _ = out.push(diagnostic);
    }

    pub(crate) async fn cooperative(&mut self, line: &str, out: &mut Output<'_>) {
        #[cfg(feature = "stage1-upload")]
        if self.usbfile_worker().is_some_and(|source| crate::usbfile::local_command(source, line, out)) {
            return;
        }
        #[cfg(feature = "stage1-upload")]
        if crate::sd_packages::command(line, out).await {
            return;
        }
        let command = line.split_ascii_whitespace().next().unwrap_or("");
        // Board management and the legacy boot script interface retain
        // their existing dispatch while native RUN uses frontend turns.
        if !self.native || ["IME", "SDMSC", "SDSTATUS", "RUNRESUME"]
            .iter().any(|word| command.eq_ignore_ascii_case(word))
        {
            self.execute(line, out, false);
            return;
        }
        #[cfg(littledors_rp2350)]
        if crate::realtime::command(line.trim(), out) {
            return;
        }
        let result = match crate::shell_abi::execute(self.shell, self.modules, line, out) {
            Ok(Some(request)) => self.cooperative_spawn(request, out).await,
            Ok(None) => Ok(()),
            Err(error) => Err(error),
        };
        if let Err(error) = result {
            let _ = writeln!(out, "Error: {error}\r");
        }
    }

    async fn cooperative_spawn(&self, request: crate::shell_abi::Spawn, out: &mut Output<'_>) -> CommandResult {
        let path = core::str::from_utf8(&request.path[..request.length]).map_err(|_| "path")?;
        let mut buffer = [0; MAX_PATH_BYTES];
        let path = crate::vfs_abi::resolve(crate::vfs_abi::Slot::Shell, path, &mut buffer)
            .map_err(|_| "path")?;
        use native_probe::interactive::{Mode, Session};
        let Ok(mut app) = Session::start(path, self, Mode::Child) else {
            return Err("child load or INIT");
        };
        #[cfg(feature = "picocalc")]
        let mut prof_yield_us: u32 = 0;
        #[cfg(feature = "picocalc")]
        let mut last_yield = embassy_time::Instant::now().as_micros();
        let status = loop {
            let status = app.step(request.argument);
            if status != littledors_sdk::CONTINUE {
                break status;
            }
            #[cfg(feature = "picocalc")]
            {
                let ty = embassy_time::Instant::now().as_micros();
                if ty.wrapping_sub(last_yield) >= 2_000 {
                    embassy_futures::yield_now().await;
                    let after = embassy_time::Instant::now().as_micros();
                    prof_yield_us = prof_yield_us.wrapping_add(after.saturating_sub(ty) as u32);
                    last_yield = after;
                }
            }
            #[cfg(not(feature = "picocalc"))]
            embassy_futures::yield_now().await;
        };
        #[cfg(feature = "picocalc")]
        let prof_core = (
            app.prof_turns,
            app.prof_step_us,
            app.prof_kbd_us,
            app.prof_ime_us,
            app.prof_aud_us,
            app.prof_disp_us,
            app.prof_sub_us,
            prof_yield_us,
            crate::hardware_resources::spi_stream_prof_snapshot(),
        );
        #[cfg(feature = "stage4e-telemetry")]
        let s4e_fg_max = app.prof_turn_max_us;
        let mut full = false;
        let (result, ipc) = app.finish(status, |bytes| full |= out.push(bytes).is_err());
        if full {
            return Err("output limit");
        }
        #[cfg(feature = "picocalc")]
        {
            let (turns, step, kbd, ime, aud, disp, sub, yld, sp) = prof_core;
            let id = crate::hardware_resources::last_spi_rx();
            let _ = writeln!(
                out,
                "CORE turns={turns} step={step} kbd={kbd} ime={ime} aud={aud} disp={disp} sub={sub} yld={yld} scalls={} conv={} wait={} fnc={} hz={} peri={} id={:02x}{:02x}{:02x}{:02x}_{:02x}{:02x}{:02x}{:02x}\r",
                sp.calls,
                sp.conv_us,
                sp.wait_us,
                sp.fence_us,
                sp.actual_hz,
                sp.clk_peri,
                id[0],
                id[1],
                id[2],
                id[3],
                id[4],
                id[5],
                id[6],
                id[7]
            );
            #[cfg(all(feature = "stage4e-telemetry", feature = "stage4b-ime", littledors_rp2350))]
            {
                let (sd, fat, rc, rw_sum, rw_max) = crate::sd_storage::ime::take_telemetry();
                let _ = writeln!(
                    out,
                    "S4E sd={sd} fat={fat} rc={rc} rw_sum={rw_sum} rw_max={rw_max} fg_max={s4e_fg_max}\r"
                );
            }
        }
        output(out.push(result))?;
        if let Some(native_probe::Request::Service(service)) = ipc {
            let service = service.as_str();
            let id = littledors_runtime::boot::service_id(service);
            let result = crate::native_services::request_service(&self.modules, id, request.argument)
                .ok_or("service unavailable")?;
            output(writeln!(out, "{service} => {result}\r"))?;
        }
        Ok(())
    }
}
