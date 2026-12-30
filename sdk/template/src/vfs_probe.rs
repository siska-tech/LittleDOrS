use core::sync::atomic::{AtomicU32, Ordering::Relaxed};
use littledors_sdk::{
    Api, CONTINUE, INIT, INVALID, IPC, LOG, NO_RESOURCE, START, STEP,
    vfs::{Client, FileId},
};

static TOKEN_LOW: AtomicU32 = AtomicU32::new(0);
static TOKEN_HIGH: AtomicU32 = AtomicU32::new(0);
static TICKS: AtomicU32 = AtomicU32::new(0);

fn save(file: FileId) {
    TOKEN_LOW.store(file.token() as u32, Relaxed);
    TOKEN_HIGH.store((file.token() >> 32) as u32, Relaxed);
}

fn saved() -> FileId {
    FileId::from_token(
        u64::from(TOKEN_LOW.load(Relaxed)) | (u64::from(TOKEN_HIGH.load(Relaxed)) << 32),
    )
}

fn take_byte(fs: &Client<'_>, id: FileId, expected: u8) -> Result<(), i32> {
    let mut byte = [0];
    if fs.read(id, &mut byte)? == 1 && byte[0] == expected {
        Ok(())
    } else {
        Err(INVALID)
    }
}

pub fn entry(api: &Api, context: u32, operation: u32, argument: u32) -> i32 {
    let fs = unsafe { Client::new(api, context) };
    if cfg!(feature = "vfs-service") {
        return match operation {
            INIT => {
                let status = unsafe {
                    (api.dispatch)(
                        context,
                        littledors_sdk::service::SUBSCRIBE_STEP,
                        littledors_sdk::service::VERSION.as_ptr(),
                        2,
                        core::ptr::null_mut(),
                        0,
                    )
                };
                if status != 0 {
                    return status;
                }
                fs.open("/AUTOEXEC.BAT").map(save).map_or_else(
                    |e| e,
                    |()| {
                        if cfg!(feature = "vfs-init-fail") {
                            INVALID
                        } else {
                            0
                        }
                    },
                )
            }
            START if cfg!(feature = "vfs-stop") => INVALID,
            START => take_byte(&fs, saved(), b'V').map_or_else(|e| e, |()| 0),
            littledors_sdk::STOP if cfg!(feature = "vfs-stop") => {
                take_byte(&fs, saved(), b'V').map_or_else(|e| e, |()| 0)
            }
            littledors_sdk::DEINIT
                if cfg!(any(feature = "vfs-stop", feature = "vfs-init-fail")) =>
            {
                let mut byte = [0];
                if saved().token() != 0 && fs.read(saved(), &mut byte) == Err(INVALID) {
                    0
                } else {
                    INVALID
                }
            }
            IPC if argument == 99 => saved().token() as i32,
            IPC if argument == 37 => {
                if TICKS.load(Relaxed) == 2 {
                    37
                } else {
                    0
                }
            }
            IPC => argument as i32,
            STEP => {
                let ticks = TICKS.load(Relaxed);
                let expected = match ticks {
                    0 => b'E',
                    1 => b'R',
                    _ => return 0,
                };
                take_byte(&fs, saved(), expected).map_or_else(
                    |e| e,
                    |()| {
                        TICKS.store(ticks + 1, Relaxed);
                        0
                    },
                )
            }
            _ => 0,
        };
    }
    if operation != STEP {
        return 0;
    }
    if matches!(argument, 37 | 99) {
        let name = b"EXTERNAL";
        return unsafe {
            (api.dispatch)(
                context,
                littledors_sdk::CALL,
                name.as_ptr(),
                name.len() as u32,
                core::ptr::null_mut(),
                0,
            )
        };
    }
    let result = (|| {
        if saved().token() == 0 {
            fs.discover()?;
            let mut cwd = [0; 16];
            if fs.cwd(&mut cwd)? != "/" {
                return Err(INVALID);
            }
            fs.chdir("/bin")?;
            let metadata = fs.stat("../AUTOEXEC.BAT")?;
            if metadata.directory || !metadata.read_only || metadata.size != 4 {
                return Err(INVALID);
            }
            let mut invalid_output = [0_u8; 8];
            let invalid = unsafe {
                (api.dispatch)(
                    context,
                    littledors_sdk::vfs::OPEN,
                    core::ptr::null(),
                    1,
                    invalid_output.as_mut_ptr(),
                    invalid_output.len() as u32,
                )
            };
            if invalid != INVALID {
                return Err(INVALID);
            }
            if argument != 0 {
                let mut byte = [0];
                if fs.read(FileId::from_token(argument.into()), &mut byte) != Err(INVALID) {
                    return Err(INVALID);
                }
            }
            let file = fs.open("../AUTOEXEC.BAT")?;
            take_byte(&fs, file, b'V')?;
            save(file);
            return Ok(CONTINUE);
        }
        let file = saved();
        take_byte(&fs, file, b'E')?;
        take_byte(&fs, file, b'R')?;
        fs.seek(file, 0)?;
        take_byte(&fs, file, b'V')?;
        fs.close(file)?;
        let mut byte = [0];
        if fs.read(file, &mut byte) != Err(INVALID) {
            return Err(INVALID);
        }
        let mut leaked = 0;
        for _ in 0..3 {
            let replacement = fs.open("/AUTOEXEC.BAT")?;
            if replacement == file || fs.read(file, &mut byte) != Err(INVALID) {
                return Err(INVALID);
            }
            leaked = replacement.token() as u32;
        }
        if fs.open("/AUTOEXEC.BAT") != Err(NO_RESOURCE) {
            return Err(INVALID);
        }
        let prefix = b"VFS probe passed: STEP seek stale owner capacity token=";
        let mut message = [0; 76];
        message[..prefix.len()].copy_from_slice(prefix);
        let mut digits = [0; 10];
        let mut start = digits.len();
        while leaked > 0 {
            start -= 1;
            digits[start] = b'0' + (leaked % 10) as u8;
            leaked /= 10;
        }
        let length = prefix.len() + digits.len() - start;
        message[prefix.len()..length].copy_from_slice(&digits[start..]);
        let status = unsafe {
            (api.dispatch)(
                context,
                LOG,
                message.as_ptr(),
                length as u32,
                core::ptr::null_mut(),
                0,
            )
        };
        Ok(status)
    })();
    result.unwrap_or_else(|status| status)
}
