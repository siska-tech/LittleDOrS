//! Host-only, read-only LittleFS image inspection.

#![forbid(unsafe_code)]

use std::env;
use std::fs;
use std::io::{self, Write};
use std::process::ExitCode;

use littledors_storage::{FileType, IMAGE_SIZE, backup_payload, mount_legacy_image};

fn run() -> Result<(), String> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    let [image_path, operation, path] = args.as_slice() else {
        return Err("usage: littledors-image <image> <dir|type> <absolute-path>".into());
    };

    let path = path
        .to_str()
        .filter(|path| path.starts_with('/'))
        .ok_or("path must be absolute UTF-8")?;
    let image = fs::read(image_path).map_err(|err| format!("read image: {err}"))?;
    let partition = if image.len() == IMAGE_SIZE {
        &image
    } else {
        backup_payload(&image).map_err(|err| format!("validate backup: {err:?}"))?
    };
    let filesystem =
        mount_legacy_image(partition).map_err(|err| format!("mount image: {err:?}"))?;
    let mut stdout = io::stdout().lock();

    match operation.to_str() {
        Some("dir") => {
            let entries = filesystem
                .read_dir(path)
                .map_err(|err| format!("list {path}: {err:?}"))?;
            for entry in entries {
                let kind = match entry.ty {
                    FileType::Dir => "dir",
                    FileType::File => "file",
                };
                writeln!(stdout, "{kind}\t{}\t{:?}", entry.size, entry.name)
                    .map_err(|err| format!("write listing: {err}"))?;
            }
        }
        Some("type") => {
            let mut offset = 0;
            let mut buffer = [0; 4096];
            loop {
                let read = filesystem
                    .read_file_at(path, offset, &mut buffer)
                    .map_err(|err| format!("read {path}: {err:?}"))?;
                if read == 0 {
                    break;
                }
                stdout
                    .write_all(&buffer[..read])
                    .map_err(|err| format!("write contents: {err}"))?;
                offset += read;
            }
        }
        _ => return Err("operation must be dir or type".into()),
    }

    stdout.flush().map_err(|err| format!("flush output: {err}"))
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("{err}");
            ExitCode::FAILURE
        }
    }
}
