//! APP-10 Organizer on the host model (VirtualDisplay + MemFs).
//! Host evidence only; not hardware. The device has no RTC reachable by
//! apps, so the clock cases use a fixture and are labelled as such.
use host_sim::*;
use littledors_runtime::launch::Request;
use stdapps::organizer::{Date, FILES, Organizer, Tab, days_in};
use stdapps::sys::{EXEC, System, WallClock};
use stdapps::ui::{Key, Lang, Theme};

fn org<'f>(fs: MemFs, face: &'f [u8]) -> Session<'f, Organizer> {
    Session::new(Organizer::new(), fs, face, Lang::En, Theme::LIGHT)
}

fn text(s: &Session<'_, Organizer>, path: &str) -> String {
    String::from_utf8(s.fs.data(path).unwrap_or_default().to_vec()).unwrap()
}

#[test]
fn dates_weekdays_and_month_lengths() {
    assert_eq!(Date::parse("2026-12-25").unwrap().weekday(), 5, "Friday");
    assert_eq!(Date::parse("2000-01-01").unwrap().weekday(), 6, "Saturday");
    assert_eq!(Date::parse("1900-03-01").unwrap().weekday(), 4);
    assert_eq!(days_in(2024, 2), 29);
    assert_eq!(days_in(1900, 2), 28);
    assert_eq!(days_in(2000, 2), 29);
    assert!(Date::parse("2026-02-29").is_none());
    assert!(Date::parse("2026-13-01").is_none());
    assert!(Date::parse("26-12-25").is_none());
    assert!(Date::parse("2100-01-01").is_none(), "outside 1900..2099");
    assert!(Date::parse("2026-12-25 party").is_some(), "a date at the start of a line");
}

#[test]
fn without_a_clock_the_calendar_asks_for_a_date_and_never_claims_today() {
    let f = face(false);
    let mut s = org(MemFs::sample(true), &f);
    assert_eq!(s.app.tab(), Tab::Calendar);
    assert_eq!(s.app.day(), None);
    assert_eq!(s.app.today(), None, "no RTC: no today");
    s.screen.save("organizer-nodate-en");
    // Enter (or F5) asks for a date; a bad one is refused.
    s.key(Key::Enter);
    s.type_str("2026-02-30");
    s.key(Key::Enter);
    assert_eq!(s.app.day(), None);
    s.key(Key::Enter);
    s.key(Key::F(5));
    for _ in 0..10 {
        s.key(Key::Backspace);
    }
    s.type_str("2026-12-25");
    s.key(Key::Enter);
    assert_eq!(s.app.day(), Date::parse("2026-12-25"));
    assert_eq!(s.app.today(), None, "a typed date is not today");
    // Days and months move; PgDn clamps to the month's length.
    s.key(Key::Right);
    s.key(Key::Down);
    assert_eq!(s.app.day(), Date::parse("2027-01-02"));
    s.keys(&[Key::PageUp, Key::PageUp]);
    assert_eq!(s.app.day(), Date::parse("2026-11-02"));
    // Home goes to today only when there is one.
    s.key(Key::Home);
    assert_eq!(s.app.day(), Date::parse("2026-11-02"));
}

#[test]
fn calendar_entries_land_in_the_agenda_sorted_and_saved() {
    let f = face(false);
    let mut s = org(MemFs::sample(true), &f);
    s.key(Key::F(5));
    s.type_str("2026-12-25");
    s.key(Key::Enter);
    // Enter on a day: a new entry prefilled with that date.
    s.key(Key::Enter);
    s.type_str("Party 🎉 パーティー");
    s.key(Key::Enter);
    s.key(Key::Left);
    s.key(Key::Enter);
    s.type_str("Shopping");
    s.key(Key::Enter);
    assert_eq!(s.app.len(Tab::Agenda), 2);
    assert_eq!(s.app.line(Tab::Agenda, 0).as_str(), "2026-12-24 Shopping");
    assert_eq!(s.app.line(Tab::Agenda, 1).as_str(), "2026-12-25 Party 🎉 パーティー");
    assert_eq!(text(&s, FILES[0]), "2026-12-24 Shopping\n2026-12-25 Party 🎉 パーティー\n");
    assert!(!s.fs.exists("/data/agenda.txt.~tmp"));
    s.screen.save("organizer-calendar-en");
    // The agenda tab: an entry without a date is refused.
    s.key(Key::F(2));
    assert_eq!(s.app.tab(), Tab::Agenda);
    s.key(Key::End);
    s.key(Key::Enter);
    s.key(Key::Home);
    let line = s.app.line(Tab::Agenda, 1);
    for _ in 0..line.as_str().chars().count() {
        s.key(Key::Delete);
    }
    s.type_str("no date here");
    s.key(Key::Enter);
    assert_eq!(s.app.len(Tab::Agenda), 2, "refused, nothing lost");
    s.key(Key::Enter);
    s.key(Key::Esc);
    s.screen.save("organizer-agenda-en");
}

#[test]
fn todo_toggle_edit_and_delete_with_a_safe_default() {
    let f = face(false);
    let mut s = org(MemFs::sample(true), &f);
    s.key(Key::F(3));
    s.type_str("Buy milk");
    s.key(Key::Enter);
    s.type_str("Call 田中");
    s.key(Key::Enter);
    assert_eq!(text(&s, FILES[1]), "[ ] Buy milk\n[ ] Call 田中\n");
    s.key(Key::Up);
    s.key(Key::Char(' '));
    assert_eq!(text(&s, FILES[1]), "[x] Buy milk\n[ ] Call 田中\n");
    // Edit keeps the done mark.
    s.key(Key::Enter);
    s.type_str(" (2L)");
    s.key(Key::Enter);
    assert_eq!(s.app.line(Tab::Todo, 0).as_str(), "[x] Buy milk (2L)");
    // Delete asks; Enter takes the default (No).
    s.key(Key::Delete);
    s.key(Key::Enter);
    assert_eq!(s.app.len(Tab::Todo), 2);
    s.key(Key::Delete);
    s.key(Key::Char('y'));
    assert_eq!(s.app.len(Tab::Todo), 1);
    assert_eq!(text(&s, FILES[1]), "[ ] Call 田中\n");
    s.screen.save("organizer-todo-en");
}

#[test]
fn contacts_are_kept_in_name_order() {
    let f = face(false);
    let mut s = org(MemFs::sample(true), &f);
    s.key(Key::F(4));
    for c in ["zoe, 555-0100", "Adam, 555-0199", "Ngô Bảo, 0901", "mia, mia@example.org"] {
        s.type_str(c);
        s.key(Key::Enter);
    }
    assert_eq!(text(&s, FILES[2]), "Adam, 555-0199\nmia, mia@example.org\nNgô Bảo, 0901\nzoe, 555-0100\n");
    s.screen.save("organizer-contacts-en");
}

#[test]
fn existing_files_load_and_nothing_in_them_is_dropped_silently() {
    let f = face(false);
    let mut fs = MemFs::sample(true);
    let long = "x".repeat(120);
    fs.file(FILES[0], format!("2026-01-05 Dentist\r\nfree text without a date\n2025-12-31 New Year's Eve\n\n2026-01-05 {long}\n").as_bytes());
    fs.file(FILES[1], b"[x] done thing\n[ ] open thing\nplain line\n");
    let s = org(fs, &f);
    assert_eq!(s.app.len(Tab::Agenda), 4);
    assert_eq!(s.app.line(Tab::Agenda, 0).as_str(), "2025-12-31 New Year's Eve");
    assert_eq!(s.app.line(Tab::Agenda, 1).as_str(), "2026-01-05 Dentist");
    assert_eq!(s.app.line(Tab::Agenda, 3).as_str(), "free text without a date", "undated lines are kept, last");
    assert_eq!(s.app.line(Tab::Agenda, 2).as_str().len(), 11 + 80, "a long line is cut to 80 bytes");
    assert_eq!(s.app.line(Tab::Todo, 2).as_str(), "[ ] plain line");
    s.screen.save("organizer-truncated-en");
    // Nothing was written just by opening.
    assert!(s.fs.data(FILES[0]).unwrap().starts_with(b"2026-01-05 Dentist\r\n"));
}

#[test]
fn a_reported_clock_is_today_fixture_only() {
    let f = face(false);
    let mut fs = MemFs::sample(true);
    fs.clock = Some(WallClock { year: 2026, month: 12, day: 25, hour: 9, minute: 0 });
    let mut s = org(fs, &f);
    assert_eq!(s.app.today(), Date::parse("2026-12-25"));
    assert_eq!(s.app.day(), s.app.today());
    s.key(Key::PageDown);
    s.key(Key::Home);
    assert_eq!(s.app.day(), s.app.today());
    s.screen.save("organizer-fixture-clock-en");
}

#[test]
fn read_only_keeps_changes_for_the_session_and_failed_writes_keep_the_file() {
    let f = face(false);
    let mut fs = MemFs::sample(false);
    fs.file(FILES[1], b"[ ] keep\n");
    let mut s = org(fs, &f);
    s.key(Key::F(3));
    s.type_str("new");
    s.key(Key::Enter);
    assert_eq!(s.app.len(Tab::Todo), 2);
    assert!(s.app.session_only());
    assert_eq!(text(&s, FILES[1]), "[ ] keep\n");
    s.screen.save("organizer-readonly-en");
    s.key(Key::Esc);
    assert!(s.exited);
    // Writable, but the write fails: the file stays, no temporary is left.
    let mut fs = MemFs::sample(true);
    fs.file(FILES[1], b"[ ] keep\n");
    let mut s = org(fs, &f);
    s.key(Key::F(3));
    s.fs.fail_next = Some(stdapps::sys::status::NO_SPACE);
    s.type_str("new");
    s.key(Key::Enter);
    assert_eq!(text(&s, FILES[1]), "[ ] keep\n");
    assert!(!s.fs.exists("/data/todo.txt.~tmp"));
    assert!(s.app.session_only());
}

#[test]
fn missing_data_directory_is_created() {
    let f = face(false);
    let mut fs = MemFs::new(true);
    fs.mkdir_p("/bin");
    let mut s = org(fs, &f);
    s.key(Key::F(4));
    s.type_str("Ann");
    s.key(Key::Enter);
    assert_eq!(text(&s, FILES[2]), "Ann\n");
}

#[test]
fn f6_hands_over_to_notes_through_the_launch_stack() {
    let f = face(false);
    let mut fs = MemFs::sample(true);
    fs.file("/bin/organizer.xap", &[0; 4096]);
    fs.file("/bin/notes.xap", &[0; 4096]);
    let mut fs = fs.with_home("/bin/launcher.xap");
    assert_eq!(fs.next_app().as_deref(), Some("/bin/launcher.xap"));
    fs.request(EXEC, "/bin/organizer.xap", "").unwrap();
    assert_eq!(fs.exit_app(0), Request::Exec);
    assert_eq!(fs.next_app().as_deref(), Some("/bin/organizer.xap"));
    let mut s = org(fs, &f);
    s.key(Key::F(6));
    assert!(s.exited);
    let mut fs = s.into_fs();
    assert_eq!(fs.exit_app(0), Request::Exec);
    assert_eq!(fs.next_app().as_deref(), Some("/bin/notes.xap"));
    // Without notes.xap: a message, no exit.
    let mut s = org(MemFs::new(true), &f);
    s.key(Key::F(6));
    assert!(!s.exited);
}
