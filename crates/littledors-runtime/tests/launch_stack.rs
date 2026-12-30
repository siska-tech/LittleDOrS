#![cfg(feature = "app-lifecycle")]
//! Host qualification of the application lifecycle launch stack.
use littledors_runtime::launch::{LaunchStack, Request};
use littledors_sdk::launch::{self as wire, FRAME_BYTES, Frame, MAX_DEPTH};
use littledors_sdk::{BUSY, INVALID, NO_RESOURCE, UNSUPPORTED};

fn top(s: &mut LaunchStack) -> String {
    let mut p = [0; wire::PATH_BYTES];
    let n = s.top(&mut p).unwrap();
    String::from_utf8(p[..n].to_vec()).unwrap()
}

fn frame(s: &mut LaunchStack) -> [u8; FRAME_BYTES] {
    let mut f = [0; FRAME_BYTES];
    assert_eq!(s.call(wire::FRAME, &[], &mut f), FRAME_BYTES as i32);
    f
}

fn exec(s: &mut LaunchStack, path: &[u8], arg: &[u8]) -> i32 {
    let mut r = [0; 200];
    let n = wire::request(wire::EXEC, path, arg, &mut r).unwrap();
    s.call(wire::REQUEST, &r[..n], &mut [])
}

fn home() -> LaunchStack {
    let mut s = LaunchStack::new();
    s.configure(Some(b"/bin/launcher.xap"));
    assert!(s.begin());
    s
}

#[test]
fn launch_and_return_with_state_on_read_only_media() {
    let mut s = home();
    assert_eq!(top(&mut s), "/bin/launcher.xap");
    let f = frame(&mut s);
    assert!(!Frame(&f).returned());
    assert_eq!(Frame(&f).depth(), 1);
    assert_eq!(s.call(wire::STATE_SAVE, b"view=apps sel=calc.xap", &mut []), 0);
    assert_eq!(exec(&mut s, b"/bin/files.xap", b"/docs"), 0);
    assert_eq!(s.exited(0), Request::Exec);
    // File Manager -> Editor with a file argument.
    assert_eq!(top(&mut s), "/bin/files.xap");
    let f = frame(&mut s);
    assert_eq!(Frame(&f).argument(), b"/docs");
    assert_eq!(Frame(&f).depth(), 2);
    assert_eq!(s.call(wire::STATE_SAVE, b"cwd=/docs top=3", &mut []), 0);
    assert_eq!(exec(&mut s, b"/bin/edit.xap", b"/docs/a.txt"), 0);
    assert_eq!(s.exited(0), Request::Exec);
    assert_eq!(top(&mut s), "/bin/edit.xap");
    assert_eq!(Frame(&frame(&mut s)).argument(), b"/docs/a.txt");
    assert_eq!(s.exited(7), Request::Exec);
    // Back in File Manager: its state and the editor's exit code.
    assert_eq!(top(&mut s), "/bin/files.xap");
    let f = frame(&mut s);
    assert!(Frame(&f).returned());
    assert_eq!(Frame(&f).status(), 7);
    assert_eq!(Frame(&f).state(), b"cwd=/docs top=3");
    assert_eq!(s.exited(0), Request::Exec);
    assert_eq!(top(&mut s), "/bin/launcher.xap");
    let f = frame(&mut s);
    assert_eq!(Frame(&f).state(), b"view=apps sel=calc.xap");
    assert_eq!(Frame(&f).status(), 0);
    // Home exits without a request: leave for the IME editor.
    assert_eq!(s.exited(0), Request::None);
    // Re-entering home (HOME typed in the editor) keeps its state.
    assert!(s.begin());
    assert_eq!(top(&mut s), "/bin/launcher.xap");
    assert_eq!(Frame(&frame(&mut s)).state(), b"view=apps sel=calc.xap");
}

#[test]
fn depth_limit_is_reported_not_exceeded() {
    let mut s = home();
    for i in 1..MAX_DEPTH {
        top(&mut s);
        assert_eq!(exec(&mut s, format!("/bin/a{i}.xap").as_bytes(), b""), 0);
        assert_eq!(s.exited(0), Request::Exec);
        assert_eq!(s.depth(), i + 1);
    }
    let path = top(&mut s);
    assert_eq!(exec(&mut s, b"/bin/deeper.xap", b""), 0);
    assert_eq!(s.exited(0), Request::Exec);
    assert_eq!(s.depth(), MAX_DEPTH);
    assert_eq!(top(&mut s), path, "the same app runs again");
    let f = frame(&mut s);
    assert_eq!(Frame(&f).status(), wire::DEPTH);
}

#[test]
fn failures_return_to_the_caller() {
    let mut s = home();
    top(&mut s);
    assert_eq!(exec(&mut s, b"/sd/gone.xap", b""), 0);
    assert_eq!(s.exited(0), Request::Exec);
    top(&mut s);
    // Missing file / SD removed: start fails, the parent hears NOT_FOUND.
    assert!(s.start_failed(wire::NOT_FOUND));
    assert_eq!(top(&mut s), "/bin/launcher.xap");
    assert_eq!(Frame(&frame(&mut s)).status(), wire::NOT_FOUND);
    // A child that crashes (non-zero) after requesting a launch: request dropped.
    assert_eq!(exec(&mut s, b"/bin/calc.xap", b""), 0);
    assert_eq!(s.exited(0), Request::Exec);
    top(&mut s);
    assert_eq!(exec(&mut s, b"/bin/files.xap", b""), 0);
    assert_eq!(s.exited(0x103), Request::Exec);
    assert_eq!(top(&mut s), "/bin/launcher.xap");
    assert_eq!(Frame(&frame(&mut s)).status(), 0x103);
    // Home itself cannot start: the lifecycle ends (IME editor fallback).
    assert!(!s.start_failed(wire::START_FAILED));
    assert_eq!(s.depth(), 0);
}

#[test]
fn requests_are_validated_and_single() {
    let mut s = home();
    // Not reachable outside a run.
    assert_eq!(s.call(wire::FRAME, &[], &mut [0; FRAME_BYTES]), UNSUPPORTED);
    top(&mut s);
    assert_eq!(s.call(wire::FRAME, &[], &mut [0; 16]), NO_RESOURCE);
    for bad in [&b"/bin/../etc/x.xap"[..], b"bin/x.xap", b"/bin/x.sys", b"/bin/a b.xap"] {
        assert_eq!(exec(&mut s, bad, b""), INVALID, "{bad:?}");
    }
    assert_eq!(s.call(wire::REQUEST, b"DEL /CONFIG.SYS", &mut []), INVALID);
    assert_eq!(s.call(wire::STATE_SAVE, &[0; wire::STATE_BYTES + 1], &mut []), INVALID);
    assert_eq!(s.call(0x0016_0009, &[], &mut []), INVALID);
    assert_eq!(exec(&mut s, b"/bin/calc.xap", b""), 0);
    assert_eq!(exec(&mut s, b"/bin/files.xap", b""), BUSY);
    let mut r = [0; 8];
    let n = wire::request(wire::NATIVE, b"", b"", &mut r).unwrap();
    assert_eq!(s.call(wire::REQUEST, &r[..n], &mut []), BUSY);
    assert_eq!(s.exited(0), Request::Exec);
    assert_eq!(top(&mut s), "/bin/calc.xap");
    assert_eq!(s.call(wire::REQUEST, &r[..n], &mut []), 0);
    assert_eq!(s.exited(0), Request::Native);
}

#[test]
fn no_home_means_no_lifecycle() {
    let mut s = LaunchStack::new();
    assert!(!s.begin());
    s.configure(Some(b"launcher.xap"));
    assert!(!s.begin());
    s.configure(None);
    assert!(!s.begin());
}
