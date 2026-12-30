use littledors_sdk::{Api, EVENT, INIT, START, io, sd};

pub fn entry(api: &Api, context: u32, phase: u32, argument: u32) -> i32 {
    let dispatch = |operation, input: &[u8], output: &mut [u8]| unsafe {
        (api.dispatch)(
            context,
            operation,
            input.as_ptr(),
            input.len() as u32,
            output.as_mut_ptr(),
            output.len() as u32,
        )
    };
    if cfg!(feature = "storage-card") && phase == INIT {
        let mut registration = [0; 10];
        registration[..2].copy_from_slice(&sd::VERSION);
        for (name, token) in [b"\x01\x00SD".as_slice(), b"\x01\x00SD_DETECT"]
            .into_iter()
            .zip(registration[2..].chunks_exact_mut(4))
        {
            let status = dispatch(io::ACQUIRE, name, token);
            if status != 0 {
                return status;
            }
        }
        return dispatch(sd::REGISTER, &registration, &mut []);
    }
    if cfg!(feature = "storage-fat") && matches!(phase, START | EVENT) {
        return dispatch(sd::POLL, &sd::VERSION, &mut []);
    }
    if cfg!(feature = "storage-control") && phase == littledors_sdk::STEP {
        return dispatch(littledors_sdk::CALL, b"EXTERNAL", &mut []);
    }
    #[cfg(feature = "storage-probe")]
    if phase == INIT {
        return if dispatch(io::ACQUIRE, b"\x01\x00SD", &mut [0; 4]) == littledors_sdk::BUSY {
            0
        } else {
            littledors_sdk::INVALID
        };
    }
    #[cfg(feature = "storage-probe")]
    if phase == littledors_sdk::IPC {
        let fs = unsafe { littledors_sdk::vfs::Client::new(api, context) };
        return fixture::call(&fs, argument).unwrap_or_else(|status| status);
    }
    let _ = argument;
    0
}

#[cfg(feature = "storage-probe")]
mod fixture {
    use core::cell::UnsafeCell;
    use littledors_sdk::{
        INVALID,
        vfs::{Client, FileId},
    };

    struct Files(UnsafeCell<Option<(FileId, FileId)>>);
    // Core calls the resident XSV serially on Core 0.
    unsafe impl Sync for Files {}
    static FILES: Files = Files(UnsafeCell::new(None));

    fn read_byte(fs: &Client<'_>, id: FileId) -> Result<u8, i32> {
        let mut data = [0];
        if fs.read(id, &mut data)? == 1 {
            Ok(data[0])
        } else {
            Err(INVALID)
        }
    }

    fn byte(fs: &Client<'_>, id: FileId, expected: u8) -> Result<(), i32> {
        if read_byte(fs, id)? == expected {
            Ok(())
        } else {
            Err(INVALID)
        }
    }

    pub fn call(fs: &Client<'_>, argument: u32) -> Result<i32, i32> {
        let files = unsafe { &mut *FILES.0.get() };
        match argument {
            101 if files.is_none() => {
                let root = fs.open("/AUTOEXEC.BAT")?;
                let sd = fs.open("/sd/FATAPP.XAP")?;
                byte(fs, root, b'V')?;
                byte(fs, sd, b'L')?;
                *files = Some((root, sd));
            }
            102 | 103 => {
                let (root, old_sd) = files.ok_or(INVALID)?;
                if read_byte(fs, old_sd) != Err(INVALID) {
                    return Err(INVALID);
                }
                byte(fs, root, if argument == 102 { b'E' } else { b'R' })?;
                if argument == 103 {
                    let new = fs.open("/sd/FATAPP.XAP")?;
                    if new.token() == old_sd.token() {
                        return Err(INVALID);
                    }
                    byte(fs, new, b'L')?;
                    fs.close(new)?;
                    fs.close(root)?;
                    *files = None;
                }
            }
            _ => {}
        }
        Ok((argument & i32::MAX as u32) as i32)
    }
}
