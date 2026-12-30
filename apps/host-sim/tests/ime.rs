//! APP-14 LittleIME in the Text Editor / Notes, on the host model. The
//! engine is `host_sim::ime_mock`, a stand-in that follows the foreground
//! supervisor contract (BUSY mailbox, generation and session checks,
//! fragmented Text ABI records, ACK). It is not LittleIME; the real engines
//! run in the RP2350 model. Host evidence only; not hardware.
use host_sim::ime_mock::MockIme;
use host_sim::*;
use littledors_runtime::launch::Request;
use littledors_sdk::ime as w;
use stdapps::edit::{CAP, Editor};
use stdapps::ime::{Mode, PREEDIT_MAX};
use stdapps::sys::{EXEC, System};
use stdapps::ui::{Key, Lang, Theme};

const README: &str = "LittleDOʳS 標準アプリ / Ứng dụng chuẩn\n";

fn editor_with<'f>(mut fs: MemFs, face: &'f [u8], ime: Option<MockIme>) -> Session<'f, Editor> {
    fs.ime = ime;
    fs.file("/bin/edit.xap", &[0; 4096]);
    let mut fs = fs.with_home("/bin/launcher.xap");
    assert_eq!(fs.next_app().as_deref(), Some("/bin/launcher.xap"));
    fs.request(EXEC, "/bin/edit.xap", "/docs/readme.txt").expect("EXEC");
    assert_eq!(fs.exit_app(0), Request::Exec);
    assert_eq!(fs.next_app().as_deref(), Some("/bin/edit.xap"));
    let mut s = Session::new(Editor::new(false), fs, face, Lang::Ja, Theme::LIGHT);
    s.check = true;
    s
}

fn editor(face: &[u8]) -> Session<'_, Editor> {
    editor_with(MemFs::sample(true), face, Some(MockIme::new()))
}

fn jp(s: &mut Session<'_, Editor>) {
    s.key(Key::Ctrl(' '));
    assert_eq!(s.app.ime().mode(), Mode::Hiragana);
    assert_eq!(s.fs.ime.as_ref().unwrap().engine(), w::JP_SERVICE);
}

fn preedit(s: &Session<'_, Editor>) -> String {
    s.app.ime().preedit().0.to_string()
}

#[test]
fn romaji_converts_and_commits_as_one_undo_step() {
    let f = face(false);
    let mut s = editor(&f);
    jp(&mut s);
    s.type_str("nihongo");
    assert_eq!(preedit(&s), "にほんご");
    assert_eq!(s.app.text(), README, "a reading is not in the document");
    s.screen.save("ime-reading");
    s.key(Key::Char(' '));
    assert_eq!(preedit(&s), "日本語");
    assert_eq!(s.app.ime().position(), Some((1, 3)));
    s.screen.save("ime-candidate");
    s.key(Key::Enter);
    assert!(!s.app.ime().composing());
    assert_eq!(s.app.text(), format!("日本語{README}"));
    assert_eq!(s.app.cursor(), "日本語".len(), "cursor after the commit");
    assert!(s.app.modified());
    s.screen.save("ime-committed");
    // The whole commit is one undo step.
    s.key(Key::Ctrl('z'));
    assert_eq!(s.app.text(), README);
    // Records were all acknowledged; nothing is left in the outbox.
    assert_eq!(s.fs.ime.as_ref().unwrap().pending_records(), 0);
}

#[test]
fn candidates_move_both_ways_and_backspace_returns_to_the_reading() {
    let f = face(false);
    let mut s = editor(&f);
    jp(&mut s);
    s.type_str("kanji");
    s.keys(&[Key::Char(' '), Key::Char(' '), Key::Char(' ')]);
    assert_eq!(preedit(&s), "幹事");
    assert_eq!(s.app.ime().position(), Some((3, 4)));
    s.key(Key::Up);
    assert_eq!(preedit(&s), "感じ");
    s.key(Key::Down);
    s.key(Key::Down);
    assert_eq!(preedit(&s), "かんじ");
    s.key(Key::Backspace);
    assert_eq!(preedit(&s), "かんじ");
    assert_eq!(s.app.ime().position(), None);
    s.key(Key::Esc);
    assert!(!s.app.ime().composing());
    assert_eq!(s.app.text(), README, "Esc cancels without touching the text");
    assert!(!s.app.modified());
}

#[test]
fn katakana_and_hiragana_switch_and_typing_a_new_word_commits_the_old() {
    let f = face(false);
    let mut s = editor(&f);
    jp(&mut s);
    s.type_str("kana");
    s.key(Key::F(4));
    assert_eq!(preedit(&s), "カナ");
    s.key(Key::F(5));
    assert_eq!(preedit(&s), "かな");
    s.key(Key::Ctrl('t'));
    assert_eq!(preedit(&s), "カナ");
    s.key(Key::Enter);
    assert!(s.app.text().starts_with("カナLittle"));
    // A space on an empty reading is just a space.
    s.key(Key::Char(' '));
    s.key(Key::Char('.'));
    assert!(s.app.text().starts_with("カナ .Little"), "{}", s.app.text());
}

#[test]
fn vietnamese_telex_and_back_to_direct() {
    let f = face(false);
    let mut s = editor(&f);
    s.key(Key::Ctrl('v'));
    assert_eq!(s.app.ime().mode(), Mode::Telex);
    s.type_str("vieejt");
    assert_eq!(preedit(&s), "việt");
    s.key(Key::Char(' '));
    assert!(s.app.text().starts_with("việt Little"), "{}", s.app.text());
    // Ctrl+V again leaves Telex; Ctrl+Space from Telex also leaves it.
    s.key(Key::Ctrl('v'));
    assert_eq!(s.app.ime().mode(), Mode::Direct);
    s.type_str("ab");
    assert!(s.app.text().starts_with("việt abLittle"), "{}", s.app.text());
    s.key(Key::Ctrl('v'));
    s.key(Key::Ctrl(' '));
    assert_eq!(s.app.ime().mode(), Mode::Direct);
    assert_eq!(s.fs.ime.as_ref().unwrap().engine(), 0);
}

#[test]
fn extension_commit_prefix_and_exact_reading() {
    let f = face(false);
    let mut s = editor(&f);
    jp(&mut s);
    s.type_str("nihongo");
    s.key(Key::Char(' '));
    // F9 (Ctrl+L): the reading itself, exact.
    s.key(Key::F(9));
    assert_eq!(preedit(&s), "にほんご", "exact reading");
    s.key(Key::Char(' '));
    assert_eq!(preedit(&s), "日本語");
}

#[test]
fn preedit_is_bounded_and_a_commit_that_does_not_fit_is_refused() {
    let f = face(false);
    let mut s = editor(&f);
    jp(&mut s);
    for _ in 0..40 {
        s.key(Key::Char('a'));
    }
    let (text, _) = s.app.ime().preedit();
    assert!(text.len() <= PREEDIT_MAX, "{}", text.len());
    assert_eq!(text.len(), 96, "32 × あ");
    s.key(Key::Enter);
    assert!(s.app.text().starts_with(&"あ".repeat(32)));

    // A document 4 bytes short of the limit: a 9-byte commit cannot enter.
    let mut fs = MemFs::sample(true);
    let filler = "x".repeat(CAP - 4);
    fs.file("/docs/readme.txt", filler.as_bytes());
    let mut s = editor_with(fs, &f, Some(MockIme::new()));
    jp(&mut s);
    s.type_str("nihongo");
    s.key(Key::Char(' '));
    s.key(Key::Enter);
    assert!(s.app.text() == filler, "nothing partial entered: {}", s.app.text().len());
    assert!(!s.app.ime().composing());
    // Direct input still fits.
    s.key(Key::Ctrl(' '));
    s.type_str("ab");
    assert_eq!(s.app.text().len(), CAP - 2);
}

#[test]
fn sd_removal_keeps_the_reading_and_the_engine_comes_back() {
    let f = face(false);
    let mut s = editor(&f);
    jp(&mut s);
    s.type_str("ka");
    s.fs.ime.as_mut().unwrap().sd_gone = true;
    s.key(Key::Char('n'));
    assert!(s.app.ime().recovering(), "reading held locally");
    let held = preedit(&s);
    assert!(!held.is_empty());
    s.screen.save("ime-sd-recovery");
    s.type_str("ji");
    let held = preedit(&s);
    s.key(Key::Enter);
    assert!(s.app.text().starts_with(&held), "{held} / {}", s.app.text());
    assert!(!s.app.ime().recovering());
    // The card is back: Ctrl+Space selects the engine again.
    s.fs.ime.as_mut().unwrap().sd_gone = false;
    s.key(Key::Ctrl(' '));
    if s.app.ime().mode() == Mode::Direct {
        s.key(Key::Ctrl(' '));
    }
    assert_eq!(s.app.ime().mode(), Mode::Hiragana);
    s.type_str("go");
    s.key(Key::Enter);
    assert!(s.app.text().starts_with(&format!("{held}ご")), "{}", s.app.text());
}

#[test]
fn a_crashed_service_falls_back_to_direct_input() {
    let f = face(false);
    let mut ime = MockIme::new();
    ime.sd_backed = false;
    let mut s = editor_with(MemFs::sample(true), &f, Some(ime));
    jp(&mut s);
    s.type_str("ka");
    s.fs.ime.as_mut().unwrap().quarantined = true;
    s.key(Key::Char('n'));
    assert_eq!(s.app.ime().mode(), Mode::Direct);
    assert!(!s.app.ime().composing(), "the engine's reading is gone with it");
    assert_eq!(s.app.text(), README);
    s.type_str("ab");
    assert!(s.app.text().starts_with("abLittle"));
    // Restarted: a mode key asks again.
    s.fs.ime.as_mut().unwrap().quarantined = false;
    s.key(Key::Ctrl(' '));
    assert_eq!(s.app.ime().mode(), Mode::Hiragana);
}

#[test]
fn a_corrupt_record_does_not_reach_the_document() {
    let f = face(false);
    let mut ime = MockIme::new();
    ime.sd_backed = false;
    let mut s = editor_with(MemFs::sample(true), &f, Some(ime));
    jp(&mut s);
    s.fs.ime.as_mut().unwrap().corrupt_next = true;
    s.key(Key::Char('k'));
    assert_eq!(s.app.text(), README);
    assert!(std::str::from_utf8(s.app.text().as_bytes()).is_ok());
    // Input goes on.
    s.key(Key::Ctrl(' '));
    if s.app.ime().mode() == Mode::Direct {
        s.key(Key::Ctrl(' '));
    }
    s.type_str("ka");
    s.key(Key::Enter);
    assert!(s.app.text().starts_with("かLittle"), "{}", s.app.text());
}

#[test]
fn no_ime_service_means_direct_input_and_one_notice() {
    let f = face(false);
    let mut s = editor_with(MemFs::sample(true), &f, None);
    assert!(s.app.ime().unavailable());
    let quiet = s.screen.hash();
    s.key(Key::Ctrl(' '));
    assert!(s.app.ime().unavailable());
    assert_ne!(s.screen.hash(), quiet, "the mode key shows the notice");
    s.screen.save("ime-unavailable");
    s.type_str("abc");
    assert!(s.app.text().starts_with("abcLittle"));
    // With an IME but no input focus: also direct.
    let mut ime = MockIme::new();
    ime.focus = 0;
    let mut s = editor_with(MemFs::sample(true), &f, Some(ime));
    s.key(Key::Ctrl(' '));
    s.type_str("ka");
    assert!(s.app.text().starts_with("kaLittle"));
}

#[test]
fn save_while_composing_saves_the_document_only_and_leaving_drops_the_reading() {
    let f = face(false);
    let mut s = editor(&f);
    jp(&mut s);
    s.type_str("nihongo");
    s.key(Key::Char(' '));
    s.key(Key::Enter);
    s.type_str("ka");
    assert_eq!(preedit(&s), "か");
    s.key(Key::Ctrl('s'));
    s.settle();
    assert_eq!(s.fs.data("/docs/readme.txt").unwrap(), format!("日本語{README}").as_bytes());
    assert_eq!(preedit(&s), "か", "the composition stays after the save");
    // Esc cancels the reading; a second Esc leaves the document.
    s.key(Key::Esc);
    assert!(!s.app.ime().composing());
    assert!(!s.app.modified(), "saved");
    s.key(Key::Esc);
    assert!(s.exited, "preedit {:?} busy {}", preedit(&s), stdapps::App::busy(&s.app));
    assert!(!stdapps::App::busy(&s.app));
}

#[test]
fn the_chosen_engine_carries_over_to_the_next_document() {
    let f = face(false);
    let mut s = editor(&f);
    jp(&mut s);
    let fs = s.into_fs();
    // The supervisor remembers the preference; the next app opens in it.
    let fs = {
        let mut fs = fs;
        let _ = fs.focus();
        fs
    };
    let mut s = Session::new(Editor::new(false), fs, &f, Lang::Ja, Theme::LIGHT);
    assert_eq!(s.app.ime().mode(), Mode::Hiragana);
    s.type_str("ka");
    s.key(Key::Enter);
    assert!(s.app.text().starts_with('か') || s.app.text() == "か", "{}", s.app.text());
}

#[test]
fn notes_compose_in_japanese_and_the_engine_stays_chosen_between_notes() {
    let f = face(false);
    let mut fs = MemFs::sample(true);
    fs.ime = Some(MockIme::new());
    fs.file("/bin/notes.xap", &[0; 4096]);
    let mut fs = fs.with_home("/bin/launcher.xap");
    assert_eq!(fs.next_app().as_deref(), Some("/bin/launcher.xap"));
    fs.request(EXEC, "/bin/notes.xap", "").expect("EXEC");
    assert_eq!(fs.exit_app(0), Request::Exec);
    assert_eq!(fs.next_app().as_deref(), Some("/bin/notes.xap"));
    let mut s = Session::new(Editor::new(true), fs, &f, Lang::Ja, Theme::LIGHT);
    assert!(s.app.listing());
    // Keys in the list are not taken by the IME.
    s.key(Key::F(7));
    s.key(Key::Enter); // NOTE001.TXT
    jp(&mut s);
    s.type_str("kanji");
    s.key(Key::Char(' '));
    s.key(Key::Enter);
    s.key(Key::Ctrl('s'));
    s.settle();
    assert_eq!(s.fs.data("/notes/NOTE001.TXT").unwrap(), "漢字".as_bytes());
    s.screen.save("ime-notes");
    s.type_str("ka");
    s.key(Key::Esc); // cancels the reading
    s.key(Key::Esc); // back to the list
    assert!(s.app.listing());
    assert!(!stdapps::App::busy(&s.app), "the list does not run the IME");
    s.key(Key::F(7));
    s.key(Key::Enter); // NOTE002.TXT
    assert_eq!(s.app.ime().mode(), Mode::Hiragana, "still Japanese");
    s.type_str("ka");
    s.key(Key::Enter);
    assert_eq!(s.app.text(), "か");
}

#[test]
fn the_adapter_is_fixed_size() {
    // No heap: the adapter is a plain value inside the app (APP-14 budget).
    let n = std::mem::size_of::<stdapps::ime::Ime>();
    println!("Ime = {n} B, Receiver = {} B", std::mem::size_of::<littledors_sdk::text::Receiver>());
    assert!(n <= 1024, "{n}");
}

#[test]
fn extension_keys_reach_the_engine_and_a_partial_commit_keeps_the_rest() {
    let f = face(false);
    let mut s = editor(&f);
    jp(&mut s);
    s.type_str("nihongo");
    // Not converting: F1 is the single-kanji panel, F7 the whole reading.
    s.key(Key::F(1));
    s.key(Key::F(7));
    s.key(Key::Char(' '));
    // Converting: clause moves and resizes.
    s.keys(&[Key::Right, Key::Left, Key::Ctrl('u'), Key::Ctrl('n')]);
    assert_eq!(s.fs.ime.as_ref().unwrap().extensions, [1, 5, 2, 8, 3, 7]);
    assert_eq!(s.app.text(), README, "no extension commits on its own");
    // Ctrl+P: commit the first part, keep composing the rest.
    assert_eq!(preedit(&s), "日本語");
    s.key(Key::Ctrl('p'));
    assert!(s.app.text().starts_with("日Little"), "{}", s.app.text().chars().take(8).collect::<String>());
    assert_eq!(preedit(&s), "んご");
    assert!(!s.app.ime().recovering());
    s.key(Key::Enter);
    assert!(s.app.text().starts_with("日んごLittle"));
    // Two commits, two undo steps.
    s.key(Key::Ctrl('z'));
    assert!(s.app.text().starts_with("日Little"));
    s.key(Key::Ctrl('z'));
    assert_eq!(s.app.text(), README);
}

/// A boundary moves between a clause and the one to its right, so the engine
/// turns the command down for the last clause. The user is told.
#[test]
fn a_clause_that_cannot_be_resized_says_so_and_stays_as_it_was() {
    let f = face(false);
    let mut s = editor(&f);
    jp(&mut s);
    s.type_str("nihongo ");
    s.key(Key::Right);
    s.fs.ime.as_mut().unwrap().decline = vec![3, 7];
    for key in [Key::Ctrl('u'), Key::Ctrl('n')] {
        s.key(key);
        assert_eq!(s.app.notice(Lang::En), "This clause cannot be resized that way");
        assert_eq!(preedit(&s), "日本語");
        // The next key goes on with the same conversion.
        s.key(Key::Left);
        assert_eq!(s.app.notice(Lang::En), "");
    }
    s.key(Key::Enter);
    assert!(s.app.text().starts_with("日本語Little"));
}

#[test]
fn repeated_convert_without_enter_auto_commits_and_long_preedit_paints_cleanly() {
    let f = face(false);
    let mut s = editor(&f);
    jp(&mut s);
    // Repeatedly convert "nihongo" -> Space -> type next "nihongo" without Enter.
    for _ in 0..5 {
        s.type_str("nihongo");
        s.key(Key::Char(' '));
        assert_eq!(preedit(&s), "日本語");
    }
    s.key(Key::Enter);
    assert!(s.app.text().starts_with("日本語日本語日本語日本語日本語"), "{}", s.app.text());

    // Long uncommitted preedit exceeding 320 px strip width: paints without hang/panic.
    for _ in 0..35 {
        s.key(Key::Char('a'));
    }
    assert!(preedit(&s).len() <= PREEDIT_MAX);
    s.key(Key::Esc);
    assert!(!s.app.ime().composing());
}

// ------------------------------------------------- keys typed ahead (A3) ----

/// An Editor whose Japanese engine is still opening.
fn starting(face: &[u8], open_turns: u32) -> Session<'_, Editor> {
    let mut ime = MockIme::new();
    ime.open_turns = open_turns;
    let mut s = editor_with(MemFs::sample(true), face, Some(ime));
    s.key_ahead(Key::Ctrl(' '), 20);
    assert_eq!(s.app.ime().mode(), Mode::Direct, "still starting");
    s
}

const SYLLABLES: [(&str, &str); 4] = [("ka", "か"), ("shi", "し"), ("no", "の"), ("te", "て")];

/// `n` letters and the kana they make.
fn letters(n: usize) -> (String, String) {
    let (mut raw, mut kana) = (String::new(), String::new());
    for (r, k) in SYLLABLES.iter().cycle() {
        if raw.len() + r.len() > n {
            break;
        }
        raw.push_str(r);
        kana.push_str(k);
    }
    while raw.len() < n {
        raw.push('a');
        kana.push('あ');
    }
    (raw, kana)
}

#[test]
fn keys_typed_while_the_engine_starts_all_arrive_in_order() {
    let f = face(false);
    for n in [1, 15, 16, 17, 22, 63, 64] {
        let mut s = starting(&f, 2000);
        let quiet = s.screen.hash();
        let (raw, kana) = letters(n);
        for c in raw.chars() {
            s.key_ahead(Key::Char(c), 1);
        }
        assert_eq!(s.app.ime().queued(), n);
        assert_eq!(s.screen.hash(), quiet, "{n} keys fit: no notice");
        s.settle();
        assert_eq!(preedit(&s), kana, "{n} keys");
        s.key(Key::Enter);
        assert_eq!(s.app.text(), format!("{kana}{README}"));
    }
}

#[test]
fn a_full_queue_says_so_and_takes_nothing_more_until_it_is_empty() {
    let f = face(false);
    let (raw, _) = letters(64);
    let (_, kana) = letters(64);
    let mut s = starting(&f, 2000);
    let quiet = s.screen.hash();
    for c in raw.chars() {
        s.key_ahead(Key::Char(c), 1);
    }
    assert_eq!(s.screen.hash(), quiet);
    // 65..=128: every one refused, each with the notice on screen.
    for i in 65..=128 {
        s.key_ahead(Key::Char('u'), 1);
        assert_ne!(s.screen.hash(), quiet, "key {i} is refused in sight");
        assert_eq!(s.app.ime().queued(), 64);
    }
    s.screen.save("ime-queue-full");
    // While it drains a hole must not open in the middle.
    while s.app.ime().queued() > 32 {
        s.ticks(1);
    }
    s.key_ahead(Key::Char('e'), 1);
    s.settle();
    assert_eq!(preedit(&s), kana, "the first 64 keys, nothing after a gap");
    // Empty again: open again.
    s.key(Key::Enter);
    s.type_str("ka");
    assert_eq!(preedit(&s), "か");
}

#[test]
fn modes_edits_and_commits_typed_ahead_keep_their_order() {
    let f = face(false);
    let mut s = starting(&f, 500);
    for c in "nihongox".chars() {
        s.key_ahead(Key::Char(c), 1);
    }
    for k in [Key::Backspace, Key::Char(' '), Key::Enter, Key::Ctrl(' '), Key::Char('o'), Key::Char('k'), Key::Enter, Key::F(10)] {
        s.key_ahead(k, 1);
    }
    s.settle();
    assert_eq!(s.app.text(), format!("日本語ok\n{README}"));
    assert_eq!(s.app.ime().mode(), Mode::Direct);
}

#[test]
fn the_mode_key_cancels_a_start_at_once() {
    let f = face(false);
    let mut s = starting(&f, 1_000_000);
    s.key(Key::Ctrl(' '));
    s.type_str("ab");
    assert_eq!(s.app.text(), format!("ab{README}"));
    assert_eq!(s.app.ime().mode(), Mode::Direct);
    assert_eq!(s.fs.ime.as_ref().unwrap().engine(), 0, "the engine is given back");
    // On, off, on in quick order.
    s.fs.ime.as_mut().unwrap().open_turns = 50;
    s.key_ahead(Key::Ctrl(' '), 5);
    s.key_ahead(Key::Ctrl(' '), 1);
    s.key_ahead(Key::Ctrl(' '), 1);
    s.type_ahead("ka");
    s.settle();
    assert_eq!(s.app.ime().mode(), Mode::Hiragana);
    assert_eq!(preedit(&s), "か");
}

#[test]
fn a_mode_key_after_letters_keeps_them() {
    let f = face(false);
    // Typed ahead: read as Japanese, committed, then the mode changes.
    let mut s = starting(&f, 300);
    s.type_ahead("kanji");
    s.key_ahead(Key::Ctrl(' '), 1);
    s.type_ahead("ab");
    s.settle();
    assert_eq!(s.app.text(), format!("かんじab{README}"));
    assert_eq!(s.app.ime().mode(), Mode::Direct);
    // The same after the start, for each way out of a composition.
    s.key(Key::Ctrl(' '));
    s.type_str("nihongo");
    s.key(Key::Char(' '));
    s.key(Key::Ctrl('v'));
    assert_eq!(s.app.ime().mode(), Mode::Telex);
    assert!(s.app.text().starts_with("かんじab日本語Little"), "{}", s.app.text());
    s.type_str("vieejt");
    s.key(Key::Ctrl('v'));
    assert!(s.app.text().starts_with("かんじab日本語việtLittle"), "{}", s.app.text());
    assert_eq!(s.app.ime().mode(), Mode::Direct);
    // And for a reading held after the card went.
    s.key(Key::Ctrl(' '));
    s.type_str("ka");
    s.fs.ime.as_mut().unwrap().sd_gone = true;
    s.key(Key::Char('n'));
    let held = preedit(&s);
    s.key(Key::Ctrl(' '));
    assert!(s.app.text().starts_with(&format!("かんじab日本語việt{held}")), "{}", s.app.text());
}

#[test]
fn a_start_that_fails_types_the_letters_and_says_so() {
    let f = face(false);
    // The card goes while the dictionary is being checked.
    let mut s = starting(&f, 1_000_000);
    s.type_ahead("kanji");
    s.fs.ime.as_mut().unwrap().sd_gone = true;
    let quiet = s.screen.hash();
    s.settle();
    assert_eq!(s.app.text(), format!("kanji{README}"), "nothing typed is lost");
    assert_eq!(s.app.ime().mode(), Mode::Direct);
    assert_ne!(s.screen.hash(), quiet);
    // The engine cannot be installed at all.
    let mut ime = MockIme::new();
    ime.refuse_select = true;
    let mut s = editor_with(MemFs::sample(true), &f, Some(ime));
    s.key_ahead(Key::Ctrl(' '), 0);
    s.type_ahead("ab");
    s.settle();
    assert_eq!(s.app.text(), format!("ab{README}"));
    s.screen.save("ime-start-failed");
}

#[test]
fn keys_typed_ahead_never_answer_a_question_and_a_save_keeps_the_ones_after_it() {
    let f = face(false);
    // x, Esc (asks: discard?), Enter: the Enter came before the question.
    let mut s = starting(&f, 300);
    for k in [Key::Ctrl(' '), Key::Char('x'), Key::Esc, Key::Enter] {
        s.key_ahead(k, 0);
    }
    s.settle();
    assert!(!s.exited, "unsaved text is not thrown away");
    assert_eq!(s.app.text(), format!("x{README}"));
    s.key(Key::Esc);
    // A save that a queued key started: what follows is typed after it.
    let mut s = starting(&f, 300);
    for k in [Key::Ctrl(' '), Key::Char('x'), Key::Ctrl('s'), Key::Char('y'), Key::Char('z')] {
        s.key_ahead(k, 1);
    }
    s.settle();
    assert_eq!(s.fs.data("/docs/readme.txt").unwrap(), format!("x{README}").as_bytes());
    assert_eq!(s.app.text(), format!("xyz{README}"));
}

#[test]
fn a_prompt_opened_by_a_key_typed_ahead_gets_the_keys_after_it() {
    let f = face(false);
    let mut s = starting(&f, 300);
    for k in [Key::Ctrl(' '), Key::F(3), Key::Char('t'), Key::Char('t'), Key::Enter] {
        s.key_ahead(k, 0);
    }
    s.settle();
    assert_eq!(s.app.text(), README, "the text to find is not typed into the document");
    assert_eq!(s.app.cursor(), README.find("tt").unwrap());
}

#[test]
fn leaving_while_the_engine_starts_does_not_wait_or_leak_keys() {
    let f = face(false);
    let mut s = starting(&f, 1_000_000);
    s.key_ahead(Key::Ctrl(' '), 0);
    s.key_ahead(Key::Esc, 0);
    s.settle();
    assert!(s.exited);
    assert!(!stdapps::App::busy(&s.app));
    assert_eq!(s.app.ime().queued(), 0);
    assert_eq!(s.fs.data("/docs/readme.txt").unwrap(), README.as_bytes());
}

#[test]
fn a_full_reading_refuses_the_next_letter_in_sight_and_keeps_the_rest() {
    let f = face(false);
    let mut s = editor(&f);
    jp(&mut s);
    s.type_str(&"a".repeat(32));
    let full = s.screen.hash();
    s.key(Key::Char('a'));
    assert_ne!(s.screen.hash(), full, "a notice");
    s.screen.save("ime-reading-full");
    s.type_str("kaka");
    assert_eq!(preedit(&s), "あ".repeat(32));
    s.key(Key::Backspace);
    s.type_str("ka");
    assert_eq!(preedit(&s), format!("{}か", "あ".repeat(31)));
    s.key(Key::Enter);
    assert_eq!(s.app.text(), format!("{}か{README}", "あ".repeat(31)));
    // An engine that has less room than the app knows of.
    s.fs.ime.as_mut().unwrap().limit = 12;
    s.type_str("kakikukeko");
    assert_eq!(preedit(&s), "かきくけ");
    assert_eq!(s.app.ime().mode(), Mode::Hiragana);
    s.key(Key::Enter);
    assert!(s.app.text().contains("か かきくけLittle".replace(" ", "").as_str()));
}

/// UI defect 1: a candidate that is the reading itself still shows that a
/// conversion is open. UI defect 2: moving between clauses is visible.
#[test]
fn conversion_and_clause_are_visible_when_the_text_does_not_change() {
    let f = face(false);
    for no_focus in [false, true] {
        let mut s = editor(&f);
        s.fs.ime.as_mut().unwrap().no_focus = no_focus;
        jp(&mut s);
        s.type_str("nihongo");
        let reading = (preedit(&s), s.screen.hash());
        assert_eq!(s.app.ime().focus(), None);
        s.keys(&[Key::Char(' '), Key::Char(' ')]);
        assert_eq!(preedit(&s), reading.0, "the second candidate is the reading");
        assert_ne!(s.screen.hash(), reading.1);
        assert_eq!(s.app.ime().focus(), Some((0, "にほんご".len())));
        assert_eq!(s.app.ime().position(), Some((2, 3)));
        s.screen.save(if no_focus { "ime-same-as-reading-old-engine" } else { "ime-same-as-reading" });
        if no_focus {
            continue;
        }
        let whole = s.screen.hash();
        s.key(Key::Right);
        let first = s.screen.hash();
        assert_eq!((preedit(&s), s.app.ime().focus()), (reading.0.clone(), Some((0, 3))));
        s.screen.save("ime-clause-first");
        s.key(Key::Right);
        let second = s.screen.hash();
        assert_eq!((preedit(&s), s.app.ime().focus()), (reading.0.clone(), Some((3, 12))));
        s.screen.save("ime-clause-second");
        assert!(whole != first && first != second && second != whole);
        s.key(Key::Enter);
        assert_eq!(s.app.text(), format!("にほんご{README}"));
        assert_eq!(s.app.ime().focus(), None);
    }
}

/// A commit redraws the rows it changes, not the screen.
#[test]
fn a_commit_and_a_letter_send_only_what_changed() {
    let f = face(false);
    let mut s = editor(&f);
    let sent = |s: &mut Session<'_, Editor>, k: Key| {
        let before = s.screen.presenter.rendered;
        s.key(k);
        (s.screen.presenter.rendered - before) / 320
    };
    jp(&mut s);
    s.type_str("nihong");
    let letter = sent(&mut s, Key::Char('o'));
    let convert = sent(&mut s, Key::Char(' '));
    let commit = sent(&mut s, Key::Enter);
    let direct = {
        s.key(Key::Ctrl(' '));
        sent(&mut s, Key::Char('x'))
    };
    let lh = 18;
    assert_eq!((letter, convert), (lh, lh), "one row");
    // The bar, the strip, and a line that now takes two rows.
    assert!(commit <= 5 * lh, "{commit}");
    assert!(direct <= 4 * lh, "{direct}");
}

/// IL-3: letters are taken while the dictionary is verified; a conversion
/// waits for the first part only; every way it can fail keeps the reading.
#[test]
fn typing_and_converting_while_the_dictionary_is_verified() {
    let f = face(false);
    let staged = |verify: u32, audit: u32, broken: bool| {
        let mut mock = MockIme::new();
        mock.sd_backed = true;
        (mock.verify, mock.audit, mock.broken) = (verify, audit, broken);
        editor_with(MemFs::sample(true), &f, Some(mock))
    };
    let mut s = staged(300, 500, false);
    s.key_ahead(Key::Ctrl(' '), 12);
    s.type_ahead("nihongo");
    s.ticks(80);
    assert_eq!(preedit(&s), "にほんご", "the reading does not wait");
    assert_ne!(s.fs.ime.as_ref().unwrap().verify, 0);
    s.key_ahead(Key::Char(' '), 2);
    assert_eq!(preedit(&s), "にほんご");
    s.ticks(700);
    assert_eq!(preedit(&s), "日本語", "converted before the end of the audit");
    assert_ne!(s.fs.ime.as_ref().unwrap().audit, 0);
    s.key(Key::Enter);
    assert_eq!(s.app.text(), format!("日本語{README}"));
    assert_eq!(s.fs.ime.as_ref().unwrap().audit, 0, "the audit runs to its end");

    // Cancelled and started again at once, twice.
    let mut s = staged(300, 500, false);
    for _ in 0..2 {
        s.key_ahead(Key::Ctrl(' '), 9);
        s.key_ahead(Key::Ctrl(' '), 9);
    }
    s.key(Key::Char('x'));
    assert_eq!(s.app.text(), format!("x{README}"));

    // Broken: found while composing, while converting, and while idle.
    for (audit, convert) in [(60, false), (0, true), (60, true)] {
        let mut s = staged(60, audit, true);
        s.key_ahead(Key::Ctrl(' '), 12);
        s.type_ahead("nihongo");
        if convert {
            s.key_ahead(Key::Char(' '), 2);
        }
        s.settle();
        assert!(s.app.ime().recovering(), "audit {audit}, convert {convert}");
        assert_eq!(preedit(&s), "にほんご", "the reading is kept");
        s.key(Key::Enter);
        assert_eq!(s.app.text(), format!("にほんご{README}"));
        s.key(Key::Char('x'));
        assert_eq!(s.app.text(), format!("にほんごx{README}"));
    }
    let mut s = staged(5, 5, true);
    s.key(Key::Ctrl(' '));
    assert_eq!(s.app.ime().mode(), Mode::Direct);
    s.screen.save("ime-dictionary-refused");
    s.key(Key::Char('x'));
    assert_eq!(s.app.text(), format!("x{README}"));

    // The card goes while the dictionary is verified.
    let mut s = staged(300, 500, false);
    s.key_ahead(Key::Ctrl(' '), 12);
    s.type_ahead("ka");
    s.ticks(20);
    s.fs.ime.as_mut().unwrap().sd_gone = true;
    s.settle();
    assert_eq!(preedit(&s), "か");
    s.key(Key::Enter);
    assert_eq!(s.app.text(), format!("か{README}"));

    // Leaving the document while the audit runs.
    let mut s = staged(300, 500, false);
    s.key_ahead(Key::Ctrl(' '), 12);
    s.key(Key::Esc);
    assert!(s.exited);
}

/// Keys that leave no quiet time cannot keep the verification from ending,
/// and none of them is lost to it.
#[test]
fn the_verification_ends_under_keys_without_a_pause() {
    let f = face(false);
    let mut mock = MockIme::new();
    mock.sd_backed = true;
    (mock.verify, mock.audit) = (20, 60);
    let mut s = editor_with(MemFs::sample(true), &f, Some(mock));
    s.key_ahead(Key::Ctrl(' '), 12);
    let mut typed = String::new();
    let mut keys = 0;
    while s.fs.ime.as_ref().unwrap().audit != 0 {
        // Four syllables and Enter, a key every 15 ms.
        for c in "kakikuke".chars() {
            s.key_ahead(Key::Char(c), 15);
        }
        s.key_ahead(Key::Enter, 15);
        typed.push_str("かきくけ");
        keys += 9;
        assert!(keys < 1000, "starved: {} steps left", s.fs.ime.as_ref().unwrap().audit);
    }
    s.settle();
    assert_eq!(s.app.text(), format!("{typed}{README}"));
    assert!(!s.app.ime().recovering());
}

/// The audit refuses the dictionary after words were converted with it: what
/// was committed stays as it is, a candidate that was not committed
/// goes back to its reading, and nothing more is converted.
#[test]
fn a_dictionary_refused_late_never_touches_committed_text() {
    let f = face(false);
    for shown in 0..3 {
        let mut mock = MockIme::new();
        mock.sd_backed = true;
        (mock.verify, mock.audit, mock.broken) = (20, 9000, true);
        let mut s = editor_with(MemFs::sample(true), &f, Some(mock));
        s.key_ahead(Key::Ctrl(' '), 12);
        s.type_ahead("nihongo");
        s.key_ahead(Key::Char(' '), 2);
        s.ticks(500);
        assert_eq!(preedit(&s), "日本語");
        s.key_ahead(Key::Enter, 12);
        s.ticks(300);
        assert_eq!(s.app.text(), format!("日本語{README}"));
        let kept = match shown {
            0 => "",
            1 => {
                s.type_ahead("nihongo");
                "にほんご"
            }
            _ => {
                s.type_ahead("nihongo");
                s.key_ahead(Key::Char(' '), 12);
                "日本語"
            }
        };
        s.ticks(300);
        assert_eq!(preedit(&s), kept);
        // A candidate of the refused dictionary goes back to its reading.
        let kept = if shown == 0 { "" } else { "にほんご" };
        assert_ne!(s.fs.ime.as_ref().unwrap().audit, 0, "refused too early for this test");
        s.fs.ime.as_mut().unwrap().audit = 3;
        s.settle();
        assert_eq!(s.fs.ime.as_ref().unwrap().audit, 0);
        assert_eq!(s.app.text(), format!("日本語{README}"), "case {shown}: only the committed word");
        assert_eq!(preedit(&s), kept, "case {shown}: what was shown is kept");
        assert_eq!(s.app.ime().recovering(), shown != 0);
        if shown != 0 {
            s.key(Key::Char(' '));
            assert_eq!(s.app.text(), format!("日本語{README}"), "case {shown}: not converted again");
            // Held as typed, like every key without an engine.
            assert_eq!(preedit(&s), format!("{kept} "));
        }
        s.key(Key::Enter);
        let mut want = format!("日本語{kept}{}{README}", if shown == 0 { "\n" } else { " " });
        assert_eq!(s.app.text(), want, "case {shown}");
        s.key(Key::Char('x'));
        want = want.replacen(README, &format!("x{README}"), 1);
        assert_eq!(s.app.text(), want, "case {shown}: typed directly");
    }
}

/// The dictionary is refused at any moment of typing: before, between and
/// after the letters. None of them is lost or doubled and they keep their
/// order, whether a letter arrives as kana, as the held reading or directly.
#[test]
fn a_dictionary_refused_while_typing_loses_no_letter() {
    let f = face(false);
    let mut seen = std::collections::BTreeSet::new();
    for steps in (1..90).step_by(2) {
        let mut mock = MockIme::new();
        mock.sd_backed = true;
        (mock.verify, mock.broken) = (steps, true);
        let mut s = editor_with(MemFs::sample(true), &f, Some(mock));
        s.key_ahead(Key::Ctrl(' '), 12);
        for c in "kakiku".chars() {
            s.key_ahead(Key::Char(c), 60);
        }
        s.settle();
        s.key(Key::Char(' '));
        s.key(Key::Enter);
        s.key(Key::Char('w'));
        s.settle();
        let text = s.app.text();
        let typed = text.strip_suffix(README).unwrap_or_else(|| panic!("{steps}: {text}"));
        let romaji = typed.replace('か', "ka").replace('き', "ki").replace('く', "ku");
        let letters: String = romaji.chars().filter(|c| c.is_ascii_alphabetic()).collect();
        assert_eq!(letters, "kakikuw", "refused after {steps} steps: {typed:?}");
        seen.insert(typed.to_string());
    }
    println!("{seen:?}");
    assert!(seen.len() > 1, "the moment made no difference");
}

/// The card goes and the service is quarantined or answers any error while
/// the engine is given up: the reading that is held must survive it.
#[test]
fn a_held_reading_survives_a_service_that_fails_as_well() {
    let f = face(false);
    let mut s = editor(&f);
    jp(&mut s);
    s.type_str("ka");
    let ime = s.fs.ime.as_mut().unwrap();
    (ime.sd_gone, ime.quarantined) = (true, true);
    s.key(Key::Char('n'));
    s.settle();
    assert_eq!(preedit(&s), "かn");
    s.key(Key::Enter);
    assert_eq!(s.app.text(), format!("かn{README}"));
    s.key(Key::Char('w'));
    assert_eq!(s.app.text(), format!("かnw{README}"));
    // A mode key finds no service and says so; typing goes on.
    s.key(Key::Ctrl(' '));
    s.key(Key::Char('x'));
    assert_eq!(s.app.text(), format!("かnwx{README}"));
}

/// The card goes at any moment of typing into a start: no letter is lost.
fn pulled_while_typing(quarantined: bool) {
    let f = face(false);
    let mut seen = std::collections::BTreeSet::new();
    for letters in 0..=5 {
        for wait in [0, 1, 3, 6, 10, 20] {
            let mut mock = MockIme::new();
            (mock.verify, mock.audit) = (15, 200);
            let mut s = editor_with(MemFs::sample(true), &f, Some(mock));
            s.type_str("xy");
            s.key_ahead(Key::Ctrl(' '), 5);
            for (i, c) in "kakin".chars().chain([' ']).enumerate() {
                if i == letters {
                    s.ticks(wait);
                    let ime = s.fs.ime.as_mut().unwrap();
                    (ime.sd_gone, ime.quarantined) = (true, quarantined);
                }
                if c != ' ' {
                    s.key_ahead(Key::Char(c), 8);
                }
            }
            s.settle();
            if s.app.ime().composing() {
                s.key(Key::Enter);
            }
            s.key(Key::Char('w'));
            let text = s.app.text();
            let typed = text.strip_suffix(README).unwrap_or_else(|| panic!("{letters}/{wait}: {text}"));
            assert_eq!(typed.replace('か', "ka").replace('き', "ki"), "xykakinw", "{letters}/{wait}: {typed:?}");
            seen.insert(typed.to_string());
        }
    }
    assert!(seen.len() > 1, "{seen:?}");
}

#[test]
fn a_card_pulled_while_typing_loses_no_letter() {
    pulled_while_typing(false);
}

#[test]
fn a_card_pulled_and_a_service_lost_while_typing_lose_no_letter() {
    pulled_while_typing(true);
}
