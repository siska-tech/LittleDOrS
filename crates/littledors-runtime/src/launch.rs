//! Fixed-capacity launch stack for the application lifecycle
//! (`littledors_sdk::launch`). Pure state: the target Core wraps one in a
//! critical-section mutex and the host simulator drives the same code.
//!
//! Frames are stored in the FRAME wire layout so the FRAME call is one
//! copy. A request is only recorded here; the caller applies it after the
//! requesting app has exited and released its memory, so at most one app
//! is ever resident and recursion is bounded by [`MAX_DEPTH`].
use littledors_sdk::launch::{self as wire, FRAME_BYTES, MAX_DEPTH, PATH_BYTES};
use littledors_sdk::{BUSY, INVALID, NO_RESOURCE, UNSUPPORTED};

pub type Frame = [u8; FRAME_BYTES];

/// What the app that just ran asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Request {
    None,
    /// Run the (new) top of the stack: a pushed child, the parent after a
    /// pop, or the same app told that its push was refused.
    Exec,
    Console,
    Native,
}

pub struct LaunchStack {
    /// `HOME=` (0 length = no lifecycle).
    home: [u8; PATH_BYTES],
    home_len: u8,
    frames: [Frame; MAX_DEPTH],
    depth: usize,
    /// A pending EXEC has already written `frames[depth]` when it fits.
    request: Request,
    active: bool,
}

fn frame(depth: usize, path: &[u8], arg: &[u8]) -> Frame {
    let mut f = [0; FRAME_BYTES];
    f[wire::F_DEPTH] = depth as u8;
    f[wire::F_MAX_DEPTH] = MAX_DEPTH as u8;
    f[wire::F_PATH_LEN] = path.len() as u8;
    f[wire::F_ARG_LEN] = arg.len() as u8;
    f[wire::F_PATH..wire::F_PATH + path.len()].copy_from_slice(path);
    f[wire::F_ARG..wire::F_ARG + arg.len()].copy_from_slice(arg);
    f
}

fn report(f: &mut Frame, status: i32) {
    f[wire::F_STATUS..wire::F_STATUS + 4].copy_from_slice(&status.to_le_bytes());
    f[wire::F_RETURNED] = 1;
}

impl Default for LaunchStack {
    fn default() -> Self {
        Self::new()
    }
}

impl LaunchStack {
    pub const fn new() -> Self {
        Self {
            home: [0; PATH_BYTES],
            home_len: 0,
            frames: [[0; FRAME_BYTES]; MAX_DEPTH],
            depth: 0,
            request: Request::None,
            active: false,
        }
    }

    /// Record `HOME=`. An invalid path disables the lifecycle.
    pub fn configure(&mut self, home: Option<&[u8]>) {
        let path = home.filter(|p| wire::valid_path(p)).unwrap_or(b"");
        self.home = [0; PATH_BYTES];
        self.home[..path.len()].copy_from_slice(path);
        self.home_len = path.len() as u8;
    }

    /// Reset to the home frame, keeping the home's session state when it
    /// is re-entered. False without a valid `HOME=`.
    pub fn begin(&mut self) -> bool {
        let home = &self.home[..usize::from(self.home_len)];
        if home.is_empty() {
            return false;
        }
        let f = &self.frames[0];
        if usize::from(f[wire::F_PATH_LEN]) != home.len()
            || &f[wire::F_PATH..wire::F_PATH + home.len()] != home
        {
            self.frames[0] = frame(1, home, b"");
        }
        self.depth = 1;
        self.request = Request::None;
        true
    }

    pub fn depth(&self) -> usize {
        self.depth
    }

    /// Copy the path to run next (the top of the stack) and make [`call`]
    /// reachable for that run.
    ///
    /// [`call`]: Self::call
    pub fn top(&mut self, out: &mut [u8; PATH_BYTES]) -> Option<usize> {
        self.request = Request::None;
        self.active = self.depth > 0;
        let f = self.frames.get(self.depth.checked_sub(1)?)?;
        let len = usize::from(f[wire::F_PATH_LEN]);
        out[..len].copy_from_slice(&f[wire::F_PATH..wire::F_PATH + len]);
        Some(len)
    }

    /// The top app has exited and released its lease. A request counts
    /// only after a clean exit (status 0); a crash, cancel or recovery
    /// returns to the parent with that status. A push past [`MAX_DEPTH`]
    /// is refused with `wire::DEPTH` reported to the same app.
    pub fn exited(&mut self, status: i32) -> Request {
        self.active = false;
        let request = core::mem::replace(&mut self.request, Request::None);
        let request = if status == 0 { request } else { Request::None };
        let depth = self.depth;
        match request {
            Request::Exec if depth < MAX_DEPTH => self.depth += 1,
            Request::Exec => report(&mut self.frames[depth - 1], wire::DEPTH),
            Request::None if depth > 1 => {
                self.depth -= 1;
                report(&mut self.frames[depth - 2], status);
            }
            other => return other,
        }
        Request::Exec
    }

    /// The top frame could not start (missing, bad format, no memory). Pop
    /// it and report `status` to the parent; false when the home failed.
    pub fn start_failed(&mut self, status: i32) -> bool {
        self.active = false;
        if self.depth <= 1 {
            self.depth = 0;
            return false;
        }
        self.depth -= 1;
        report(&mut self.frames[self.depth - 1], status);
        true
    }

    /// FRAME, STATE_SAVE and REQUEST for the running app, after the caller
    /// has validated both buffers. SYSTEM is board data and stays with
    /// the caller.
    pub fn call(&mut self, operation: u32, input: &[u8], output: &mut [u8]) -> i32 {
        let depth = self.depth;
        if !self.active || depth == 0 {
            return UNSUPPORTED;
        }
        match (operation, input.len(), output.len()) {
            (wire::FRAME, 0, n) if n >= FRAME_BYTES => {
                output[..FRAME_BYTES].copy_from_slice(&self.frames[depth - 1]);
                FRAME_BYTES as i32
            }
            (wire::FRAME, 0, _) => NO_RESOURCE,
            (wire::STATE_SAVE, n, 0) if n <= wire::STATE_BYTES => {
                let top = &mut self.frames[depth - 1];
                top[wire::F_STATE..wire::F_STATE + n].copy_from_slice(input);
                top[wire::F_STATE_LEN] = n as u8;
                0
            }
            (wire::REQUEST, _, 0) if self.request != Request::None => BUSY,
            (wire::REQUEST, _, 0) => {
                self.request = match wire::parse(input) {
                    Some((wire::EXEC, path, arg)) => {
                        if depth < MAX_DEPTH {
                            self.frames[depth] = frame(depth + 1, path, arg);
                        }
                        Request::Exec
                    }
                    Some((wire::CONSOLE, ..)) => Request::Console,
                    Some(_) => Request::Native,
                    None => return INVALID,
                };
                0
            }
            _ => INVALID,
        }
    }
}
