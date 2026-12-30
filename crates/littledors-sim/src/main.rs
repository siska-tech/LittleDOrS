mod bench;
mod shell_extensions;
mod thumb;
mod trace;

use std::{
    cell::RefCell,
    env, fs,
    io::{self, BufRead, Write},
    process::ExitCode,
};

use littledors_runtime::{
    APP_BASE, APP_BYTES, Kind, Loaded, Module, SERVICE_BASE, SERVICE_BYTES, SERVICE_SLOTS,
    SHELL_BASE, SHELL_BYTES, Slot,
    boot::{BootConfig, service_description, service_id},
    services::Registry,
};
use littledors_sdk::{CALL, COMMAND, LOG, STEP};
use littledors_storage::sd::{Fat, VirtualSd};
use littledors_storage::{
    BLOCK_SIZE, FileType, IMAGE_SIZE, MountPoint, ReadOnlyVolume, Vfs, VirtualFlash, backup_payload,
};
use littledors_usb::bridge::{self, Budget, Mode, Plan};
use shell_extensions::{Environment, SimDisk};
use thumb::Cpu;

type Result<T> = std::result::Result<T, String>;

fn debug(error: impl std::fmt::Debug) -> String {
    format!("{error:?}")
}

struct Native {
    image: Loaded,
    code: usize,
    memory: Vec<u8>,
}

impl Native {
    fn load(bytes: &[u8], kind: Kind, base: u32, capacity: usize) -> Result<Self> {
        let module = Module::parse(bytes).map_err(debug)?;
        if module.kind != kind {
            return Err("wrong module kind".into());
        }
        let mut memory = vec![0; capacity];
        let image = Slot::new(base, capacity)
            .load(&module, &mut memory)
            .map_err(debug)?;
        memory.truncate(image.bytes);
        Ok(Self {
            image,
            code: module.code.len(),
            memory,
        })
    }

    fn invoke(
        &mut self,
        id: u32,
        op: u32,
        arg: u32,
        dispatch: impl FnMut(u32, u32, &[u8]) -> i32,
    ) -> Result<i32> {
        Cpu::invoke(
            &mut self.memory,
            self.image,
            self.code,
            id,
            op,
            arg,
            dispatch,
        )
        .map_err(debug)
    }
}

struct System<'a> {
    flash: &'a SimDisk,
    sd: Option<&'a dyn ReadOnlyVolume>,
    vfs: Vfs<'a>,
    services: Vec<(u32, String, Native)>,
    registry: Registry<SERVICE_SLOTS>,
    clock: u64,
    shell: Option<Native>,
    recovery: Option<String>,
    reboot: bool,
    usb: Option<Plan>,
    writable: bool,
    environment: Environment,
}

fn read_file(vfs: &mut Vfs<'_>, path: &str, cap: usize) -> Result<Vec<u8>> {
    let id = vfs.open(path).map_err(debug)?;
    let result = (|| {
        let mut output = Vec::new();
        let mut chunk = [0; 512];
        loop {
            let size = vfs.read(id, &mut chunk).map_err(debug)?;
            if size == 0 {
                return Ok(output);
            }
            if output.len() + size > cap {
                return Err(format!("{path}: file exceeds {cap} byte limit"));
            }
            output.extend_from_slice(&chunk[..size]);
        }
    })();
    vfs.close(id).map_err(debug)?;
    result
}

fn service_dispatch_with(
    modules: &mut [(u32, String, Native)],
    id: u32,
    op: u32,
    arg: u32,
    dispatch: impl FnMut(u32, u32, &[u8]) -> i32,
) -> i32 {
    modules
        .iter_mut()
        .find(|item| item.0 == id)
        .map_or(littledors_sdk::DEPENDENCY, |item| {
            item.2
                .invoke(id, op, arg, dispatch)
                .unwrap_or(littledors_sdk::IO)
        })
}

fn service_dispatch(modules: &mut [(u32, String, Native)], id: u32, op: u32, arg: u32) -> i32 {
    service_dispatch_with(modules, id, op, arg, |_, _, _| littledors_sdk::UNSUPPORTED)
}

impl<'a> System<'a> {
    #[cfg(test)]
    fn boot(flash: &'a SimDisk, watchdog: bool) -> Self {
        Self::boot_with_sd(flash, watchdog, None)
    }

    fn boot_with_sd(
        flash: &'a SimDisk,
        watchdog: bool,
        sd: Option<&'a dyn ReadOnlyVolume>,
    ) -> Self {
        let mut system = Self {
            flash,
            sd,
            vfs: Vfs::new(),
            services: vec![],
            registry: Registry::new(),
            clock: 0,
            shell: None,
            recovery: None,
            reboot: false,
            usb: None,
            writable: false,
            environment: Environment::default(),
        };
        let startup = system.start(watchdog);
        if let Err(error) = startup {
            system.recovery = Some(error);
        }
        system
    }

    fn mount_boot_image(&mut self) -> Result<()> {
        self.vfs.mount_device(self.flash).map_err(debug)?;
        if let Some(volume) = self.sd {
            self.vfs
                .mount_volume(MountPoint::Sd, volume)
                .map_err(debug)?;
        }
        Ok(())
    }

    fn start(&mut self, watchdog: bool) -> Result<()> {
        if watchdog {
            return Err("watchdog reset".into());
        }
        self.mount_boot_image()?;
        let config_bytes = read_file(&mut self.vfs, "/CONFIG.SYS", 4096)?;
        let config = BootConfig::parse(&config_bytes).map_err(debug)?;
        if config.realtime.is_some() {
            return Err("dedicated realtime XSV requires two target cores".into());
        }
        let shell = read_file(&mut self.vfs, config.shell, SHELL_BYTES)?;
        let mut shell = Native::load(&shell, Kind::App, SHELL_BASE, SHELL_BYTES)?;
        let shell_init = shell.invoke(0, littledors_sdk::INIT, 0, |_, _, _| {
            littledors_sdk::UNSUPPORTED
        })?;
        if shell_init != 0 {
            return Err(format!("SHELL init returned {shell_init}"));
        }
        let mut staged = Vec::new();
        let mut fixed = Vec::new();
        for path in config.services.into_iter().flatten() {
            let bytes = read_file(&mut self.vfs, path, SERVICE_BYTES)?;
            let module = Module::parse(&bytes).map_err(debug)?;
            fixed.push((!module.relocatable).then_some(module.base));
            staged.push((path, bytes));
        }
        let slots = littledors_runtime::service_slots(&fixed).map_err(debug)?;
        let mut descriptions = Vec::new();
        for (index, (path, bytes)) in staged.into_iter().enumerate() {
            let base = SERVICE_BASE + (slots[index] * SERVICE_BYTES) as u32;
            let native = Native::load(&bytes, Kind::Service, base, SERVICE_BYTES)?;
            let descriptor = service_description(path);
            self.services.push((descriptor.id, path.into(), native));
            descriptions.push(descriptor);
        }
        let mut usb = bridge::Registry::new(
            Mode::Normal,
            Budget {
                endpoint_limit: 15,
                packet_bytes: 320,
                hid_host: true,
            },
        );
        self.registry
            .start(&descriptions, self.clock, |id, op, arg| {
                service_dispatch_with(&mut self.services, id, op, arg, |context, call, payload| {
                    if op != littledors_sdk::INIT || context != id || call != bridge::REGISTER_CLASS
                    {
                        return littledors_sdk::UNSUPPORTED;
                    }
                    match usb.register(payload) {
                        Ok(()) => 0,
                        Err(_) => littledors_sdk::INVALID,
                    }
                })
            })
            .map_err(debug)?;
        self.usb = Some(usb.freeze().map_err(debug)?);
        self.shell = Some(shell);
        match read_file(&mut self.vfs, "/AUTOEXEC.BAT", 4096) {
            Ok(autoexec) => {
                let script = std::str::from_utf8(&autoexec).map_err(debug)?;
                for line in script
                    .lines()
                    .map(str::trim)
                    .filter(|line| !line.is_empty() && !line.starts_with('#'))
                {
                    self.input(line)?;
                    if self.reboot {
                        break;
                    }
                }
            }
            Err(_) => {
                // AUTOEXEC.BAT is optional. Other boot inputs remain mandatory.
            }
        }
        Ok(())
    }

    fn input(&mut self, line: &str) -> Result<()> {
        trace::emit(format_args!("input {} {line:?}", self.clock));
        if let Some(shell) = &mut self.shell
            && self.recovery.is_none()
        {
            let mut accepted = false;
            let status = shell.invoke(0, STEP, 0, |_, op, bytes| {
                accepted = op == COMMAND && bytes == b"SHELL";
                if accepted { 0 } else { littledors_sdk::INVALID }
            })?;
            if status != 0 || !accepted {
                return Err("SHELL did not request command processing".into());
            }
        }
        self.clock = self.clock.checked_add(1).ok_or("virtual clock overflow")?;
        if self.recovery.is_none()
            && let Err(error) = self.registry.tick(self.clock, |id, op, arg| {
                service_dispatch(&mut self.services, id, op, arg)
            })
        {
            self.recovery = Some(debug(error));
            return Err("service event failed; entering recovery".into());
        }
        self.command(line)
    }

    fn command(&mut self, line: &str) -> Result<()> {
        let (command, rest) = line
            .trim()
            .split_once(char::is_whitespace)
            .unwrap_or((line.trim(), ""));
        let rest = rest.trim();
        let command = command.to_ascii_uppercase();
        if self.recovery.is_some()
            && matches!(command.as_str(), "RUN" | "LOAD" | "SERVICES" | "MODULES")
        {
            return Err("unavailable in recovery".into());
        }
        match command.as_str() {
            "" => {}
            "HELP" => {
                println!(
                    "HELP VER DIR CD TYPE RUN MEM SYSINFO SERVICES MODULES LOAD MOUNT REBOOT ECHO SET PATH CLS COPY DEL REN MD RD"
                )
            }
            "ECHO" | "SET" | "PATH" | "CLS" => self.environment.command(&command, rest)?,
            "COPY" | "DEL" | "REN" | "MD" | "RD" => {
                if !self.writable || self.recovery.is_some() {
                    return Err("read-only volume; --writable enables transient host edits".into());
                }
                self.flash.edit(&mut self.vfs, &command, rest)?;
            }
            "VER" => println!("LittleDOʳS {}", env!("CARGO_PKG_VERSION")),
            "SYSINFO" => {
                println!(
                    "LittleDOʳS ABI 1.0 | Thumb instruction subset | ticks={}",
                    self.clock
                );
                if let Some(plan) = self.usb {
                    let mut descriptor = [0; 98];
                    let bytes = plan.configuration(&mut descriptor).map_err(debug)?;
                    println!(
                        "USB plan HID Host={} CDC={} MSC={} descriptor={bytes} B",
                        plan.hid_host(),
                        plan.cdc().is_some(),
                        plan.msc().is_some()
                    );
                }
            }
            "MEM" => println!(
                "XAP slot {APP_BYTES} B, shell slot {SHELL_BYTES} B, {} XSV slots x {SERVICE_BYTES} B, XSV used {} B",
                SERVICE_SLOTS,
                self.services
                    .iter()
                    .map(|item| item.2.image.bytes)
                    .sum::<usize>()
            ),
            "DIR" => {
                self.vfs
                    .read_dir(rest, |entry| {
                        println!(
                            "{}{}",
                            entry.name,
                            if entry.ty == FileType::Dir { "/" } else { "" }
                        );
                    })
                    .map_err(debug)?;
            }
            "CD" => self.vfs.chdir(rest).map_err(debug)?,
            "TYPE" => {
                let bytes = read_file(&mut self.vfs, rest, IMAGE_SIZE)?;
                io::stdout().write_all(&bytes).map_err(debug)?;
                if !bytes.ends_with(b"\n") {
                    println!();
                }
            }
            "RUN" => {
                let (path, argument) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
                self.run_app(path, argument.trim())?;
            }
            "SERVICES" => {
                for service in self.registry.services() {
                    let path = &self
                        .services
                        .iter()
                        .find(|item| item.0 == service.id)
                        .unwrap()
                        .1;
                    println!("{path} v{}", service.version);
                }
            }
            "MODULES" => {
                for (_, path, native) in &self.services {
                    println!(
                        "{path} @{:#010x} {} B",
                        native.image.base, native.image.bytes
                    );
                }
            }
            "LOAD" => {
                let bytes = read_file(&mut self.vfs, rest, SERVICE_BYTES)?;
                let module = Module::parse(&bytes).map_err(debug)?;
                if module.kind != Kind::Service {
                    return Err("LOAD expects an XSV".into());
                }
                println!(
                    "Validated {rest}. Add SERVICE={rest} to CONFIG.SYS and reboot to activate."
                );
            }
            "MOUNT" if rest.is_empty() => {
                self.vfs.stat("/").map_err(debug)?;
                println!("A: read-only boot image");
                if self.vfs.is_auxiliary_path("/sd") {
                    println!("/sd read-only SD image");
                }
            }
            "MOUNT" if rest.eq_ignore_ascii_case("A:") => {
                if self.vfs.is_auxiliary_path("/sd") {
                    self.vfs.remount_device(self.flash).map_err(debug)?;
                } else {
                    match self.vfs.unmount() {
                        Ok(()) | Err(littledors_storage::VfsError::NotMounted) => {}
                        Err(error) => return Err(debug(error)),
                    }
                    self.mount_boot_image()?;
                }
                println!("A: mounted read-only");
            }
            "MOUNT" => return Err("usage: MOUNT [A:]".into()),
            "REBOOT" => self.reboot = true,
            _ => return Err(format!("unknown command: {command}")),
        }
        Ok(())
    }

    fn run_app(&mut self, path: &str, argument: &str) -> Result<()> {
        let bytes = read_file(&mut self.vfs, path, APP_BYTES).or_else(|error| {
            if !path.contains(['/', '\\']) {
                for directory in self.environment.search_path.split(';') {
                    let candidate = format!("{directory}/{}", path.to_ascii_lowercase());
                    if let Ok(bytes) = read_file(&mut self.vfs, &candidate, APP_BYTES) {
                        return Ok(bytes);
                    }
                }
            }
            Err(error)
        })?;
        let mut module = Native::load(&bytes, Kind::App, APP_BASE, APP_BYTES)?;
        let mut failure = None;
        for operation in [littledors_sdk::INIT, STEP, littledors_sdk::DEINIT] {
            if operation == STEP && failure.is_some() {
                continue;
            }
            let mut requested = None;
            let status = module.invoke(0, operation, 0, |_, op, input| {
                let Ok(text) = std::str::from_utf8(input) else {
                    return littledors_sdk::INVALID;
                };
                match op {
                    LOG => {
                        println!("{text}");
                        0
                    }
                    COMMAND if matches!(text, "TYPE" | "DIR" | "SYSINFO") => {
                        requested = Some(format!("{text} {argument}"));
                        0
                    }
                    CALL => {
                        let Some(name) = littledors_runtime::boot::CallName::parse(input) else {
                            return littledors_sdk::INVALID;
                        };
                        let argument = if argument.is_empty() {
                            0
                        } else if let Ok(value) = argument.parse::<u32>() {
                            value
                        } else {
                            return littledors_sdk::INVALID;
                        };
                        let id = service_id(name.as_str());
                        trace::emit(format_args!("ipc {id:08x} {text:?}"));
                        match self.registry.call(id, 1, argument, |id, op, arg| {
                            service_dispatch(&mut self.services, id, op, arg)
                        }) {
                            Ok(value) => {
                                println!("{text} => {value}");
                                0
                            }
                            Err(_) => littledors_sdk::DEPENDENCY,
                        }
                    }
                    _ => littledors_sdk::UNSUPPORTED,
                }
            });
            let result = match status {
                Ok(0) => requested.map_or(Ok(()), |requested| self.command(&requested)),
                Ok(status) => Err(format!("module operation {operation} returned {status}")),
                Err(error) => Err(error),
            };
            if let Err(error) = result {
                failure.get_or_insert(error);
            }
        }
        failure.map_or(Ok(()), Err)
    }
}

fn run() -> Result<()> {
    const USAGE: &str = "usage: littledors-sim --image IMAGE [--sd-image IMAGE] [--watchdog] [--corrupt-superblocks] [--trace FILE] [--record FILE | --replay FILE] [--writable]";
    let args: Vec<_> = env::args().skip(1).collect();
    if let [command, path] = args.as_slice()
        && command == "--benchmark"
    {
        return bench::run(path);
    }
    let [flag, path, options @ ..] = args.as_slice() else {
        return Err(USAGE.into());
    };
    if flag != "--image" {
        return Err(USAGE.into());
    }
    let (mut watchdog, mut corrupt, mut writable) = (false, false, false);
    let (mut record, mut replay) = (None, None);
    let mut sd_image = None;
    let mut options = options.iter();
    while let Some(option) = options.next() {
        match option.as_str() {
            "--watchdog" => watchdog = true,
            "--corrupt-superblocks" => corrupt = true,
            "--writable" => writable = true,
            "--sd-image" if sd_image.is_none() => {
                sd_image = Some(fs::read(options.next().ok_or(USAGE)?).map_err(debug)?);
            }
            "--trace" => trace::open(options.next().ok_or(USAGE)?.as_ref()).map_err(debug)?,
            "--record" if replay.is_none() && record.is_none() => {
                record = Some(fs::File::create_new(options.next().ok_or(USAGE)?).map_err(debug)?);
            }
            "--replay" if record.is_none() && replay.is_none() => {
                replay = Some(fs::File::open(options.next().ok_or(USAGE)?).map_err(debug)?);
            }
            _ => return Err(USAGE.into()),
        }
    }
    let sd = sd_image
        .as_deref()
        .map(VirtualSd::new)
        .transpose()
        .map_err(debug)?;
    let fat = sd.as_ref().map(Fat::mount).transpose().map_err(debug)?;
    let sd_volume = fat.as_ref().map(|volume| volume as &dyn ReadOnlyVolume);
    let image = fs::read(path).map_err(debug)?;
    let partition = if image.len() == IMAGE_SIZE {
        image.as_slice()
    } else {
        match backup_payload(&image) {
            Ok(partition) => partition,
            Err(error) => {
                // Give the recovery shell a deliberately unmountable device.
                eprintln!("Invalid image: {error:?}");
                &[]
            }
        }
    };
    let mut flash = if partition.is_empty() {
        VirtualFlash::erased()
    } else {
        VirtualFlash::from_image(partition)
    }
    .map_err(debug)?;
    if corrupt {
        let masks = flash.bytes()[..2 * BLOCK_SIZE].to_vec();
        flash.corrupt(0, &masks).map_err(debug)?;
    }
    let flash = SimDisk(RefCell::new(flash));
    let mut stdin: Box<dyn BufRead> = match replay {
        Some(file) => Box::new(io::BufReader::new(file)),
        None => Box::new(io::stdin().lock()),
    };
    let mut line = String::new();
    loop {
        let mut system = System::boot_with_sd(&flash, watchdog, sd_volume);
        system.writable = writable;
        if system.reboot {
            return Err("AUTOEXEC.BAT requested a reboot loop".into());
        }
        watchdog = false;
        if let Some(error) = &system.recovery {
            println!("LittleDOʳS RECOVERY: {error}");
        } else {
            println!(
                "LittleDOʳS | XSV services loaded: {}",
                system.registry.services().count()
            );
        }
        while !system.reboot {
            print!("A:{}> ", system.vfs.cwd().replace('/', "\\"));
            io::stdout().flush().map_err(debug)?;
            line.clear();
            if stdin.read_line(&mut line).map_err(debug)? == 0 {
                return trace::finish().map_err(debug);
            }
            if let Some(record) = &mut record {
                record.write_all(line.as_bytes()).map_err(debug)?;
            }
            if let Err(error) = system.input(line.trim()) {
                eprintln!("{error}");
            }
        }
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use littledors_runtime::{HEADER, checksum};
    use littledors_storage::{GEOMETRY, legacy_options};
    use littlefs_rust::ImageBuilder;

    fn capsule(base: u32, kind: Kind, abi: u8, ram: u32) -> Vec<u8> {
        let mut bytes = vec![0; HEADER + 4];
        bytes[..12].copy_from_slice(b"LDM1\x01\x00\x40\x00\x01\x00\x00\x00");
        bytes[9] = kind as u8;
        bytes[10] = abi;
        for (offset, value) in [(16, base), (24, 4), (40, 128), (44, ram), (56, 68)] {
            bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        }
        bytes[HEADER..].copy_from_slice(&[0x00, 0x20, 0x70, 0x47]);
        let crc = checksum(&bytes);
        bytes[60..64].copy_from_slice(&crc.to_le_bytes());
        bytes
    }

    fn flash(config: &[u8], shell: bool, services: Option<&[u8]>) -> SimDisk {
        let mut builder = ImageBuilder::new_with_options(GEOMETRY, legacy_options()).unwrap();
        builder.add_inline_file("/CONFIG.SYS", config).unwrap();
        if shell {
            let module = capsule(SHELL_BASE, Kind::App, 1, 136);
            builder.add_inline_file("/shell.xap", &module).unwrap();
        }
        if let Some(bytes) = services {
            builder.add_inline_file("/bad.xsv", bytes).unwrap();
        }
        SimDisk(RefCell::new(
            VirtualFlash::from_image(&builder.build().unwrap()).unwrap(),
        ))
    }

    #[test]
    fn recovery_retains_original_flash_for_invalid_config_or_missing_shell() {
        for (config, error) in [
            (&b"SHELL /shell.xap"[..], "Syntax"),
            (&b"SHELL=/shell.xap"[..], "NotFound"),
        ] {
            let flash = flash(config, false, None);
            let before = flash.0.borrow().bytes().to_vec();
            let system = System::boot(&flash, false);
            assert!(system.recovery.unwrap().contains(error));
            assert_eq!(flash.0.borrow().bytes(), before);
        }
    }

    #[test]
    fn rejects_invalid_abi_or_ram_before_publishing_services() {
        let config = b"SHELL=/shell.xap\nSERVICE=/bad.xsv\n";
        for (abi, ram, expected) in [(2, 136, "Abi"), (1, 65536, "NoMemory")] {
            let bytes = capsule(SERVICE_BASE, Kind::Service, abi, ram);
            let flash = flash(config, true, Some(&bytes));
            let system = System::boot(&flash, false);
            assert_eq!(system.recovery.as_deref(), Some(expected));
            assert_eq!(system.registry.services().count(), 0);
        }
    }

    #[test]
    fn failed_app_init_skips_step_and_attempts_deinit() {
        let flash = flash(b"SHELL=/shell.xap", true, None);
        let mut app = capsule(APP_BASE, Kind::App, 1, 136);
        app[HEADER] = 1; // MOVS r0, #1; BX LR
        let crc = checksum(&app);
        app[60..64].copy_from_slice(&crc.to_le_bytes());
        let entries = [("failure.xap", app.as_slice())];
        let volume = littledors_storage::RamVolume::new(&entries).unwrap();
        let mut system = System::boot_with_sd(&flash, false, Some(&volume));
        let path =
            std::env::temp_dir().join(format!("littledors-app-init-{}.trace", std::process::id()));
        trace::open(&path).unwrap();
        let result = system.run_app("/sd/failure.xap", "");
        trace::finish().unwrap();
        let observed = std::fs::read_to_string(&path).unwrap();
        std::fs::remove_file(path).unwrap();
        assert_eq!(result, Err("module operation 0 returned 1".into()));
        assert!(observed.contains("exit 00000000 0 "));
        assert!(observed.contains("exit 00000000 5 "));
        assert!(!observed.contains("exit 00000000 2 "));
    }

    #[test]
    fn writable_shell_edits_are_visible_after_remount_and_read_only_is_enforced() {
        let flash = flash(b"SHELL=/shell.xap", true, None);
        let mut system = System::boot(&flash, false);
        assert!(system.command("MD /tmp").is_err());
        system.writable = true;
        for command in ["MD /tmp", "COPY /CONFIG.SYS /tmp/a", "REN /tmp/a /tmp/b"] {
            system.command(command).unwrap();
        }
        assert_eq!(
            read_file(&mut system.vfs, "/tmp/b", 32).unwrap(),
            b"SHELL=/shell.xap"
        );
        assert!(system.vfs.stat("/tmp/a").is_err());
        assert!(system.command("RD /tmp").is_err());
        system.command("DEL /tmp/b").unwrap();
        system.command("RD /tmp").unwrap();
        assert!(system.vfs.stat("/tmp").is_err());
    }

    #[test]
    fn auxiliary_mount_survives_writable_boot_volume_edits() {
        let flash = flash(b"SHELL=/shell.xap", true, None);
        let sd = littledors_storage::RamVolume::new(&[("input", b"external")]).unwrap();
        let mut system = System::boot_with_sd(&flash, false, Some(&sd));
        assert!(system.recovery.is_none());
        system.writable = true;
        system.command("CD /sd").unwrap();
        let handle = system.vfs.open("input").unwrap();
        assert!(
            system
                .command("DEL input")
                .unwrap_err()
                .contains("read-only")
        );
        assert!(
            system
                .command("COPY /CONFIG.SYS /sd/file")
                .unwrap_err()
                .contains("read-only")
        );
        system.command("MD /tmp").unwrap();
        system.command("MOUNT A:").unwrap();
        assert_eq!(system.vfs.cwd(), "/sd");
        let mut data = [0; 8];
        assert_eq!(system.vfs.read(handle, &mut data).unwrap(), 8);
        assert_eq!(&data, b"external");
        assert_eq!(system.vfs.stat("/tmp").unwrap().ty, FileType::Dir);
    }
}
