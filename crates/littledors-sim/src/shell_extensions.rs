use crate::{Result, debug};
use littledors_storage::{
    BlockDevice, Config, Error as DiskError, FileType, MAX_PATH_BYTES, Vfs, VirtualFlash,
    WritableVolume,
};
use std::{cell::RefCell, collections::BTreeMap};

pub struct Environment {
    variables: BTreeMap<String, String>,
    pub search_path: String,
}

impl Default for Environment {
    fn default() -> Self {
        Self {
            variables: BTreeMap::new(),
            search_path: "/bin".into(),
        }
    }
}

impl Environment {
    pub fn command(&mut self, verb: &str, rest: &str) -> Result<()> {
        match verb {
            "ECHO" => println!("{rest}"),
            "CLS" => print!("\x1b[2J\x1b[H"),
            "SET" if rest.is_empty() => {
                for (key, value) in &self.variables {
                    println!("{key}={value}");
                }
            }
            "SET" => {
                let (key, value) = rest.split_once('=').ok_or("usage: SET NAME=VALUE")?;
                let key = key.trim();
                if key.is_empty()
                    || !key
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
                {
                    return Err("invalid variable name".into());
                }
                let key = key.to_ascii_uppercase();
                if value.is_empty() {
                    self.variables.remove(&key);
                } else {
                    self.variables.insert(key, value.into());
                }
            }
            "PATH" if rest.is_empty() => println!("{}", self.search_path),
            "PATH" => {
                if rest.split(';').any(|part| !part.starts_with('/')) {
                    return Err("PATH expects semicolon-separated absolute directories".into());
                }
                self.search_path = rest.into();
            }
            _ => unreachable!(),
        }
        Ok(())
    }
}

pub struct SimDisk(pub RefCell<VirtualFlash>);

impl BlockDevice for SimDisk {
    fn config(&self) -> Config {
        self.0.borrow().config()
    }
    fn read(
        &self,
        block: u32,
        offset: usize,
        out: &mut [u8],
    ) -> std::result::Result<(), DiskError> {
        self.0.borrow().read(block, offset, out)
    }
    fn prog(&mut self, _: u32, _: usize, _: &[u8]) -> std::result::Result<(), DiskError> {
        Err(DiskError::Unsupported)
    }
    fn erase(&mut self, _: u32) -> std::result::Result<(), DiskError> {
        Err(DiskError::Unsupported)
    }
}

impl SimDisk {
    pub fn edit<'a>(&'a self, vfs: &mut Vfs<'a>, command: &str, arguments: &str) -> Result<()> {
        let mut paths = arguments.split_ascii_whitespace();
        let mut first = [0; MAX_PATH_BYTES];
        let mut second = [0; MAX_PATH_BYTES];
        let source = vfs
            .resolve_path(paths.next().ok_or("missing path")?, &mut first)
            .map_err(debug)?;
        let target = if matches!(command, "COPY" | "REN") {
            Some(
                vfs.resolve_path(paths.next().ok_or("missing destination")?, &mut second)
                    .map_err(debug)?,
            )
        } else {
            None
        };
        if paths.next().is_some() {
            return Err("too many path arguments".into());
        }
        if vfs.is_auxiliary_path(source) || target.is_some_and(|path| vfs.is_auxiliary_path(path)) {
            return Err("auxiliary mounts are read-only".into());
        }
        let mut volume = WritableVolume::mount(self.0.borrow().bytes()).map_err(debug)?;
        match command {
            "COPY" => {
                let data = volume.read_file(source).map_err(debug)?;
                volume.write(target.unwrap(), &data)
            }
            "DEL" | "RD" => {
                let expected = if command == "RD" {
                    FileType::Dir
                } else {
                    FileType::File
                };
                if volume.stat(source).map_err(debug)?.ty != expected {
                    return Err("path has the wrong type".into());
                }
                volume.remove(source)
            }
            "REN" => volume.rename(source, target.unwrap()),
            "MD" => volume.mkdir(source),
            _ => unreachable!(),
        }
        .map_err(debug)?;
        let next = VirtualFlash::from_image(&volume.finish().map_err(debug)?).map_err(debug)?;
        let previous = self.0.replace(next);
        if let Err(error) = vfs.remount_device(self) {
            self.0.replace(previous);
            return Err(debug(error));
        }
        Ok(())
    }
}
