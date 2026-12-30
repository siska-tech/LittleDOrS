use core::str;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ManifestError {
    Format,
    Name,
    Version,
    Target,
    Abi,
    Dependencies,
    Path,
}

pub fn validate(bytes: &[u8], module_kind: u8, minor: u8) -> Result<(), ManifestError> {
    use ManifestError::*;
    let text = str::from_utf8(bytes).map_err(|_| Format)?;
    let mut lines = text.split('\n');
    let name = lines
        .next()
        .and_then(|line| line.strip_prefix("name="))
        .ok_or(Name)?;
    if !name.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
        || name.len() > 32
        || !name
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
    {
        return Err(Name);
    }
    let version = lines
        .next()
        .and_then(|line| line.strip_prefix("version="))
        .ok_or(Version)?;
    let mut parts = version.split('.');
    for _ in 0..3 {
        let part = parts.next().ok_or(Version)?;
        if part.is_empty()
            || (part.len() > 1 && part.starts_with('0'))
            || !part.bytes().all(|digit| digit.is_ascii_digit())
            || part.parse::<u32>().is_err()
        {
            return Err(Version);
        }
    }
    if parts.next().is_some() {
        return Err(Version);
    }
    let (kind, extension) = match module_kind {
        1 => ("kind=XAP", ".XAP"),
        2 => ("kind=XSV", ".XSV"),
        _ => return Err(Target),
    };
    if lines.next() != Some(kind) || lines.next() != Some("architecture=armv6-m") {
        return Err(Target);
    }
    if lines.next() != Some("abi=1.0") || minor != 0 {
        return Err(Abi);
    }
    if lines.next() != Some("dependencies=") || lines.next() != Some("resources=") {
        return Err(Dependencies);
    }
    let file = lines
        .next()
        .and_then(|line| line.strip_prefix("file="))
        .ok_or(Path)?;
    if file.strip_suffix(extension) != Some(name) {
        return Err(Path);
    }
    if lines.next() != Some("license=NOASSERTION") || lines.next().is_some() {
        return Err(Format);
    }
    Ok(())
}
