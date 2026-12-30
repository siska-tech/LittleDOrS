//! LFS-6 shell commands for the LITTLEFS.XSV root (ADR 0009).
//!
//! `LFS [STATUS]` prints the service state. `LFS GRANT` and `LFS REVOKE`
//! switch the Core write policy; they are interactive only, so a script
//! (AUTOEXEC.BAT) never enables writes. `MD`, `DEL` and `REN` submit one
//! VFS 1.1 mutation as the Core and poll it a bounded number of times. A
//! mutation that is still running (an erase window) is left to the service
//! task; `LFS POLL` collects its result later. The shell never blocks.

use core::cell::Cell;
use core::fmt::Write;
use embassy_sync::blocking_mutex::ThreadModeMutex;
use littledors_storage::{Mutation, VfsError, littlefs::CORE};

use crate::littlefs_service;
use crate::storage;
use crate::target_shell::Output;

/// Polls per command: each one drives the service once, inline.
const POLLS: usize = 64;

static PENDING: ThreadModeMutex<Cell<Option<u32>>> = ThreadModeMutex::new(Cell::new(None));

type CommandResult = Result<(), &'static str>;

fn output(result: core::fmt::Result) -> CommandResult {
    result.map_err(|_| "output limit")
}

fn describe(error: VfsError) -> &'static str {
    match error {
        VfsError::ReadOnly => "read-only (LFS GRANT)",
        VfsError::RecoveryPending => "recovery pending (LFS GRANT)",
        VfsError::Busy => "busy",
        VfsError::Stale => "stale",
        VfsError::Filesystem(littledors_storage::Error::AlreadyExists) => "exists",
        VfsError::Filesystem(littledors_storage::Error::NotEmpty) => "not empty",
        VfsError::Filesystem(littledors_storage::Error::NoSpace) => "no space",
        VfsError::Filesystem(littledors_storage::Error::NotFound) => "not found",
        _ => "failed",
    }
}

/// Polls the Core's outstanding mutation up to [`POLLS`] times.
fn collect(out: &mut Output<'_>) -> CommandResult {
    let Some(completion) = PENDING.borrow().get() else {
        return output(writeln!(out, "LFS no pending request\r"));
    };
    for _ in 0..POLLS {
        match storage::with(|vfs| vfs.poll(CORE, completion, &mut [])) {
            Ok(None) => continue,
            Ok(Some(_)) => {
                PENDING.borrow().set(None);
                return output(writeln!(out, "OK\r"));
            }
            Err(error) => {
                PENDING.borrow().set(None);
                return Err(describe(error));
            }
        }
    }
    output(writeln!(out, "pending: LFS POLL\r"))
}

fn submit(mutation: Mutation<'_>, out: &mut Output<'_>) -> CommandResult {
    if PENDING.borrow().get().is_some() {
        return Err("pending request: LFS POLL");
    }
    // `submit` resolves paths against the shell's CWD.
    let completion = storage::with(|vfs| vfs.submit(CORE, mutation)).map_err(describe)?;
    PENDING.borrow().set(Some(completion));
    collect(out)
}

pub fn run(op: u8, args: &str, out: &mut Output<'_>, scripted: bool) -> CommandResult {
    match op {
        12 => {
            if args.is_empty() || args.eq_ignore_ascii_case("STATUS") {
                return output(littlefs_service::report(out));
            }
            if args.eq_ignore_ascii_case("POLL") {
                return collect(out);
            }
            let enable = if args.eq_ignore_ascii_case("GRANT") {
                true
            } else if args.eq_ignore_ascii_case("REVOKE") {
                false
            } else {
                return Err("usage: LFS [STATUS|GRANT|REVOKE|POLL]");
            };
            if scripted && enable {
                return Err("LFS GRANT is interactive");
            }
            littlefs_service::request_write(enable)?;
            output(writeln!(out, "requested; see LFS STATUS\r"))
        }
        13 if !args.is_empty() => submit(Mutation::Mkdir { path: args }, out),
        14 if !args.is_empty() => submit(Mutation::Remove { path: args }, out),
        15 => {
            let (old, new) = args
                .split_once(char::is_whitespace)
                .ok_or("usage: REN OLD NEW")?;
            submit(
                Mutation::Rename {
                    old: old.trim(),
                    new: new.trim(),
                },
                out,
            )
        }
        _ => Err("usage: MD|DEL PATH"),
    }
}
