//! APP-10 Text Editor / Notes on the host model (VirtualDisplay + MemFs).
//! Launching with a file goes through the Core's own launch stack, as the
//! File Manager association does. Host evidence only; not hardware.
use host_sim::*;
use littledors_runtime::launch::Request;
use stdapps::edit::{CAP, Editor};
use stdapps::sys::{EXEC, System};
use stdapps::ui::{Key, Lang, Theme};

/// Media with `HOME=` whose home app has asked the Core to run the editor
/// on `arg`; returns the media positioned on the editor.
fn launched(mut fs: MemFs, app: &str, arg: &str) -> MemFs {
    fs.file(app, &[0; 4096]);
    let mut fs = fs.with_home("/bin/launcher.xap");
    assert_eq!(fs.next_app().as_deref(), Some("/bin/launcher.xap"));
    fs.request(EXEC, app, arg).expect("EXEC");
    assert_eq!(fs.exit_app(0), Request::Exec);
    assert_eq!(fs.next_app().as_deref(), Some(app));
    fs
}

fn editor<'f>(fs: MemFs, face: &'f [u8], arg: &str) -> Session<'f, Editor> {
    let fs = launched(fs, "/bin/edit.xap", arg);
    let mut s = Session::new(Editor::new(false), fs, face, Lang::En, Theme::LIGHT);
    s.check = true;
    s
}

fn save(s: &mut Session<'_, Editor>) {
    s.key(Key::Ctrl('s'));
    s.settle();
    assert!(!stdapps::App::busy(&s.app), "save finished");
}

#[test]
fn opens_the_file_it_is_launched_with_edits_utf8_and_saves_crash_safely() {
    let f = face(false);
    let mut s = editor(MemFs::sample(true), &f, "/docs/readme.txt");
    assert_eq!(s.app.path(), "/docs/readme.txt");
    assert_eq!(s.app.text(), "LittleDOʳS 標準アプリ / Ứng dụng chuẩn\n");
    s.screen.save("editor-open-en");
    // End of the first line, then Backspace removes "n", then whole units.
    s.key(Key::End);
    s.key(Key::Backspace);
    assert!(s.app.text().starts_with("LittleDOʳS 標準アプリ / Ứng dụng chuẩ\n"), "{}", s.app.text());
    s.key(Key::Home);
    for _ in 0..11 {
        s.key(Key::Right);
    }
    // After "LittleDOʳS " the cursor is before 標; insert Japanese text.
    s.type_str("日本語");
    assert!(s.app.text().starts_with("LittleDOʳS 日本語標準"), "{}", s.app.text());
    assert!(s.app.modified());
    let before = s.fs.mutations;
    save(&mut s);
    assert!(!s.app.modified());
    assert_eq!(s.fs.data("/docs/readme.txt").unwrap(), s.app.text().as_bytes());
    assert!(!s.fs.exists("/docs/readme.txt.~tmp"), "temporary file removed by the rename");
    assert!(s.fs.mutations > before);
    s.screen.save("editor-saved-en");
}

#[test]
fn vietnamese_combining_marks_move_and_delete_as_one_unit() {
    let f = face(false);
    let mut fs = MemFs::sample(true);
    fs.file("/docs/vi.txt", "Vie\u{323}\u{302}t\n".as_bytes());
    let mut s = editor(fs, &f, "/docs/vi.txt");
    s.key(Key::Right);
    s.key(Key::Right);
    s.key(Key::Right);
    assert_eq!(s.app.cursor(), "Vie\u{323}\u{302}".len(), "ệ (e + 2 marks) is one step");
    s.key(Key::Backspace);
    assert_eq!(s.app.text(), "Vit\n");
    s.key(Key::Ctrl('z'));
    assert_eq!(s.app.text(), "Vie\u{323}\u{302}t\n");
}

#[test]
fn large_documents_stream_through_the_save_job() {
    let f = face(false);
    let mut fs = MemFs::sample(true);
    let body: String = (0..200).map(|i| format!("line {i:03} 漢字\n")).collect();
    assert!(body.len() > 2000 && body.len() < CAP);
    fs.file("/docs/big.txt", body.as_bytes());
    let mut s = editor(fs, &f, "/docs/big.txt");
    s.key(Key::PageDown);
    s.key(Key::PageDown);
    s.type_str("X");
    save(&mut s);
    let saved = String::from_utf8(s.fs.data("/docs/big.txt").unwrap().to_vec()).unwrap();
    assert_eq!(saved.len(), body.len() + 1);
    assert_eq!(saved, s.app.text());
}

#[test]
fn crlf_files_keep_crlf_on_save() {
    let f = face(false);
    let mut fs = MemFs::sample(true);
    fs.file("/docs/dos.txt", b"one\r\ntwo\r\n");
    let mut s = editor(fs, &f, "/docs/dos.txt");
    assert!(s.app.crlf());
    assert_eq!(s.app.text(), "one\ntwo\n", "edited as LF");
    s.key(Key::End);
    s.type_str("!");
    save(&mut s);
    assert_eq!(s.fs.data("/docs/dos.txt").unwrap(), b"one!\r\ntwo\r\n");
}

#[test]
fn search_replace_and_undo() {
    let f = face(false);
    let mut fs = MemFs::sample(true);
    fs.file("/docs/s.txt", b"cat Cat cAT dog\ncat\n");
    let mut s = editor(fs, &f, "/docs/s.txt");
    // Find is ASCII case-insensitive and wraps.
    s.key(Key::Ctrl('f'));
    s.type_str("dog");
    s.key(Key::Enter);
    assert_eq!(s.app.cursor(), 12);
    s.key(Key::Ctrl('g'));
    assert_eq!(s.app.cursor(), 12, "single match: stays");
    // Replace: 4 matches; "No" replaces only the one at the cursor.
    s.key(Key::Home);
    s.key(Key::Ctrl('r'));
    s.type_str("cat");
    s.key(Key::Enter);
    s.type_str("lion");
    s.key(Key::Enter);
    s.key(Key::Char('n'));
    assert_eq!(s.app.text(), "lion Cat cAT dog\ncat\n");
    // Again, "Yes" replaces all remaining matches, as one undo step.
    s.key(Key::Ctrl('r'));
    s.key(Key::Enter); // same needle
    s.key(Key::Enter); // same replacement
    s.key(Key::Char('y'));
    assert_eq!(s.app.text(), "lion lion lion dog\nlion\n");
    s.key(Key::Ctrl('z'));
    assert_eq!(s.app.text(), "lion Cat cAT dog\ncat\n", "replace-all undone at once");
    s.key(Key::Ctrl('z'));
    assert_eq!(s.app.text(), "cat Cat cAT dog\ncat\n");
    // Not found is reported, nothing changes.
    s.key(Key::Ctrl('f'));
    for _ in 0..10 {
        s.key(Key::Backspace);
    }
    s.type_str("zebra");
    s.key(Key::Enter);
    assert_eq!(s.app.text(), "cat Cat cAT dog\ncat\n");
    // Typing is undone a word at a time.
    s.key(Key::End);
    s.type_str(" big tiger");
    s.key(Key::Ctrl('z'));
    assert!(s.app.text().starts_with("cat Cat cAT dog big \n") || s.app.text().starts_with("cat Cat cAT dog big\n"), "{:?}", s.app.text());
}

#[test]
fn unsaved_changes_are_confirmed_and_default_to_keep() {
    let f = face(false);
    let mut s = editor(MemFs::sample(true), &f, "/docs/readme.txt");
    s.type_str("x");
    s.key(Key::Esc);
    assert!(!s.exited, "asks first");
    s.screen.save("editor-unsaved-en");
    s.key(Key::Enter); // default: No
    assert!(!s.exited);
    assert!(s.app.text().starts_with('x'));
    s.key(Key::Esc);
    s.key(Key::Char('y'));
    assert!(s.exited, "discarded and closed");
    assert!(s.fs.data("/docs/readme.txt").unwrap().starts_with(b"LittleDO"), "file untouched");
    // Unmodified: Esc closes at once.
    let mut s = editor(MemFs::sample(true), &f, "/docs/readme.txt");
    s.key(Key::Esc);
    assert!(s.exited);
}

#[test]
fn read_only_media_and_failed_saves_never_touch_the_file() {
    let f = face(false);
    let mut s = editor(MemFs::sample(false), &f, "/docs/readme.txt");
    s.type_str("x");
    s.key(Key::Ctrl('s'));
    s.settle();
    s.screen.save("editor-readonly-en");
    assert!(s.app.modified());
    assert!(s.fs.data("/docs/readme.txt").unwrap().starts_with(b"LittleDO"));
    // Writable, but the write fails: the original stays, no temp file left.
    let mut s = editor(MemFs::sample(true), &f, "/docs/readme.txt");
    s.type_str("x");
    s.fs.fail_next = Some(stdapps::sys::status::NO_SPACE);
    s.key(Key::Ctrl('s'));
    s.settle();
    assert!(s.app.modified(), "still unsaved");
    assert!(s.fs.data("/docs/readme.txt").unwrap().starts_with(b"LittleDO"));
    assert!(!s.fs.exists("/docs/readme.txt.~tmp"));
}

#[test]
fn files_it_cannot_hold_are_not_opened_and_cannot_be_overwritten() {
    let f = face(false);
    let mut fs = MemFs::sample(true);
    fs.file("/docs/huge.txt", &vec![b'a'; CAP + 1]);
    fs.file("/docs/bin.txt", &[0x41, 0xff, 0x42]);
    let mut s = editor(fs, &f, "/docs/huge.txt");
    assert_eq!(s.app.path(), "", "no path: a save cannot clobber the file");
    s.screen.save("editor-too-large-en");
    s.key(Key::Enter);
    s.type_str("new");
    s.key(Key::Ctrl('s')); // asks for a name instead
    s.key(Key::Esc);
    assert_eq!(s.fs.data("/docs/huge.txt").unwrap().len(), CAP + 1);
    let mut fs = MemFs::sample(true);
    fs.file("/docs/bin.txt", &[0x41, 0xff, 0x42]);
    let s = editor(fs, &f, "/docs/bin.txt");
    assert_eq!(s.app.path(), "");
    assert_eq!(s.app.text(), "");
}

#[test]
fn save_as_asks_before_replacing_another_file() {
    let f = face(false);
    let mut s = editor(MemFs::sample(true), &f, "");
    s.type_str("hello");
    s.key(Key::Ctrl('s'));
    for _ in 0..20 {
        s.key(Key::Backspace);
    }
    s.type_str("/docs/readme.txt");
    s.key(Key::Enter);
    s.key(Key::Enter); // default No
    assert!(s.fs.data("/docs/readme.txt").unwrap().starts_with(b"LittleDO"));
    s.key(Key::F(8));
    for _ in 0..20 {
        s.key(Key::Backspace);
    }
    s.type_str("/docs/hello.txt");
    s.key(Key::Enter);
    s.settle();
    assert_eq!(s.fs.data("/docs/hello.txt").unwrap(), b"hello");
    assert_eq!(s.app.path(), "/docs/hello.txt");
}

#[test]
fn notes_list_new_note_creates_the_directory_and_reopens() {
    let f = face(false);
    let fs = launched(MemFs::sample(true), "/bin/notes.xap", "");
    let mut s = Session::new(Editor::new(true), fs, &f, Lang::Ja, Theme::LIGHT);
    assert!(s.app.listing());
    assert_eq!(s.app.note_names().count(), 0);
    s.screen.save("notes-empty-ja");
    s.key(Key::F(7));
    s.key(Key::Enter); // NOTE001.TXT
    s.type_str("買い物\n牛乳");
    s.key(Key::Ctrl('s'));
    s.settle();
    assert_eq!(s.fs.data("/notes/NOTE001.TXT").unwrap(), "買い物\n牛乳".as_bytes());
    s.key(Key::Esc);
    assert!(s.app.listing(), "back to the list");
    assert_eq!(s.app.note_names().collect::<Vec<_>>(), ["NOTE001.TXT"]);
    s.key(Key::F(7));
    s.key(Key::Enter); // NOTE002.TXT
    s.type_str("todo");
    s.key(Key::Ctrl('s'));
    s.settle();
    s.key(Key::Esc);
    assert_eq!(s.app.note_names().collect::<Vec<_>>(), ["NOTE001.TXT", "NOTE002.TXT"]);
    s.screen.save("notes-list-ja");
    s.key(Key::Enter);
    assert_eq!(s.app.text(), "買い物\n牛乳");
    s.screen.save("notes-open-ja");
    s.key(Key::Esc);
    s.key(Key::Esc);
    assert!(s.exited);
}

#[test]
fn soft_wrap_moves_by_screen_rows() {
    let f = face(false);
    let mut fs = MemFs::sample(true);
    let long = "0123456789".repeat(10); // 100 columns: wraps over 3 rows
    fs.file("/docs/w.txt", format!("{long}\nend\n").as_bytes());
    let mut s = editor(fs, &f, "/docs/w.txt");
    s.key(Key::Down);
    let c1 = s.app.cursor();
    assert!(c1 > 0 && c1 < 100, "still in the long line: {c1}");
    s.key(Key::Down);
    s.key(Key::Down);
    assert_eq!(&s.app.text()[s.app.cursor()..s.app.cursor() + 3], "end");
    s.key(Key::Up);
    assert!(s.app.cursor() < 100);
    s.screen.save("editor-wrap-en");
}
