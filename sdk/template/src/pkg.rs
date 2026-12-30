use littledors_sdk::{Api, INVALID, IO, LOG, STEP, UNSUPPORTED, package, vfs};
use sha2_const_stable::Sha256;

fn read(fs: &vfs::Client<'_>, handle: vfs::FileId, output: &mut [u8]) -> Result<(), i32> {
    let mut offset = 0;
    while offset < output.len() {
        let count = fs.read(handle, &mut output[offset..])?;
        if count == 0 {
            return Err(IO);
        }
        offset += count;
    }
    Ok(())
}

fn word(bytes: &[u8]) -> usize {
    u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize
}

fn inspect(api: &Api, context: u32, ordinal: u32) -> Result<(), i32> {
    let fs = unsafe { vfs::Client::new(api, context) };
    let mut record = [0; 272];
    let Some((false, path)) = fs.read_dir("/", ordinal, &mut record)? else {
        return Err(INVALID);
    };
    let size = fs.stat(path)?.size as usize;
    if !(8 + 64 + 32..=128 * 1024).contains(&size) {
        return Err(INVALID);
    }
    let file = fs.open(path)?;
    let result = (|| {
        let mut header = [0; 8];
        read(&fs, file, &mut header)?;
        let manifest_len = word(&header[4..]);
        if &header[..4] != b"LDP1" || manifest_len > 224 || 8 + manifest_len + 64 + 32 > size {
            return Err(INVALID);
        }
        let mut manifest = [0; 224];
        let text = &mut manifest[..manifest_len];
        read(&fs, file, text)?;
        let mut module = [0; 64];
        read(&fs, file, &mut module)?;
        let module_len = size - 8 - manifest_len - 32;
        if &module[..8] != b"LDM1\x01\x00\x40\x00"
            || module[8] != 1
            || module[10] != 1
            || word(&module[56..60]) != module_len
            || package::validate(text, module[9], module[11]).is_err()
        {
            return Err(INVALID);
        }
        let mut hash = Sha256::new().update(&header).update(text).update(&module);
        let expected_crc = word(&module[60..64]) as u32;
        module[60..].fill(0);
        let mut crc = update_crc(u32::MAX, &module);
        let mut buffer = [0; 256];
        let mut left = module_len - module.len();
        while left != 0 {
            let take = left.min(buffer.len());
            read(&fs, file, &mut buffer[..take])?;
            hash = hash.update(&buffer[..take]);
            crc = update_crc(crc, &buffer[..take]);
            left -= take;
        }
        let mut expected_hash = [0; 32];
        read(&fs, file, &mut expected_hash)?;
        if hash.finalize() != expected_hash || !crc != expected_crc {
            return Err(INVALID);
        }
        log(api, context, b"LDP1 digest and metadata verified\r\n");
        log(api, context, text);
        Ok(())
    })();
    let closed = fs.close(file);
    result.and(closed)
}

fn update_crc(mut state: u32, bytes: &[u8]) -> u32 {
    for &byte in bytes {
        state ^= u32::from(byte);
        for _ in 0..8 {
            state = (state >> 1) ^ (0xedb8_8320 & 0u32.wrapping_sub(state & 1));
        }
    }
    state
}

fn log(api: &Api, context: u32, bytes: &[u8]) {
    unsafe {
        (api.dispatch)(
            context,
            LOG,
            bytes.as_ptr(),
            bytes.len() as u32,
            core::ptr::null_mut(),
            0,
        )
    };
}

pub fn entry(api: &Api, context: u32, operation: u32, argument: u32) -> i32 {
    if operation != STEP {
        return 0;
    }
    if argument >= 0x10000 {
        log(api, context, b"PKG: read-only storage\r\n");
        return UNSUPPORTED;
    }
    inspect(api, context, argument).map_or_else(
        |status| {
            log(api, context, b"PKG: invalid or inaccessible package\r\n");
            status
        },
        |()| 0,
    )
}
