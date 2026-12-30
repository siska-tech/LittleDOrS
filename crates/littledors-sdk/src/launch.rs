//! Application lifecycle protocol 1.0 (additive; ABI 1.0 is unchanged).
//!
//! Available only to the foreground app started by the home lifecycle
//! (`HOME=` in CONFIG.SYS) on a Core built with it; other Cores return
//! `UNSUPPORTED` for the whole family, which apps must treat as "no
//! lifecycle": run standalone and skip launching.
//!
//! The Core keeps a fixed launch stack of [`MAX_DEPTH`] frames. Each frame
//! holds the app path, its argument and one session-state blob. A launch is
//! a structured [`REQUEST`] recorded by the running app, carried out by the
//! Core only after that app has exited and its Arena lease is released. No
//! shell text is interpreted for home-lifecycle apps.
pub const DISPATCH: u32 = 0x0016_0000;
/// Out: this app's whole frame, [FRAME_BYTES] in the layout below (one
/// copy): argument, saved session state, and the status of the child that
/// last returned to it.
pub const FRAME: u32 = DISPATCH;
/// In: at most [STATE_BYTES]. Kept in Core RAM until the frame is popped,
/// so it survives child launches on read-only media (never persisted).
pub const STATE_SAVE: u32 = DISPATCH + 1;
/// In: [request] bytes. Executed after the app exits cleanly; one per run.
pub const REQUEST: u32 = DISPATCH + 2;
/// Out: `[abi major, abi minor, lifecycle major, minor, board, 0, 0, 0]`
/// followed by the OS name and version (the Shell's VERSION_INFO text).
pub const SYSTEM: u32 = DISPATCH + 3;

/// FRAME layout.
pub const F_STATUS: usize = 0; // i32 LE
pub const F_RETURNED: usize = 4; // 1 = a child this app launched has exited
pub const F_DEPTH: usize = 5; // 1 = home
pub const F_PATH_LEN: usize = 6;
pub const F_ARG_LEN: usize = 7;
pub const F_STATE_LEN: usize = 8;
pub const F_MAX_DEPTH: usize = 9;
pub const F_PATH: usize = 12;
pub const F_ARG: usize = F_PATH + PATH_BYTES;
pub const F_STATE: usize = F_ARG + ARG_BYTES;
pub const FRAME_BYTES: usize = F_STATE + STATE_BYTES;

/// Typed view of a FRAME reply.
#[derive(Clone, Copy)]
pub struct Frame<'a>(pub &'a [u8; FRAME_BYTES]);

impl<'a> Frame<'a> {
    pub fn status(self) -> i32 {
        let b = &self.0[F_STATUS..F_STATUS + 4];
        i32::from_le_bytes([b[0], b[1], b[2], b[3]])
    }
    pub fn returned(self) -> bool {
        self.0[F_RETURNED] != 0
    }
    pub fn depth(self) -> u8 {
        self.0[F_DEPTH]
    }
    pub fn max_depth(self) -> u8 {
        self.0[F_MAX_DEPTH]
    }
    fn field(self, at: usize, len: usize, cap: usize) -> &'a [u8] {
        &self.0[at..at + usize::from(self.0[len]).min(cap)]
    }
    pub fn path(self) -> &'a [u8] {
        self.field(F_PATH, F_PATH_LEN, PATH_BYTES)
    }
    pub fn argument(self) -> &'a [u8] {
        self.field(F_ARG, F_ARG_LEN, ARG_BYTES)
    }
    pub fn state(self) -> &'a [u8] {
        self.field(F_STATE, F_STATE_LEN, STATE_BYTES)
    }
}

pub const VERSION: [u8; 2] = [1, 0];
pub const MAX_DEPTH: usize = 4;
pub const PATH_BYTES: usize = 48;
pub const ARG_BYTES: usize = 128;
pub const STATE_BYTES: usize = 192;
pub const REQUEST_HEADER: usize = 4;

/// Request kinds.
pub const EXEC: u8 = 1;
/// Leave the home lifecycle for the command line on the terminal.
pub const CONSOLE: u8 = 2;
/// Leave for the Native Shell on the local console.
pub const NATIVE: u8 = 3;

/// FRAME statuses for a child that never ran.
pub const NOT_FOUND: i32 = -0x200;
pub const START_FAILED: i32 = -0x201;
pub const DEPTH: i32 = -0x202;
pub const BAD_REQUEST: i32 = -0x203;

/// Board identifiers in [`SYSTEM`].
pub const BOARD_UNKNOWN: u8 = 0;
pub const BOARD_PICOCALC_RP2040: u8 = 1;
pub const BOARD_PICOCALC_RP2350: u8 = 2;

/// A launchable path: absolute, `.xap`, no `..` or empty segment, no
/// control bytes, at most [`PATH_BYTES`].
pub fn valid_path(path: &[u8]) -> bool {
    path.len() <= PATH_BYTES
        && path.len() > 5
        && path[0] == b'/'
        && path.ends_with(b".xap")
        && path.iter().all(|&b| b > b' ' && b != 0x7f && b != b'\\')
        && !path.windows(2).any(|w| w == b"//")
        && !path.split(|&b| b == b'/').any(|s| s == b"..")
}

/// Encode a request into `out`; returns its length.
pub fn request(kind: u8, path: &[u8], argument: &[u8], out: &mut [u8]) -> Option<usize> {
    let len = REQUEST_HEADER + path.len() + argument.len();
    if path.len() > PATH_BYTES || argument.len() > ARG_BYTES || out.len() < len {
        return None;
    }
    out[..REQUEST_HEADER].copy_from_slice(&[kind, path.len() as u8, argument.len() as u8, 0]);
    out[REQUEST_HEADER..REQUEST_HEADER + path.len()].copy_from_slice(path);
    out[REQUEST_HEADER + path.len()..len].copy_from_slice(argument);
    Some(len)
}

/// Decode and validate a request: `(kind, path, argument)`.
pub fn parse(input: &[u8]) -> Option<(u8, &[u8], &[u8])> {
    let [kind, path_len, arg_len, 0, rest @ ..] = input else {
        return None;
    };
    let (path_len, arg_len) = (usize::from(*path_len), usize::from(*arg_len));
    if rest.len() != path_len + arg_len || arg_len > ARG_BYTES {
        return None;
    }
    let (path, argument) = rest.split_at(path_len);
    match *kind {
        EXEC if valid_path(path) => Some((EXEC, path, argument)),
        CONSOLE | NATIVE if path.is_empty() && argument.is_empty() => Some((*kind, path, argument)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths() {
        assert!(valid_path(b"/bin/calc.xap"));
        assert!(valid_path(b"/sd/apps/x.xap"));
        for bad in [&b"bin/calc.xap"[..], b"/bin/../x.xap", b"/bin//x.xap", b"/bin/x.xsv", b"/bin/a b.xap", b"/.xap", b"/bin/x\\y.xap"] {
            assert!(!valid_path(bad), "{bad:?}");
        }
        assert!(!valid_path(&[b'/'; 49]));
    }

    #[test]
    fn round_trip() {
        let mut out = [0; 200];
        let n = request(EXEC, b"/bin/edit.xap", b"/notes/a.txt", &mut out).unwrap();
        assert_eq!(parse(&out[..n]), Some((EXEC, &b"/bin/edit.xap"[..], &b"/notes/a.txt"[..])));
        let n = request(CONSOLE, b"", b"", &mut out).unwrap();
        assert_eq!(parse(&out[..n]), Some((CONSOLE, &b""[..], &b""[..])));
        assert_eq!(parse(&out[..n - 1]), None);
        let n = request(EXEC, b"/bin/../x.xap", b"", &mut out).unwrap();
        assert_eq!(parse(&out[..n]), None);
        let n = request(CONSOLE, b"/bin/x.xap", b"", &mut out).unwrap();
        assert_eq!(parse(&out[..n]), None);
        assert_eq!(parse(&[9, 0, 0, 0]), None);
        assert!(request(EXEC, b"/bin/x.xap", &[0; 129], &mut out).is_none());
    }
}
