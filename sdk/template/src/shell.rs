use littledors_sdk::{
    Api, COMMAND, INIT, INVALID, NOT_FOUND, STEP, UNSUPPORTED, console, vfs::Client,
};

const PATH_BYTES: usize = 128;
const PATH_ENTRIES: usize = 8;
const DEFAULT_PATH: &str = "/bin;/apps";
static mut SEARCH_PATH: ([u8; PATH_BYTES], Option<usize>) = ([0; PATH_BYTES], None);

struct Console<'a> {
    api: &'a Api,
    context: u32,
}

impl Console<'_> {
    fn call(&self, operation: u32, input: &[u8], out: &mut [u8]) -> Result<usize, i32> {
        let result = unsafe {
            (self.api.dispatch)(
                self.context,
                operation,
                input.as_ptr(),
                input.len() as u32,
                out.as_mut_ptr(),
                out.len() as u32,
            )
        };
        if result < 0 {
            Err(result)
        } else if result as usize <= out.len() {
            Ok(result as usize)
        } else {
            Err(INVALID)
        }
    }

    fn write(&self, text: &[u8]) -> Result<(), i32> {
        self.call(console::WRITE, text, &mut []).map(|_| ())
    }

    fn line(&self, text: &[u8]) -> Result<(), i32> {
        self.write(text)?;
        self.write(b"\r\n")
    }

    fn path(&self, value: Option<&str>) -> Result<(), i32> {
        // The loader runs this shell image serially. No reference to this
        // state escapes STEP or is passed across an ABI dispatch.
        let state = core::ptr::addr_of_mut!(SEARCH_PATH);
        if let Some(value) = value {
            let value = value.trim().as_bytes();
            if value.len() > PATH_BYTES
                || value.split(|&byte| byte == b';').count() > PATH_ENTRIES
                || value.contains(&0)
            {
                return self.line(b"Error: PATH limit");
            }
            unsafe {
                (&mut (*state).0)[..value.len()].copy_from_slice(value);
                (*state).1 = Some(value.len());
            }
            return Ok(());
        }
        let (bytes, len) = unsafe { state.read() };
        self.write(b"PATH=")?;
        self.line(len.map_or(DEFAULT_PATH.as_bytes(), |len| &bytes[..len]))
    }

    fn spawn(
        &self,
        fs: &Client<'_>,
        path: &str,
        argument: &str,
        explicit_run: bool,
    ) -> Result<(), i32> {
        let name = path.rsplit(['/', '\\']).next().unwrap_or("");
        let extension = name.rsplit_once('.').map(|(_, extension)| extension);
        if name.is_empty() || extension.is_some_and(|ext| ext.eq_ignore_ascii_case("XSV")) {
            return self.line(b"Error: unknown command");
        }
        if extension.is_some_and(|ext| !ext.eq_ignore_ascii_case("XAP")) {
            if !explicit_run {
                return self.line(b"Error: unknown command");
            }
            let mut request = [0; 260];
            let end = 4 + path.len();
            request
                .get_mut(4..end)
                .ok_or(INVALID)?
                .copy_from_slice(path.as_bytes());
            return self.submit(&mut request[..end], argument);
        }
        let suffix = if extension.is_none() { ".xap" } else { "" };
        // PATH is image-local state and STEP is serialized by the loader.
        let (bytes, len) = unsafe { core::ptr::addr_of!(SEARCH_PATH).read() };
        let search_path = len
            .map_or(Ok(DEFAULT_PATH), |len| core::str::from_utf8(&bytes[..len]))
            .map_err(|_| INVALID)?;
        let mut request = [0; 260];
        let directories = core::iter::once("").chain(
            search_path
                .split(';')
                .filter(|dir| !dir.is_empty() && !path.contains(['/', '\\'])),
        );
        for directory in directories {
            let separator = if directory.is_empty() || directory.ends_with(['/', '\\']) {
                ""
            } else {
                "/"
            };
            let end = 4 + directory.len() + separator.len() + path.len() + suffix.len();
            let Some(candidate) = request.get_mut(4..end) else {
                continue;
            };
            let mut offset = 0;
            for part in [directory, separator, path, suffix] {
                candidate[offset..offset + part.len()].copy_from_slice(part.as_bytes());
                offset += part.len();
            }
            let exists = |bytes: &[u8]| {
                core::str::from_utf8(bytes)
                    .ok()
                    .and_then(|path| fs.stat(path).ok())
                    .is_some_and(|metadata| !metadata.directory)
            };
            if !exists(candidate) {
                candidate.make_ascii_lowercase();
                if !exists(candidate) {
                    continue;
                }
            }
            return self.submit(&mut request[..end], argument);
        }
        if explicit_run {
            let end = 4 + path.len();
            request
                .get_mut(4..end)
                .ok_or(INVALID)?
                .copy_from_slice(path.as_bytes());
            return self.submit(&mut request[..end], argument);
        }
        self.line(b"Error: unknown command")
    }

    fn submit(&self, request: &mut [u8], argument: &str) -> Result<(), i32> {
        let argument = if argument.is_empty() {
            0
        } else {
            argument.parse::<u32>().map_err(|_| INVALID)?
        };
        request[..4].copy_from_slice(&argument.to_le_bytes());
        self.call(console::RUN, request, &mut []).map(|_| ())
    }

    fn run(&self, fs: &Client<'_>, line: &str) -> Result<(), i32> {
        let line = line.trim();
        let (verb, args) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
        let args = args.trim();
        if verb.is_empty() || verb.starts_with('#') {
            return Ok(());
        }
        if verb.eq_ignore_ascii_case("HELP") {
            let help = if cfg!(feature = "alternate-shell") {
                b"SDK alternate: HELP VER DIR CD TYPE RUN MEM SERVICES CLS ECHO PATH".as_slice()
            } else {
                b"HELP VER DIR CD TYPE RUN MEM SERVICES CLS ECHO PATH".as_slice()
            };
            return self.line(help);
        }
        if verb.eq_ignore_ascii_case("MEM") && fs.stat("/bin/mem.xap").is_ok() {
            use littledors_sdk::memory_inventory as inventory;
            let mut summary = [0; inventory::SUMMARY_BYTES];
            if self
                .call(
                    inventory::SUMMARY,
                    &[1, 0, 4, inventory::FAST],
                    &mut summary,
                )
                .is_ok()
            {
                let Some(argument) = inventory::command_argument(args) else {
                    return self.line(b"Usage: MEM [ /C | /D | /F | /? ]");
                };
                let mut request = *b"\0\0\0\0/bin/mem.xap";
                request[..4].copy_from_slice(&argument.to_le_bytes());
                return self.call(console::RUN, &request, &mut []).map(|_| ());
            }
        }
        for (name, operation) in [
            ("VER", console::VERSION_INFO),
            ("MEM", console::MEMORY_INFO),
            ("SERVICES", console::SERVICE_INFO),
            ("MODULES", console::SERVICE_INFO),
        ] {
            if verb.eq_ignore_ascii_case(name) {
                // GENERAL can list up to eight XSV records.
                let mut bytes = [0; 320];
                let size = self.call(operation, &[], &mut bytes)?;
                return self.line(&bytes[..size]);
            }
        }
        if verb.eq_ignore_ascii_case("DIR") {
            let mut bytes = [0; 272];
            let mut index = 0;
            while let Some((directory, name)) = fs.read_dir(args, index, &mut bytes)? {
                self.write(name.as_bytes())?;
                self.line(if directory { b"/" } else { b"" })?;
                index += 1;
            }
            return Ok(());
        }
        if verb.eq_ignore_ascii_case("CD") {
            return fs.chdir(args);
        }
        if verb.eq_ignore_ascii_case("TYPE") {
            let file = match fs.open(args) {
                Err(NOT_FOUND) if args.bytes().any(|byte| byte.is_ascii_uppercase()) => {
                    let mut path = [0; 256];
                    let path = path.get_mut(..args.len()).ok_or(INVALID)?;
                    path.copy_from_slice(args.as_bytes());
                    path.make_ascii_lowercase();
                    fs.open(core::str::from_utf8(path).map_err(|_| INVALID)?)?
                }
                result => result?,
            };
            let mut bytes = [0; 128];
            let result = (|| {
                loop {
                    let size = fs.read(file, &mut bytes)?;
                    if size == 0 {
                        return self.line(b"");
                    }
                    self.write(&bytes[..size])?;
                }
            })();
            fs.close(file)?;
            return result;
        }
        if verb.eq_ignore_ascii_case("RUN") {
            let (path, argument) = args.split_once(char::is_whitespace).unwrap_or((args, ""));
            return self.spawn(fs, path, argument.trim(), true);
        }
        if verb.eq_ignore_ascii_case("PATH") {
            return self.path((!args.is_empty()).then_some(args.strip_prefix('=').unwrap_or(args)));
        }
        if let Some((command, _)) = verb.split_once('=')
            && command.eq_ignore_ascii_case("PATH")
        {
            return self.path(Some(&line["PATH=".len()..]));
        }
        if verb.eq_ignore_ascii_case("CLS") {
            return self.write(b"\x1b[2J\x1b[H");
        }
        if verb.eq_ignore_ascii_case("ECHO") {
            return self.line(args.as_bytes());
        }
        if cfg!(feature = "alternate-shell") && verb.eq_ignore_ascii_case("LEGACY-PROBE") {
            return match self.call(COMMAND, b"SHELL", &mut []) {
                Err(UNSUPPORTED) => self.line(b"legacy COMMAND rejected"),
                _ => Err(INVALID),
            };
        }
        self.spawn(fs, verb, args, false)
    }
}

pub fn entry(api: &Api, context: u32, operation: u32) -> i32 {
    if operation == INIT {
        return console::NATIVE_INIT;
    }
    if operation != STEP {
        return 0;
    }
    let console = Console { api, context };
    let fs = unsafe { Client::new(api, context) };
    let mut bytes = [0; 256];
    let result = console
        .call(console::READ_LINE, &[], &mut bytes)
        .and_then(|size| core::str::from_utf8(&bytes[..size]).map_err(|_| INVALID))
        .and_then(|line| console.run(&fs, line));
    if result.is_err() {
        let _ = console.line(b"Error: command failed");
    }
    0
}
