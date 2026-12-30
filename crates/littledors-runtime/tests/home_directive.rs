#![cfg(feature = "app-lifecycle")]
use littledors_runtime::boot::{BootConfig, ConfigError};

#[test]
fn home_is_optional_and_single() {
    let c = BootConfig::parse(b"SHELL=/sys/shell.xap\nMEMORY=GENERAL\n").ok().unwrap();
    assert_eq!(c.home, None);
    let c = BootConfig::parse(b"SHELL=/sys/shell.xap\nHOME=/bin/launcher.xap\n").ok().unwrap();
    assert_eq!(c.home, Some("/bin/launcher.xap"));
    assert_eq!(c.shell, "/sys/shell.xap");
    assert!(matches!(
        BootConfig::parse(b"SHELL=/s.xap\nHOME=/a.xap\nHOME=/b.xap\n"),
        Err(ConfigError::DuplicateHome)
    ));
    assert!(matches!(BootConfig::parse(b"SHELL=/s.xap\nHOME=bin/a.xap\n"), Err(ConfigError::Path)));
}
