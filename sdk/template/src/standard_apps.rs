use core::{fmt, str};

use littledors_sdk::{Api, INVALID, LOG, NO_RESOURCE, NOT_FOUND, STEP, UNSUPPORTED, vfs};

const NAME_RECORD: usize = 272;
const TEXT_BYTES: usize = 192;
const HEX_BYTES: usize = 48;
const CRC_LIMIT: usize = 64 * 1024;

struct Console<'a> {
    api: &'a Api,
    context: u32,
}

impl Console<'_> {
    fn print(&self, bytes: &[u8]) -> Result<(), i32> {
        let status = unsafe {
            (self.api.dispatch)(
                self.context,
                LOG,
                bytes.as_ptr(),
                bytes.len() as u32,
                core::ptr::null_mut(),
                0,
            )
        };
        if status == 0 { Ok(()) } else { Err(status) }
    }

    fn format(&self, arguments: fmt::Arguments<'_>) -> Result<(), i32> {
        struct Text<'a, 'b>(&'a Console<'b>);
        impl fmt::Write for Text<'_, '_> {
            fn write_str(&mut self, text: &str) -> fmt::Result {
                self.0.print(text.as_bytes()).map_err(|_| fmt::Error)
            }
        }
        fmt::write(&mut Text(self), arguments).map_err(|_| NO_RESOURCE)
    }
}

fn name_at<'a>(fs: &vfs::Client<'_>, ordinal: u32, record: &'a mut [u8]) -> Result<&'a str, i32> {
    match fs.read_dir("/", ordinal, record)? {
        Some((false, name)) => Ok(name),
        Some((true, _)) => Err(INVALID),
        None => Err(NOT_FOUND),
    }
}

fn with_file<T>(
    fs: &vfs::Client<'_>,
    path: &str,
    operation: impl FnOnce(vfs::FileId) -> Result<T, i32>,
) -> Result<T, i32> {
    let file = fs.open(path)?;
    let result = operation(file);
    let closed = fs.close(file);
    result.and_then(|value| closed.map(|()| value))
}

fn list(fs: &vfs::Client<'_>, console: &Console<'_>, start: u32) -> Result<(), i32> {
    let mut record = [0; NAME_RECORD];
    let mut printed = 0;
    for ordinal in start..=start.saturating_add(7) {
        let Some((directory, name)) = fs.read_dir("/", ordinal, &mut record)? else {
            break;
        };
        // Keep space for ordinal, type, and CR/LF. Long names get their own page.
        let width = 16 + name.len();
        if printed + width > 208 && printed != 0 {
            console.print(b"Next: ")?;
            decimal(console, ordinal)?;
            return console.print(b"\r\n");
        }
        let clipped = name
            .char_indices()
            .find(|(offset, _)| *offset > 180)
            .map_or(name, |(end, _)| &name[..end]);
        decimal(console, ordinal)?;
        console.print(if directory { b" D " } else { b" F " })?;
        console.print(clipped.as_bytes())?;
        console.print(b"\r\n")?;
        printed += width;
    }
    Ok(())
}

fn decimal(console: &Console<'_>, mut value: u32) -> Result<(), i32> {
    let mut digits = [0; 10];
    let mut start = digits.len();
    loop {
        start -= 1;
        digits[start] = b'0' + (value % 10) as u8;
        value /= 10;
        if value == 0 {
            return console.print(&digits[start..]);
        }
    }
}

fn dump(
    fs: &vfs::Client<'_>,
    console: &Console<'_>,
    file: vfs::FileId,
    page: u32,
) -> Result<(), i32> {
    let offset = page * HEX_BYTES as u32;
    fs.seek(file, offset)?;
    let mut bytes = [0; HEX_BYTES];
    let used = fs.read(file, &mut bytes)?;
    for (row, line) in bytes[..used].chunks(16).enumerate() {
        console.format(format_args!("{:08X}:", offset + row as u32 * 16))?;
        for byte in line {
            console.format(format_args!(" {byte:02X}"))?;
        }
        console.print(b"\r\n")?;
    }
    Ok(())
}

fn crc(fs: &vfs::Client<'_>, console: &Console<'_>, file: vfs::FileId) -> Result<(), i32> {
    let mut buf = [0; 256];
    let mut crc = u32::MAX;
    let mut total = 0;
    loop {
        let used = fs.read(file, &mut buf)?;
        if used == 0 {
            return console.format(format_args!("CRC32 {:08X} ({total} bytes)\r\n", !crc));
        }
        total += used;
        if total > CRC_LIMIT {
            console.print(b"CRC: 64 KiB limit\r\n")?;
            return Err(NO_RESOURCE);
        }
        for byte in &buf[..used] {
            crc ^= u32::from(*byte);
            for _ in 0..8 {
                crc = (crc >> 1) ^ (0xedb8_8320 & 0u32.wrapping_sub(crc & 1));
            }
        }
    }
}

fn bounded_read(fs: &vfs::Client<'_>, file: vfs::FileId, bytes: &mut [u8]) -> Result<usize, i32> {
    let mut used = 0;
    while used < bytes.len() {
        let count = fs.read(file, &mut bytes[used..])?;
        if count == 0 {
            return Ok(used);
        }
        used += count;
    }
    if fs.read(file, &mut [0])? == 0 {
        Ok(used)
    } else {
        Err(NO_RESOURCE)
    }
}

// EDIT uses a small script selected through FILEMGR. The edit buffer is volatile.
fn edit(fs: &vfs::Client<'_>, console: &Console<'_>, script: vfs::FileId) -> Result<(), i32> {
    let mut commands = [0; TEXT_BYTES];
    let used = bounded_read(fs, script, &mut commands)?;
    let mut lines = str::from_utf8(&commands[..used])
        .map_err(|_| INVALID)?
        .lines();
    let path = lines
        .next()
        .filter(|line| line.starts_with('/'))
        .ok_or(INVALID)?;
    let mut bytes = [0; TEXT_BYTES];
    let size = with_file(fs, path, |file| bounded_read(fs, file, &mut bytes))?;
    let mut buffer = str::from_utf8(&bytes[..size]).map_err(|_| INVALID)?;
    let mut replacement = None;
    for line in lines {
        if line == "SAVE" {
            console.print(b"EDIT: read-only storage\r\n")?;
            return Err(UNSUPPORTED);
        }
        let (index, text) = line
            .strip_prefix("REPLACE ")
            .and_then(|rest| rest.split_once(' '))
            .ok_or(INVALID)?;
        if replacement.is_some() {
            return Err(INVALID);
        }
        let index: usize = index.parse().map_err(|_| INVALID)?;
        replacement = Some((index, text));
    }
    if let Some((index, text)) = replacement {
        let mut prefix = 0;
        for _ in 0..index.min(TEXT_BYTES) {
            let end = buffer.find('\n').ok_or(INVALID)? + 1;
            prefix += end;
            buffer = &buffer[end..];
        }
        if index > TEXT_BYTES || buffer.is_empty() {
            return Err(INVALID);
        }
        let suffix = buffer.find('\n').map_or("", |offset| &buffer[offset..]);
        if prefix + text.len() + suffix.len() > TEXT_BYTES {
            return Err(NO_RESOURCE);
        }
        console.print(&bytes[..prefix])?;
        console.print(text.as_bytes())?;
        console.print(suffix.as_bytes())
    } else {
        console.print(buffer.as_bytes())
    }
}

pub fn entry(api: &Api, context: u32, operation: u32, argument: u32) -> i32 {
    if operation != STEP {
        return 0;
    }
    let fs = unsafe { vfs::Client::new(api, context) };
    let console = Console { api, context };
    let result = if cfg!(feature = "filemgr") {
        list(&fs, &console, argument)
    } else {
        let mut record = [0; NAME_RECORD];
        name_at(&fs, argument & 0xffff, &mut record).and_then(|path| {
            with_file(&fs, path, |file| {
                if cfg!(feature = "hexdump") {
                    dump(&fs, &console, file, argument >> 16)
                } else if cfg!(feature = "crc") {
                    crc(&fs, &console, file)
                } else {
                    edit(&fs, &console, file)
                }
            })
        })
    };
    result.map_or_else(|status| status, |()| 0)
}
