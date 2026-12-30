//! A card with far more programs than one page (host model).
use host_sim::{MemFs, Session, face};
use stdapps::launcher::{Launcher, MAX_APPS, View};
use stdapps::App;
use stdapps::ui::{Key, Lang, Theme};
use littledors_gui::ldf1::Ldf1Font;

fn xap() -> Vec<u8> {
    let mut b = b"LDM1\x01\x00\x40\x00\x01\x01\x01\x00".to_vec();
    b.resize(512, 0);
    b
}

/// `n` programs on the card; `long` gives each the largest sidecar.
fn card(n: usize, long: bool) -> MemFs {
    let mut fs = MemFs::product();
    fs.remove_tree("/sd");
    for d in ["/sd", "/sd/bin"] {
        fs.mkdir_p(d);
    }
    for i in 0..n {
        let mut text = format!("name=Program {i}\nname.ja=番組 {i}\nshort=P{i}\ncategory=games\ngenre=Kind {i}\nversion=1.{i}\n");
        if long {
            text += &format!("icon=hex:{}\ndesc={}\n", "00ffff00".repeat(32), "d".repeat(64));
        } else {
            text += "icon=game\n";
        }
        fs.file(&format!("/sd/bin/P{i:03}.XAP"), &xap());
        fs.file(&format!("/sd/bin/P{i:03}.xai"), text.as_bytes());
    }
    fs.with_home("/bin/launcher.xap")
}

fn start(fs: MemFs, f: &[u8]) -> Session<'_, Launcher> {
    Session::new(Launcher::new(), fs, f, Lang::Ja, Theme::LIGHT)
}

#[test]
fn a_hundred_programs_have_their_names_and_can_all_be_reached() {
    let f = face(false);
    let mut s = start(card(100, false), &f);
    for i in 0..100 {
        assert_eq!(s.app.display_name(&format!("p{i:03}.xap"), Lang::Ja), Some(format!("番組 {i}").as_str()));
        assert_eq!(s.app.display_name(&format!("p{i:03}.xap"), Lang::Vi), Some(format!("Program {i}").as_str()));
    }
    assert_eq!(s.app.sd_counts().0, 100);
    s.key(Key::F(2));
    assert_eq!(s.app.view(), View::Apps);
    let mut seen = std::collections::BTreeSet::new();
    for _ in 0..140 {
        seen.insert(s.app.selected_key().as_str().to_string());
        s.key(Key::Right);
    }
    assert!((0..100).all(|i| seen.contains(&format!("p{i:03}.xap"))), "{} seen", seen.len());
    s.key(Key::End);
    s.screen.save("sysmgr-many-apps-ja");
    s.key(Key::F(6));
    s.key(Key::End);
    assert_eq!(s.app.selected_key().as_str(), "p099.xap");
    s.screen.save("sysmgr-many-games-ja");
    s.key(Key::F(5));
    s.key(Key::End);
    s.screen.save("sysmgr-many-list-ja");
    s.key(Key::Enter);
    assert!(s.exited);
}

#[test]
fn a_full_pool_leaves_out_descriptions_and_never_names() {
    let f = face(false);
    let s = start(card(115, true), &f);
    for i in 0..115 {
        assert_eq!(s.app.display_name(&format!("p{i:03}.xap"), Lang::Ja), Some(format!("番組 {i}").as_str()), "{i}");
    }
}

#[test]
fn more_programs_than_the_list_holds_do_no_harm() {
    let f = face(false);
    for look in [Theme::LIGHT, Theme::MONO] {
        let mut s = Session::new(Launcher::new(), card(MAX_APPS + 40, true), &f, Lang::En, look);
        for v in [2, 6, 5, 1] {
            s.keys(&[Key::F(v), Key::End, Key::Left, Key::Home, Key::Right]);
        }
        assert!(s.app.origin("calc.xap") == Some(false), "the internal ones stay");
        assert!(usize::from(s.app.sd_counts().0) < MAX_APPS);
    }
}

#[test]
fn a_slow_card_never_holds_a_turn_for_long() {
    let f = face(false);
    let mut fs = card(100, false);
    fs.lag = 30;
    let ctx = stdapps::ui::Ctx { font: &Ldf1Font::open(&f, 2).unwrap(), lang: Lang::Ja, theme: Theme::LIGHT };
    let mut app = Launcher::new();
    app.start(&mut fs);
    assert!(fs.now < 600, "start took {} ms", fs.now);
    assert_eq!((app.origin("calc.xap"), app.origin("p000.xap")), (Some(false), None), "internal first");
    // Keys work while the card is read, and the user's choice stays.
    app.key(Key::F(2), &mut fs, &ctx);
    app.key(Key::Right, &mut fs, &ctx);
    let chosen = app.selected_key();
    let mut turns = 0;
    while app.busy() {
        let before = fs.now;
        app.tick(&mut fs, &ctx);
        assert!(fs.now - before < 150, "a turn took {} ms", fs.now - before);
        turns += 1;
        assert!(turns < 1000);
    }
    assert!(turns > 10);
    assert_eq!(app.sd_counts().0, 100);
    assert_eq!(app.display_name("p099.xap", Lang::Ja), Some("番組 99"));
    assert_eq!(app.selected_key().as_str(), chosen.as_str());
    assert_eq!(app.message_text(Lang::En), "");
}

#[test]
fn a_card_pulled_while_it_is_read_leaves_the_internal_programs() {
    let f = face(false);
    let font = Ldf1Font::open(&f, 2).unwrap();
    let ctx = stdapps::ui::Ctx { font: &font, lang: Lang::En, theme: Theme::LIGHT };
    let mut fs = card(100, false);
    fs.lag = 30;
    let mut app = Launcher::new();
    app.start(&mut fs);
    for _ in 0..5 {
        app.tick(&mut fs, &ctx);
    }
    assert!(app.busy());
    fs.remove_tree("/sd");
    fs.now += 1000;
    app.tick(&mut fs, &ctx);
    assert!(!app.busy());
    assert_eq!((app.origin("calc.xap"), app.origin("p000.xap"), app.sd_counts().0), (Some(false), None, 0));
}

#[test]
fn the_selection_saved_on_a_slow_card_comes_back() {
    let f = face(false);
    let mut fs = card(60, false);
    fs.next_app();
    let mut s = start(fs, &f);
    s.key(Key::F(2));
    while s.app.selected_key().as_str() != "p050.xap" {
        s.key(Key::Right);
    }
    s.key(Key::Enter);
    let mut fs = s.into_fs();
    fs.next_app();
    fs.exit_app(0);
    fs.next_app();
    fs.lag = 30;
    let s = start(fs, &f);
    assert_eq!(s.app.selected_key().as_str(), "p050.xap");
}
