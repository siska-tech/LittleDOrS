//! Shared bounded CONFIG.SYS parser for target and simulator.

use crate::{FIXED_SERVICE_SLOTS, SERVICE_SLOTS};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigError {
    Encoding,
    Syntax,
    Path,
    DuplicateShell,
    DuplicateService,
    TooManyServices,
    UnknownDirective,
    MissingShell,
    #[cfg(feature = "app-lifecycle")]
    DuplicateHome,
}

pub struct BootConfig<'a> {
    pub shell: &'a str,
    pub services: [Option<&'a str>; SERVICE_SLOTS],
    pub realtime: Option<&'a str>,
    pub sd_msc: bool,
    pub memory_profile: MemoryProfile,
    /// `HOME=`: the foreground home app (application lifecycle).
    #[cfg(feature = "app-lifecycle")]
    pub home: Option<&'a str>,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum MemoryProfile {
    #[default]
    Standard,
    Minimal,
    General,
    LargeApp,
}

impl MemoryProfile {
    pub fn expanded(self) -> bool {
        matches!(self, Self::General | Self::LargeApp)
    }
}

impl<'a> BootConfig<'a> {
    pub fn parse(bytes: &'a [u8]) -> Result<Self, ConfigError> {
        let mut shell = None;
        let mut services = [None; SERVICE_SLOTS];
        let mut count = 0;
        let mut realtime = None;
        let mut sd_msc = false;
        let mut memory_profile = None;
        #[cfg(feature = "app-lifecycle")]
        let mut home = None;
        for line in core::str::from_utf8(bytes)
            .map_err(|_| ConfigError::Encoding)?
            .lines()
            .map(str::trim)
        {
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let (key, path) = line.split_once('=').ok_or(ConfigError::Syntax)?;
            let path = path.trim();
            if key.trim() == "MEMORY" {
                memory_profile = Some(match (memory_profile, path) {
                    (None, "STANDARD" | "LEGACY") => MemoryProfile::Standard,
                    (None, "MINIMAL") => MemoryProfile::Minimal,
                    (None, "GENERAL") => MemoryProfile::General,
                    (None, "LARGE APP") => MemoryProfile::LargeApp,
                    _ => return Err(ConfigError::Syntax),
                });
                continue;
            }
            if key.trim() == "MSC" {
                if sd_msc || path != "SD" {
                    return Err(ConfigError::Syntax);
                }
                sd_msc = true;
                continue;
            }
            if !path.starts_with('/') || path.len() > 512 || path.bytes().any(|byte| byte == 0) {
                return Err(ConfigError::Path);
            }
            match key.trim() {
                "SERVICE" => {
                    if services[..count].contains(&Some(path)) {
                        return Err(ConfigError::DuplicateService);
                    }
                    *services
                        .get_mut(count)
                        .ok_or(ConfigError::TooManyServices)? = Some(path);
                    count += 1;
                }
                "SHELL" if shell.is_none() => shell = Some(path),
                "SHELL" => return Err(ConfigError::DuplicateShell),
                "REALTIME" if realtime.is_none() => realtime = Some(path),
                "REALTIME" => return Err(ConfigError::DuplicateService),
                #[cfg(feature = "app-lifecycle")]
                "HOME" if home.is_none() => home = Some(path),
                #[cfg(feature = "app-lifecycle")]
                "HOME" => return Err(ConfigError::DuplicateHome),
                _ => return Err(ConfigError::UnknownDirective),
            }
        }
        if realtime.is_some_and(|path| services.contains(&Some(path))) {
            return Err(ConfigError::DuplicateService);
        }
        if count > FIXED_SERVICE_SLOTS && memory_profile != Some(MemoryProfile::General) {
            return Err(ConfigError::TooManyServices);
        }
        Ok(Self {
            shell: shell.ok_or(ConfigError::MissingShell)?,
            services,
            realtime,
            sd_msc,
            memory_profile: memory_profile.unwrap_or_default(),
            #[cfg(feature = "app-lifecycle")]
            home,
        })
    }
}

pub const fn service_id(basename: &str) -> u32 {
    let mut bytes = basename.as_bytes();
    let mut hash = 0x811c_9dc5u32;
    while let [byte, rest @ ..] = bytes {
        hash = (hash ^ *byte as u32).wrapping_mul(0x0100_0193);
        bytes = rest;
    }
    hash
}

/// The CALL ABI names a service by an ASCII stem, with an optional .xsv suffix.
#[derive(Clone, Copy)]
pub struct CallName {
    bytes: [u8; 64],
    len: usize,
}

impl CallName {
    pub fn parse(input: &[u8]) -> Option<Self> {
        let input = if let Some((stem, extension)) =
            input.split_at_checked(input.len().saturating_sub(4))
            && extension.eq_ignore_ascii_case(b".xsv")
        {
            stem
        } else {
            input
        };
        if input.is_empty()
            || input.len() > 60
            || !input
                .iter()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        {
            return None;
        }
        let mut bytes = [0; 64];
        let len = input.len();
        bytes[..len].copy_from_slice(input);
        bytes[..len].make_ascii_lowercase();
        bytes[len..len + 4].copy_from_slice(b".xsv");
        Some(Self {
            bytes,
            len: len + 4,
        })
    }

    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.bytes[..self.len]).expect("ASCII CALL name")
    }
}

pub fn service_description(path: &str) -> crate::services::Service {
    let basename = path.rsplit('/').next().unwrap_or(path);
    crate::services::Service {
        id: service_id(basename),
        version: 1,
        resources: 0,
        dependency: None,
        timer_period: match basename {
            "timer.xsv" => 1,
            "counter.xsv" => 2,
            _ => 0,
        },
    }
}
