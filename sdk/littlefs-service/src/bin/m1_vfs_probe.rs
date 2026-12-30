//! External XAP using only the existing public VFS 1.0 and 1.1 contracts.
#![no_std]
#![no_main]

use littledors_sdk::{
    Api, INIT, INVALID, IO, LOG, STEP, UNSUPPORTED, io,
    vfs::{self, Client, v11},
};

fn call(api: &Api, owner: u32, op: u32, input: &[u8], output: &mut [u8]) -> i32 {
    unsafe {
        (api.dispatch)(
            owner,
            op,
            input.as_ptr(),
            input.len() as u32,
            output.as_mut_ptr(),
            output.len() as u32,
        )
    }
}

fn clock(api: &Api, owner: u32) -> u64 {
    let mut now = [0; 8];
    let _ = call(api, owner, io::MONOTONIC, &io::VERSION, &mut now);
    u64::from_le_bytes(now)
}

fn log(api: &Api, owner: u32, text: &[u8]) {
    let _ = call(api, owner, LOG, text, &mut []);
}

fn elapsed(api: &Api, owner: u32, label: &[u8], micros: u64) {
    let mut line = [0; 64];
    line[..label.len()].copy_from_slice(label);
    let mut digits = [b'0'; 20];
    let mut number = micros;
    for digit in digits.iter_mut().rev() {
        *digit += (number % 10) as u8;
        number /= 10;
    }
    line[label.len()..label.len() + 20].copy_from_slice(&digits);
    line[label.len() + 20] = b'\n';
    log(api, owner, &line[..label.len() + 21]);
}

fn verify(api: &Api, owner: u32) -> Result<(), i32> {
    let client = unsafe { Client::new(api, owner) };
    client.discover()?;
    let mut long = [b'a'; 262];
    long[..7].copy_from_slice(b"/names/");
    let long = core::str::from_utf8(&long).map_err(|_| INVALID)?;
    let paths: [(&str, &[u8]); 5] = [
        ("/names/ascii.txt", b"NAME-ASCII-OK"),
        ("/names/日本語.txt", b"NAME-JP-OK"),
        ("/names/Tiếng.txt", b"NAME-NFC-OK"),
        ("/names/Tie\u{302}\u{301}ng.txt", b"NAME-NFD-OK"),
        (long, b"NAME-LONG-OK"),
    ];
    let mut seen = 0;
    let mut listing = [0; 261];
    for index in 0..=5 {
        let before = clock(api, owner);
        let entry = client.read_dir("/names", index, &mut listing)?;
        if index == 0 {
            elapsed(api, owner, b"m1-readdir-us=", clock(api, owner) - before)
        }
        let Some((directory, name)) = entry else {
            if index != 5 {
                return Err(IO);
            }
            break;
        };
        let id = paths
            .iter()
            .position(|(path, _)| &path[7..] == name)
            .ok_or(IO)?;
        if directory || seen & (1 << id) != 0 {
            return Err(IO);
        }
        seen |= 1 << id;
    }
    if seen != 31 {
        return Err(IO);
    }
    for (index, (path, expected)) in paths.into_iter().enumerate() {
        let before = clock(api, owner);
        let file = client.open(path)?;
        let opened = clock(api, owner);
        let mut output = [0; 32];
        let count = client.read(file, &mut output)?;
        let read = clock(api, owner);
        if &output[..count] != expected {
            return Err(IO);
        }
        client.close(file)?;
        if index == 0 {
            elapsed(api, owner, b"m1-open-us=", opened - before);
            elapsed(api, owner, b"m1-read-us=", read - opened);
        }
        log(api, owner, expected);
        log(api, owner, b"\n");
    }
    if call(
        api,
        owner,
        vfs::OPEN,
        b"/badnames/invalid-\xff.txt",
        &mut [0; 8],
    ) != INVALID
        || client.read_dir("/badnames", 0, &mut listing) != Err(IO)
    {
        return Err(IO);
    }
    let features = client.features()?;
    if features.flags != v11::ASYNC_COMPLETION || features.max_name != 255 {
        return Err(IO);
    }
    if client.open_ex(paths[0].0, v11::OPEN_WRITE) != Err(v11::READ_ONLY) {
        return Err(IO);
    }
    let v11::Started::Pending(completion) = client.open_ex(paths[0].0, v11::OPEN_READ)? else {
        return Err(IO);
    };
    let mut token = [0; 8];
    if client.poll(completion, &mut token)? != Some(8)
        || client.poll(completion, &mut token) != Err(v11::STALE)
    {
        return Err(IO);
    }
    let file = Client::opened(&token)?;
    let mut bytes = [0; 32];
    let count = client.read(file, &mut bytes)?;
    if &bytes[..count] != paths[0].1 {
        return Err(IO);
    }
    client.close(file)?;
    log(api, owner, b"M1-VFS-PASS\n");
    match client.open("/docs/m2-bench.bin") {
        Ok(file) => {
            client.close(file)?;
            bench(api, owner)?;
        }
        Err(littledors_sdk::NOT_FOUND) => {}
        Err(error) => return Err(error),
    }
    Ok(())
}

fn compare(api: &Api, owner: u32) -> Result<(), i32> {
    let client = unsafe { Client::new(api, owner) };
    let mut name = [0; 261];
    let before = clock(api, owner);
    if client.read_dir("/docs", 0, &mut name)? != Some((false, "readme.txt")) {
        return Err(IO);
    }
    elapsed(api, owner, b"m1-readdir-us=", clock(api, owner) - before);
    let before = clock(api, owner);
    let file = client.open("/docs/readme.txt")?;
    let opened = clock(api, owner);
    let mut output = [0; 32];
    let count = client.read(file, &mut output)?;
    let read = clock(api, owner);
    if count != output.len() {
        return Err(IO);
    }
    client.close(file)?;
    elapsed(api, owner, b"m1-open-us=", opened - before);
    elapsed(api, owner, b"m1-read-us=", read - opened);
    log(api, owner, b"M1-ASCII-PASS\n");
    Ok(())
}

fn bench(api: &Api, owner: u32) -> Result<(), i32> {
    let client = unsafe { Client::new(api, owner) };
    let file = client.open("/docs/m2-bench.bin")?;
    for random in [false, true] {
        let mut output = [0; 512];
        for index in 0..32u32 {
            let block = if random { (index * 13 + 9) % 32 } else { index };
            if random {
                client.seek(file, block * 512)?;
            }
            let size = client.read(file, &mut output)?;
            if size != output.len()
                || output
                    .iter()
                    .enumerate()
                    .any(|(index, &value)| value != (block * 17 + index as u32 * 29) as u8)
            {
                return Err(IO);
            }
        }
    }
    client.close(file)?;
    log(api, owner, b"M2-BENCH-PASS\n");
    Ok(())
}

#[unsafe(no_mangle)]
#[unsafe(link_section = ".text.module_entry")]
unsafe extern "C" fn module_entry(api: *const Api, owner: u32, op: u32, arg: u32) -> i32 {
    let api = unsafe { &*api };
    if !api.compatible(0) {
        return UNSUPPORTED;
    }
    match op {
        INIT | littledors_sdk::STOP | littledors_sdk::DEINIT => 0,
        STEP => {
            let result = match arg {
                1 => compare(api, owner),
                2 => bench(api, owner),
                _ => verify(api, owner),
            };
            result.map_or_else(|code| code, |()| 0)
        }
        _ => UNSUPPORTED,
    }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    loop {
        core::hint::spin_loop()
    }
}
