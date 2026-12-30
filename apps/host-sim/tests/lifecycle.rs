//! APP-5 application lifecycle, driven exactly as the Core's loop does:
//! `next_app` (top of the launch stack) -> run -> `exit_app(status)`, with
//! the Core's own `LaunchStack` (littledors-runtime, feature app-lifecycle).
//! The read-only root proves that session state lives in the launch stack,
//! not in files.
use host_sim::*;
use littledors_runtime::launch::Request;
use littledors_sdk::launch as wire;
use stdapps::files::Files;
use stdapps::launcher::{Launcher, STATE_PATH, View};
use stdapps::ui::{Key, Lang, Theme};

fn ro_media() -> MemFs {
    let mut fs = MemFs::sample(false);
    fs.file("/bin/edit.xap", &[0; 4096]);
    fs.with_home("/bin/launcher.xap")
}

fn launcher(fs: MemFs, face: &[u8]) -> Session<'_, Launcher> {
    Session::new(Launcher::new(), fs, face, Lang::Ja, Theme::LIGHT)
}

fn files(fs: MemFs, face: &[u8]) -> Session<'_, Files> {
    Session::new(Files::new("/"), fs, face, Lang::Ja, Theme::LIGHT)
}

fn select_files(s: &mut Session<'_, Launcher>) {
    s.key(Key::F(2));
    for _ in 0..40 {
        if s.app.selected_key().as_str() == "files.xap" {
            return;
        }
        s.key(Key::Right);
    }
    panic!("files.xap not in the Apps view");
}

#[test]
fn manager_files_editor_files_manager_on_read_only_media() {
    let face = face(false);
    let mut fs = ro_media();
    assert_eq!(fs.next_app().as_deref(), Some("/bin/launcher.xap"));
    let mut s = launcher(fs, &face);
    select_files(&mut s);
    s.key(Key::Enter);
    assert!(s.exited);
    assert!(s.fs.emitted.is_empty(), "no Shell text under the lifecycle");
    let mut fs = s.into_fs();
    assert_eq!(fs.exit_app(0), Request::Exec);
    assert!(!fs.exists(STATE_PATH), "read-only root: nothing written");

    // File Manager: into /docs, open readme.txt with the editor.
    assert_eq!(fs.next_app().as_deref(), Some("/bin/files.xap"));
    let mut f = files(fs, &face);
    f.type_str("docs");
    f.key(Key::Enter);
    assert_eq!(f.app.cwd(), "/docs");
    f.type_str("readme");
    f.key(Key::Enter);
    assert!(f.exited, "launch requested");
    let mut fs = f.into_fs();
    assert_eq!(fs.exit_app(0), Request::Exec);

    // The Core now runs the associated editor with the file as argument.
    assert_eq!(fs.next_app().as_deref(), Some("/bin/edit.xap"));
    let mut frame = [0u8; wire::FRAME_BYTES];
    let stack = fs.lifecycle.as_mut().unwrap();
    assert_eq!(stack.call(wire::FRAME, &[], &mut frame), wire::FRAME_BYTES as i32);
    assert_eq!(wire::Frame(&frame).argument(), b"/docs/readme.txt");
    assert_eq!(wire::Frame(&frame).depth(), 3);
    // The editor ends with status 0 (it is not part of this phase).
    assert_eq!(fs.exit_app(0), Request::Exec);

    // Back in the File Manager: same directory and selection.
    assert_eq!(fs.next_app().as_deref(), Some("/bin/files.xap"));
    let mut f = files(fs, &face);
    assert_eq!(f.app.cwd(), "/docs");
    f.screen.save("lifecycle-files-returned-ja");
    f.key(Key::Esc);
    assert!(f.exited);
    let mut fs = f.into_fs();
    assert_eq!(fs.exit_app(0), Request::Exec);

    // Back home: the Apps view with File Manager selected, no file needed.
    assert_eq!(fs.next_app().as_deref(), Some("/bin/launcher.xap"));
    let s = launcher(fs, &face);
    assert_eq!(s.app.view(), View::Apps);
    assert_eq!(s.app.selected_key().as_str(), "files.xap");
    s.screen.save("lifecycle-manager-returned-ja");
}

#[test]
fn failed_child_is_reported_at_home() {
    let face = face(false);
    let mut fs = ro_media();
    fs.next_app();
    let mut s = launcher(fs, &face);
    select_files(&mut s);
    s.key(Key::Enter);
    let mut fs = s.into_fs();
    fs.exit_app(0);
    fs.next_app();
    // The SD card was removed / the file vanished: the Core cannot start it.
    assert!(fs.start_failed(wire::NOT_FOUND));
    assert_eq!(fs.next_app().as_deref(), Some("/bin/launcher.xap"));
    let s = launcher(fs, &face);
    assert!(s.app.message_text(Lang::Ja).contains("見つかりません"),
        "message: {}", s.app.message_text(Lang::Ja));
    assert_eq!(s.app.selected_key().as_str(), "files.xap");
    s.screen.save("lifecycle-not-found-ja");
}

#[test]
fn command_tile_leaves_for_the_ime_editor_without_shell_text() {
    let face = face(false);
    let mut fs = ro_media();
    fs.next_app();
    let mut s = launcher(fs, &face);
    s.key(Key::F(4));
    for _ in 0..20 {
        if s.app.selected_key().as_str() == "@command" {
            break;
        }
        s.key(Key::Right);
    }
    assert_eq!(s.app.selected_key().as_str(), "@command");
    s.key(Key::Enter);
    assert!(s.exited);
    assert!(s.fs.emitted.is_empty());
    let mut fs = s.into_fs();
    assert_eq!(fs.exit_app(0), Request::Console);
    // HOME typed in the editor: the System view comes back.
    assert!(fs.lifecycle.as_mut().unwrap().begin());
    assert_eq!(fs.next_app().as_deref(), Some("/bin/launcher.xap"));
    let s = launcher(fs, &face);
    assert_eq!(s.app.view(), View::System);
    assert_eq!(s.app.selected_key().as_str(), "@command");
}

#[test]
fn ctrl_n_leaves_for_the_native_shell() {
    let face = face(false);
    let mut fs = ro_media();
    fs.next_app();
    let mut s = launcher(fs, &face);
    s.key(Key::Ctrl('n'));
    assert!(s.exited);
    let mut fs = s.into_fs();
    assert_eq!(fs.exit_app(0), Request::Native);
}

#[test]
fn file_without_an_installed_app_is_not_launched() {
    let face = face(false);
    let mut fs = MemFs::sample(false).with_home("/bin/files.xap");
    fs.next_app();
    let mut f = files(fs, &face);
    f.type_str("data");
    f.key(Key::Enter);
    f.type_str("report");
    f.key(Key::Enter); // .csv -> /bin/sheet.xap, which is not installed
    assert!(!f.exited);
    let mut fs = f.into_fs();
    assert_eq!(fs.exit_app(0), Request::None, "no request was recorded");
}

#[test]
fn without_lifecycle_the_old_contract_is_kept() {
    let face = face(false);
    let mut s = launcher(MemFs::sample(true), &face);
    select_files(&mut s);
    s.key(Key::Enter);
    assert_eq!(s.fs.emitted, vec!["RUN /bin/files.xap".to_string()]);
}

#[test]
fn status_screen_under_the_lifecycle() {
    // OS version and ABI come from lifecycle SYSTEM; no RTC, no battery.
    let face = face(false);
    for (lang, tag) in [(Lang::En, "en"), (Lang::Ja, "ja"), (Lang::Vi, "vi")] {
        for (theme, th) in [(Theme::LIGHT, "color"), (Theme::MONO, "mono")] {
            let mut fs = ro_media();
            fs.next_app();
            let mut s = Session::new(Launcher::new(), fs, &face, lang, theme);
            s.key(Key::F(4));
            for _ in 0..20 {
                if s.app.selected_key().as_str() == "@status" {
                    break;
                }
                s.key(Key::Right);
            }
            s.key(Key::Enter);
            s.screen.save(&format!("sysmgr-status-lifecycle-{tag}-{th}"));
        }
    }
}
