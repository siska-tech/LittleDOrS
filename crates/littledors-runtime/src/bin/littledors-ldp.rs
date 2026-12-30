use std::{
    env,
    fs::{self, File},
    io::{Read, Write},
    path::Path,
};

use littledors_runtime::{
    APP_BASE, APP_BYTES, FIXED_SERVICE_SLOTS, Kind, Module, SERVICE_BASE, SERVICE_BYTES,
};
use littledors_storage::{IMAGE_SIZE, WritableVolume};
use sha2_const_stable::Sha256;

const LIMIT: usize = 128 * 1024;
const MAGIC: &[u8] = b"LDP1";

fn read(path: &Path) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    File::open(path)
        .and_then(|file| file.take((LIMIT + 1) as u64).read_to_end(&mut bytes))
        .map_err(|error| error.to_string())?;
    if bytes.len() > LIMIT {
        return Err("file exceeds LDP1 limit".into());
    }
    Ok(bytes)
}

fn validate_manifest(manifest: &str, module: &[u8]) -> Result<(), String> {
    let parsed = Module::parse(module).map_err(|error| format!("LDM1: {error:?}"))?;
    littledors_sdk::package::validate(
        manifest.as_bytes(),
        parsed.kind as u8,
        parsed.required_minor,
    )
    .map_err(|error| format!("LDP1 manifest: {error:?}"))
}

fn seal(manifest: &str, module: &[u8]) -> Result<Vec<u8>, String> {
    validate_manifest(manifest, module)?;
    let mut bytes = Vec::new();
    bytes.extend_from_slice(MAGIC);
    bytes.extend_from_slice(&(manifest.len() as u32).to_le_bytes());
    bytes.extend_from_slice(manifest.as_bytes());
    bytes.extend_from_slice(module);
    let digest = Sha256::new().update(&bytes).finalize();
    bytes.extend_from_slice(&digest);
    if bytes.len() > LIMIT {
        return Err("package exceeds LDP1 limit".into());
    }
    Ok(bytes)
}

fn verify(bytes: &[u8]) -> Result<(&str, &[u8]), String> {
    if bytes.len() > LIMIT {
        return Err("package exceeds LDP1 limit".into());
    }
    let end = bytes.len().checked_sub(32).ok_or("missing SHA-256")?;
    let (payload, digest) = bytes.split_at(end);
    if !payload.starts_with(MAGIC) || payload.len() < 8 {
        return Err("invalid LDP1 header".into());
    }
    if Sha256::new().update(payload).finalize() != digest {
        return Err("SHA-256 mismatch".into());
    }
    let size = u32::from_le_bytes(payload[4..8].try_into().unwrap()) as usize;
    let (manifest, module) = payload[8..]
        .split_at_checked(size)
        .ok_or("truncated manifest")?;
    let manifest = std::str::from_utf8(manifest).map_err(|error| error.to_string())?;
    validate_manifest(manifest, module)?;
    Ok((manifest, module))
}

fn destination(manifest: &str, module: &[u8]) -> Result<String, String> {
    let parsed = Module::parse(module).map_err(|error| format!("LDM1: {error:?}"))?;
    let file = manifest
        .lines()
        .nth(7)
        .and_then(|line| line.strip_prefix("file="))
        .ok_or("file field")?;
    let (dir, capacity, fits) = match parsed.kind {
        Kind::App => (
            "/bin",
            APP_BYTES,
            parsed.load(&mut vec![0; APP_BYTES], APP_BASE).is_ok(),
        ),
        Kind::Service => (
            "/sys",
            SERVICE_BYTES,
            (0..FIXED_SERVICE_SLOTS).any(|index| {
                let base = SERVICE_BASE + (index * SERVICE_BYTES) as u32;
                parsed.load(&mut vec![0; SERVICE_BYTES], base).is_ok()
            }),
        ),
    };
    if !fits || module.len() > capacity {
        return Err("LDM1 does not fit this profile".into());
    }
    Ok(format!("{dir}/{}", file.to_ascii_lowercase()))
}

fn modify(volume: &mut WritableVolume, package: &[u8], install: bool) -> Result<(), String> {
    let (manifest, module) = verify(package)?;
    let path = destination(manifest, module)?;
    if install {
        volume
            .create(&path, module)
            .map_err(|err| format!("install {path}: {err:?}"))
    } else {
        let installed = volume
            .read_file(&path)
            .map_err(|err| format!("{path}: {err:?}"))?;
        if installed != module {
            return Err(format!("installed file differs from package: {path}"));
        }
        volume
            .remove(&path)
            .map_err(|err| format!("remove {path}: {err:?}"))
    }
}

fn publish_image(output: &Path, bytes: &[u8]) -> Result<(), String> {
    let name = output.file_name().ok_or("output must be an image file")?;
    let mut temporary_name = name.to_os_string();
    temporary_name.push(format!(".{}.partial", std::process::id()));
    let temporary = output.with_file_name(temporary_name);
    let mut file = File::create_new(&temporary).map_err(|err| err.to_string())?;
    let result = file.write_all(bytes).and_then(|()| file.sync_all());
    drop(file);
    // The complete copy becomes visible in one no-overwrite link operation.
    // Image filesystems that cannot hard-link are rejected.
    let result = result.and_then(|()| fs::hard_link(&temporary, output));
    let cleanup = fs::remove_file(&temporary);
    if let Err(error) = cleanup {
        eprintln!(
            "could not remove working file {}: {error}",
            temporary.display()
        );
    }
    result.map_err(|err| err.to_string())
}

fn run() -> Result<(), String> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    match args.as_slice() {
        [command, manifest, module, output] if command == "pack" => {
            let metadata = read(Path::new(manifest))?;
            let metadata = std::str::from_utf8(&metadata).map_err(|error| error.to_string())?;
            let package = seal(
                metadata.strip_suffix('\n').unwrap_or(metadata),
                &read(Path::new(module))?,
            )?;
            File::create_new(output)
                .and_then(|mut file| file.write_all(&package))
                .map_err(|error| error.to_string())?;
        }
        [command, file] if command == "verify" => {
            println!("{}", verify(&read(Path::new(file))?)?.0)
        }
        [command, input, package, output] if command == "install" || command == "remove" => {
            let mut image = Vec::new();
            File::open(input)
                .and_then(|file| file.take((IMAGE_SIZE + 1) as u64).read_to_end(&mut image))
                .map_err(|err| err.to_string())?;
            let mut volume =
                WritableVolume::mount(&image).map_err(|err| format!("image: {err:?}"))?;
            modify(
                &mut volume,
                &read(Path::new(package))?,
                command == "install",
            )?;
            let finished = volume.finish().map_err(|err| format!("sync: {err:?}"))?;
            publish_image(Path::new(output), &finished)?;
        }
        _ => {
            return Err(
                "usage: littledors-ldp pack MANIFEST MODULE OUTPUT | verify PACKAGE | install|remove IMAGE PACKAGE NEW_IMAGE".into(),
            );
        }
    }
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("{error}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use littledors_runtime::{APP_BASE, HEADER, checksum};

    const MANIFEST: &str = "name=example\nversion=0.1.0\nkind=XAP\narchitecture=armv6-m\nabi=1.0\ndependencies=\nresources=\nfile=example.XAP\nlicense=NOASSERTION";

    fn app() -> Vec<u8> {
        let mut bytes = vec![0; HEADER + 4];
        bytes[..12].copy_from_slice(b"LDM1\x01\x00\x40\x00\x01\x01\x01\x00");
        for (offset, value) in [(16, APP_BASE), (24, 2), (40, 128), (44, 136), (56, 68)] {
            bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        }
        bytes[HEADER..HEADER + 2].copy_from_slice(&[0x70, 0x47]);
        let crc = checksum(&bytes);
        bytes[60..64].copy_from_slice(&crc.to_le_bytes());
        bytes
    }

    #[test]
    fn verifies_capsule_and_rejects_forged_metadata_with_valid_hash() {
        let bytes = seal(MANIFEST, &app()).unwrap();
        assert_eq!(verify(&bytes).unwrap().0, MANIFEST);
        for size in 0..bytes.len() {
            assert!(verify(&bytes[..size]).is_err());
        }
        let mut corrupt = bytes.clone();
        corrupt[9] ^= 1;
        assert_eq!(verify(&corrupt), Err("SHA-256 mismatch".into()));

        let mut forged = bytes;
        let field = 8 + MANIFEST.find("kind=XAP").unwrap();
        forged[field..field + 8].copy_from_slice(b"kind=XSV");
        let digest = forged.len() - 32;
        let hash = Sha256::new().update(&forged[..digest]).finalize();
        forged[digest..].copy_from_slice(&hash);
        assert!(verify(&forged).is_err());
        assert!(seal(&MANIFEST.replace("example.XAP", "../evil.XAP"), &app()).is_err());
    }

    #[test]
    fn installed_module_is_published_only_from_a_finished_image() {
        use littledors_storage::{FlashFault, VirtualFlash};

        let mut volume = WritableVolume::format().unwrap();
        volume.mkdir("/bin").unwrap();
        let original = volume.finish().unwrap();
        let package = seal(MANIFEST, &app()).unwrap();
        let mut work = WritableVolume::mount(&original).unwrap();
        modify(&mut work, &package, true).unwrap();
        assert!(modify(&mut work, &package, true).is_err());
        let installed = work.finish().unwrap();
        assert!(
            WritableVolume::mount(&original)
                .unwrap()
                .stat("/bin/example.xap")
                .is_err()
        );
        let mut work = WritableVolume::mount(&installed).unwrap();
        assert_eq!(work.read_file("/bin/example.xap").unwrap(), app());
        modify(&mut work, &package, false).unwrap();
        assert!(
            WritableVolume::mount(&work.finish().unwrap())
                .unwrap()
                .stat("/bin/example.xap")
                .is_err()
        );

        let mut flash = VirtualFlash::from_image(&original).unwrap();
        flash.arm(FlashFault::PowerCut);
        let mut interrupted = WritableVolume::mount_flash(flash).unwrap();
        let outcome = modify(&mut interrupted, &package, true).and_then(|()| {
            interrupted
                .finish()
                .map(|_| ())
                .map_err(|err| format!("{err:?}"))
        });
        assert!(outcome.is_err());
        assert!(
            WritableVolume::mount(&original)
                .unwrap()
                .stat("/bin/example.xap")
                .is_err()
        );
    }
    #[test]
    fn exhausted_image_cannot_install_and_interrupted_remove_keeps_source() {
        use littledors_storage::{BLOCK_SIZE, FlashFault, VirtualFlash};

        let mut volume = WritableVolume::format().unwrap();
        volume.mkdir("/bin").unwrap();
        let source = volume.finish().unwrap();
        let package = seal(MANIFEST, &app()).unwrap();

        let mut volume = WritableVolume::mount(&source).unwrap();
        modify(&mut volume, &package, true).unwrap();
        let installed = volume.finish().unwrap();
        let mut flash = VirtualFlash::from_image(&installed).unwrap();
        flash.arm(FlashFault::PowerCut);
        let mut work = WritableVolume::mount_flash(flash).unwrap();
        let result = modify(&mut work, &package, false)
            .and_then(|()| work.finish().map(|_| ()).map_err(|err| format!("{err:?}")));
        assert!(result.is_err());
        let mut retry = WritableVolume::mount(&installed).unwrap();
        assert_eq!(retry.read_file("/bin/example.xap").unwrap(), app());
        modify(&mut retry, &package, false).unwrap();
        assert!(
            WritableVolume::mount(&retry.finish().unwrap())
                .unwrap()
                .stat("/bin/example.xap")
                .is_err()
        );

        let mut volume = WritableVolume::mount(&source).unwrap();
        let available = volume.free_space().unwrap().unallocated_bytes;
        volume
            .create("/filler", &vec![0; available - 12 * BLOCK_SIZE])
            .unwrap();
        let full = loop {
            let bytes = volume.finish().unwrap();
            volume = WritableVolume::mount(&bytes).unwrap();
            let remaining = volume.free_space().unwrap().free_blocks;
            if remaining <= 1 {
                break bytes;
            }
            let path = format!("/fill-{remaining}");
            if volume.create(&path, &vec![0; BLOCK_SIZE]).is_err() {
                break bytes;
            }
        };
        let mut module = app();
        module.resize(HEADER + 7 * 1024, 0);
        for (offset, value) in [
            (24, 7 * 1024),
            (44, 7 * 1024 + 128),
            (56, module.len() as u32),
        ] {
            module[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        }
        let crc = checksum(&module);
        module[60..64].copy_from_slice(&crc.to_le_bytes());
        let mut work = WritableVolume::mount(&full).unwrap();
        let err = modify(&mut work, &seal(MANIFEST, &module).unwrap(), true).unwrap_err();
        assert!(err.ends_with("NoSpace"), "{err}");
        assert!(
            WritableVolume::mount(&full)
                .unwrap()
                .stat("/bin/example.xap")
                .is_err()
        );
    }
}
