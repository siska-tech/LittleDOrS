//! The applications on the product's media: a read-only internal volume and a
//! card (`MemFs::product` has the Core's rules for it). Host evidence only.
mod common;

use host_sim::*;
use stdapps::edit::Editor;
use stdapps::jobs::settings;
use stdapps::launcher::Launcher;
use stdapps::organizer::{CARD_FILES, FILES, Organizer};
use stdapps::sheet::Sheet;
use stdapps::ui::{Key, Lang, Theme};
use stdapps::{App, prefs};

fn launched(mut fs: MemFs, app: &str, arg: &str) -> MemFs {
    use stdapps::sys::{EXEC, System};
    fs.file(app, &[0; 4096]);
    let mut fs = fs.with_home("/bin/launcher.xap");
    fs.next_app().unwrap();
    fs.request(EXEC, app, arg).expect("EXEC");
    fs.exit_app(0);
    assert_eq!(fs.next_app().as_deref(), Some(app));
    fs
}

fn editor<'f>(fs: MemFs, face: &'f [u8], notes: bool, arg: &str) -> Session<'f, Editor> {
    Session::new(Editor::new(notes), launched(fs, "/bin/edit.xap", arg), face, Lang::En, Theme::LIGHT)
}

fn text(fs: &MemFs, path: &str) -> Option<String> {
    fs.data(path).map(|b| String::from_utf8(b.to_vec()).unwrap())
}

#[test]
fn a_new_document_goes_to_the_card_again_and_again() {
    let f = face(false);
    let mut s = editor(MemFs::product(), &f, false, "");
    s.type_str("one");
    s.key(Key::Ctrl('s'));
    s.key(Key::Enter); // the name offered
    s.settle();
    assert!(!s.app.modified());
    assert_eq!(s.app.path(), "/sd/data/NEW.TXT");
    assert_eq!(text(&s.fs, "/sd/data/NEW.TXT").as_deref(), Some("one"));
    for (n, before) in [("two", "one"), ("three", "onetwo"), ("four", "onetwothree")] {
        s.type_str(n);
        s.key(Key::Ctrl('s'));
        s.settle();
        assert_eq!(text(&s.fs, "/sd/data/NEW.TXT").unwrap(), s.app.text());
        assert_eq!(text(&s.fs, "/sd/data/BAK/NEW.TXT").as_deref(), Some(before));
        assert_eq!(text(&s.fs, "/sd/data/TMP/NEW.TXT"), None);
    }
    // Power off and on: another Editor reads it.
    let s = editor(s.into_fs(), &f, false, "/sd/data/NEW.TXT");
    assert_eq!(s.app.text(), "onetwothreefour");
}

/// Files hands over a path the way the card spells it.
#[test]
fn a_document_in_a_folder_spelled_in_capitals_is_saved() {
    let f = face(false);
    let mut fs = MemFs::product();
    fs.mkdir_p("/sd/DATA");
    fs.file("/sd/DATA/NEW.TXT", b"kept");
    let mut s = editor(fs, &f, false, "/sd/DATA/NEW.TXT");
    s.type_str("*");
    s.key(Key::Ctrl('s'));
    s.settle();
    assert!(!s.app.modified());
    assert_eq!(text(&s.fs, "/sd/DATA/NEW.TXT").as_deref(), Some("*kept"));
    assert_eq!(text(&s.fs, "/sd/DATA/BAK/NEW.TXT").as_deref(), Some("kept"));
}

#[test]
fn notes_are_listed_and_kept_on_the_card() {
    let f = face(false);
    let mut fs = MemFs::product();
    fs.mkdir_p("/sd/data");
    fs.mkdir_p("/sd/data/TMP");
    fs.file("/sd/data/OLD.TXT", b"old note");
    // Left by an interrupted save: a name that exists in TMP only.
    fs.file("/sd/data/TMP/LOST.TXT", b"found again");
    let mut s = Session::new(Editor::new(true), fs, &f, Lang::En, Theme::LIGHT);
    s.redraw();
    s.screen.save("card-notes");
    s.key(Key::Enter);
    assert_eq!(s.app.text(), "found again", "in the order of the names");
    assert!(s.app.modified());
    s.key(Key::Enter);
    s.key(Key::Ctrl('s'));
    s.settle();
    assert_eq!(text(&s.fs, "/sd/data/LOST.TXT").as_deref(), Some("found again"));
    s.key(Key::Esc);
    s.key(Key::Down);
    s.key(Key::Enter);
    assert_eq!(s.app.text(), "old note");
}

#[test]
fn an_interrupted_save_is_found_shown_and_can_be_saved() {
    let f = face(false);
    let mut fs = MemFs::product();
    fs.file("/sd/data/TMP/A.TXT", b"new version");
    fs.file("/sd/data/BAK/A.TXT", b"old version");
    let mut s = editor(fs, &f, false, "/sd/data/A.TXT");
    s.redraw();
    s.screen.save("card-recovered");
    assert_eq!(s.app.text(), "new version");
    assert!(s.app.modified());
    s.key(Key::Enter);
    s.key(Key::Ctrl('s'));
    s.settle();
    assert_eq!(text(&s.fs, "/sd/data/A.TXT").as_deref(), Some("new version"));
    assert_eq!(text(&s.fs, "/sd/data/BAK/A.TXT").as_deref(), Some("old version"));
    assert!(!s.app.modified());
}

#[test]
fn a_locked_card_and_no_card_say_what_to_do() {
    let f = face(true);
    for (locked, lang, name) in [(true, Lang::Ja, "ja"), (true, Lang::En, "en"), (true, Lang::Vi, "vi"), (false, Lang::Ja, "none")] {
        let mut fs = MemFs::product();
        fs.file("/sd/data/A.TXT", b"text");
        fs.locked = locked;
        let mut s = Session::new(Editor::new(false), launched(fs, "/bin/edit.xap", "/sd/data/A.TXT"), &f, lang, Theme::LIGHT);
        s.type_str("x");
        if !locked {
            s.fs.remove_tree("/sd");
        }
        s.key(Key::Ctrl('s'));
        s.settle();
        s.screen.save(&format!("card-locked-{name}"));
        assert!(s.app.modified(), "the text stays in memory");
        assert_eq!(s.app.text(), "xtext");
    }
}

#[test]
fn a_sheet_is_kept_on_the_card() {
    let f = face(false);
    let mut s = Session::new(Sheet::new(), launched(MemFs::product(), "/bin/sheet.xap", ""), &f, Lang::En, Theme::LIGHT);
    s.type_str("42");
    s.key(Key::Enter);
    for _ in 0..2 {
        s.key(Key::Ctrl('s'));
        s.key(Key::Enter);
        s.settle();
    }
    assert!(text(&s.fs, "/sd/data/SHEET.CSV").unwrap().starts_with("42"));
    assert!(!App::busy(&s.app));
}

#[test]
fn the_organizer_reads_the_medium_and_writes_the_card() {
    let f = face(false);
    let mut fs = MemFs::product();
    fs.mkdir_p("/data");
    fs.file(FILES[1], b"from the medium\n");
    let mut s = Session::new(Organizer::new(), fs, &f, Lang::En, Theme::LIGHT);
    s.keys(&[Key::F(3), Key::Char(' ')]); // To-do, done
    s.settle();
    s.screen.save("card-organizer");
    let first = text(&s.fs, CARD_FILES[1]).expect("on the card");
    assert!(first.contains("from the medium"), "{first}");
    assert_eq!(text(&s.fs, FILES[1]).as_deref(), Some("from the medium\n"));
    s.key(Key::Char(' '));
    s.settle();
    assert_ne!(text(&s.fs, CARD_FILES[1]).unwrap(), first);
    assert_eq!(text(&s.fs, "/sd/data/BAK/TODO.TXT").unwrap(), first);
}

fn manager<'f>(fs: MemFs, face: &'f [u8]) -> Session<'f, Launcher> {
    let mut s = Session::new(common::launcher(), fs, face, Lang::En, Theme::LIGHT);
    s.redraw();
    s
}

fn next_language(s: &mut Session<'_, Launcher>) {
    s.keys(&[Key::F(4), Key::End, Key::Enter, Key::Right, Key::Enter]);
    s.settle();
}

fn kept(fs: &MemFs) -> [Option<(u32, String)>; 2] {
    settings::FILES.map(|p| {
        let b: [u8; 512] = fs.data(p)?.try_into().ok()?;
        let (generation, len) = settings::valid(&b)?;
        Some((generation, String::from_utf8(b[settings::HEAD..settings::HEAD + len].to_vec()).unwrap()))
    })
}

#[test]
fn settings_go_to_two_files_on_the_card_in_turn() {
    let f = face(false);
    let mut s = manager(MemFs::product(), &f);
    assert_eq!(kept(&s.fs), [None, None]);
    // Moving about is no reason to write.
    for k in [Key::F(2), Key::Right, Key::Right, Key::F(1)] {
        s.key(k);
    }
    s.ticks(400);
    assert_eq!(kept(&s.fs), [None, None], "nothing was set");
    let mut last = 0;
    for round in 1..=4u32 {
        next_language(&mut s);
        s.ticks(400);
        let k = kept(&s.fs);
        let newest = k.iter().flatten().map(|(g, _)| *g).max().expect("kept");
        assert_eq!(newest, round, "{k:?}");
        assert!(newest > last);
        last = newest;
    }
    let lang = s.lang;
    // Again from power on, then with the newest file spoiled.
    let fs = s.into_fs();
    let mut s = manager(fs, &f);
    assert_eq!(s.lang, lang);
    let newest = kept(&s.fs).iter().position(|k| k.as_ref().is_some_and(|k| k.0 == last)).unwrap();
    s.fs.file(settings::FILES[newest], &[0x55; 300]);
    let s = manager(s.into_fs(), &f);
    assert_ne!(s.lang, lang, "the generation before it");
    // The applications see the same settings.
    let mut fs = s.into_fs();
    assert!(prefs::Prefs::load(&mut fs).lang.is_some());
}

#[test]
fn the_manager_says_that_a_card_needs_a_check() {
    let f = face(true);
    let mut fs = MemFs::product();
    fs.locked = true;
    let mut s = manager(fs, &f);
    s.screen.save("card-manager-locked");
    assert_eq!(s.app.message_text(Lang::En), "SD locked: run chkdsk /f on a PC");
    next_language(&mut s);
    s.ticks(200);
    assert_eq!(kept(&s.fs), [None, None]);
    s.screen.save("card-manager-locked-ja");
}
