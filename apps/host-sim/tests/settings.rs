//! APP-8: grid short names, unit-safe truncation, and the Settings page
//! (host model; the device is NOT exercised here).
use host_sim::{MemFs, Session, face};
use littledors_gui::ldf1::Ldf1Font;
use stdapps::launcher::{CATALOG, Launcher, STATE_PATH, View};
use stdapps::prefs::Prefs;
use stdapps::ui::{Ctx, Key, Lang, SCREEN_W, Theme};

const LANGS: [Lang; 3] = [Lang::En, Lang::Ja, Lang::Vi];

fn all_apps(writable: bool) -> MemFs {
    let mut fs = MemFs::sample(writable);
    for k in CATALOG {
        fs.file(&format!("/bin/{}", k.file), &[0; 2048]);
    }
    fs
}

#[test]
fn every_short_name_fits_one_grid_cell_without_an_ellipsis() {
    let room = SCREEN_W / 4 - 4;
    for compact in [false, true] {
        let bytes = face(compact);
        let font = Ldf1Font::open(&bytes, 2).unwrap();
        for lang in LANGS {
            let ctx = Ctx { font: &font, lang, theme: Theme::LIGHT };
            for k in CATALOG {
                let s = k.short[lang as usize];
                assert!(ctx.width(s) <= room, "{} {lang:?} compact={compact}: {s:?} is {} px", k.file, ctx.width(s));
            }
            // Built-in System tiles.
            for s in [["Command", "コマンド", "Lệnh"], ["Status", "状態", "Thông tin"], ["Prefs", "環境設定", "Tùy chọn"]] {
                assert!(ctx.width(s[lang as usize]) <= room, "{lang:?}: {:?}", s[lang as usize]);
            }
        }
    }
}

#[test]
fn manifest_short_name_is_the_grid_label_and_name_stays_formal() {
    let f = face(false);
    let mut fs = MemFs::sample(true);
    fs.file("/bin/weather.xap", &[0; 2048]);
    fs.file("/bin/weather.xai", "name=Weather Station\nshort=Weather\nshort.ja=気象\nname.ja=気象観測所\n".as_bytes());
    fs.file(STATE_PATH, b"view=apps\napps=weather.xap\n");
    let s = Session::new(Launcher::new(), fs, &f, Lang::Ja, Theme::LIGHT);
    assert_eq!(s.app.display_name("weather.xap", Lang::Ja), Some("気象観測所"));
    s.screen.save("sysmgr-shortname-ja");
}

fn open_settings(s: &mut Session<'_, Launcher>) {
    s.key(Key::F(4)); // System view
    s.key(Key::End); // Settings is the last built-in tile
    s.key(Key::Enter);
}

#[test]
fn settings_change_language_theme_and_start_view_live_and_save_them() {
    let f = face(false);
    let mut s = Session::new(Launcher::new(), all_apps(true), &f, Lang::En, Theme::LIGHT);
    open_settings(&mut s);
    s.screen.save("sysmgr-settings-en-color");
    s.key(Key::Right); // English -> 日本語
    assert_eq!(s.lang, Lang::Ja, "language applies at once");
    s.key(Key::Down);
    s.key(Key::Left); // Dark -> Mono (Dark, Light, Retro, Mono)
    assert_eq!(s.theme, Theme::MONO);
    s.keys(&[Key::Down, Key::Down, Key::Down]); // past icon grid and app order
    s.key(Key::Right); // start view Home -> Apps
    s.screen.save("sysmgr-settings-ja-mono");
    assert_eq!(s.reference_mismatch(), None);
    s.key(Key::Enter);
    let cfg = String::from_utf8(s.fs.data(STATE_PATH).unwrap().to_vec()).unwrap();
    for line in ["lang=ja", "theme=mono", "start=apps"] {
        assert!(cfg.lines().any(|l| l == line), "{line} missing in {cfg:?}");
    }
    assert_eq!(Prefs::parse(&cfg), Prefs { lang: Some(Lang::Ja), mono: Some(true) });
    // A new process reads them back.
    let again = Session::new(Launcher::new(), s.into_fs(), &f, Lang::En, Theme::LIGHT);
    assert_eq!((again.lang, again.theme), (Lang::Ja, Theme::MONO));
}

#[test]
fn settings_escape_restores_what_was_shown_and_saves_nothing() {
    let f = face(false);
    let mut s = Session::new(Launcher::new(), all_apps(true), &f, Lang::Vi, Theme::LIGHT);
    let before = s.fs.data(STATE_PATH).map(<[u8]>::to_vec);
    open_settings(&mut s);
    s.keys(&[Key::Right, Key::Down, Key::Left]);
    assert_eq!((s.lang, s.theme), (Lang::En, Theme::MONO));
    s.key(Key::Esc);
    assert_eq!((s.lang, s.theme), (Lang::Vi, Theme::LIGHT));
    assert_eq!(s.fs.data(STATE_PATH).map(<[u8]>::to_vec), before);
}

#[test]
fn settings_on_read_only_media_apply_for_the_session_only() {
    let f = face(false);
    let mut s = Session::new(Launcher::new(), all_apps(false), &f, Lang::En, Theme::LIGHT);
    open_settings(&mut s);
    s.key(Key::Right);
    s.key(Key::Enter);
    assert_eq!(s.lang, Lang::Ja);
    assert!(s.fs.data(STATE_PATH).is_none_or(|d| !String::from_utf8_lossy(d).contains("lang=")));
    s.screen.save("sysmgr-settings-readonly-ja");
}

#[test]
fn clear_favorites_needs_enter_to_take_effect() {
    let f = face(false);
    let mut fs = all_apps(true);
    fs.file(STATE_PATH, b"view=home\nfav=calc.xap\nfav=files.xap\n");
    let mut s = Session::new(Launcher::new(), fs, &f, Lang::En, Theme::LIGHT);
    open_settings(&mut s);
    s.keys(&[Key::Up, Key::Right]); // the last row: mark
    s.key(Key::Esc); // cancel
    let cfg = String::from_utf8_lossy(s.fs.data(STATE_PATH).unwrap()).to_string();
    assert!(cfg.contains("fav=calc.xap"));
    open_settings(&mut s);
    s.keys(&[Key::Up, Key::Right, Key::Down, Key::Enter]);
    let cfg = String::from_utf8_lossy(s.fs.data(STATE_PATH).unwrap()).to_string();
    assert!(!cfg.contains("fav="), "{cfg}");
}

#[test]
fn start_view_applies_at_boot_but_a_return_keeps_the_session() {
    let f = face(false);
    let mut fs = all_apps(true).with_home("/bin/launcher.xap");
    fs.file(STATE_PATH, b"view=home\nstart=system\n");
    assert_eq!(fs.next_app().as_deref(), Some("/bin/launcher.xap"));
    let s = Session::new(Launcher::new(), fs, &f, Lang::En, Theme::LIGHT);
    assert_eq!(s.app.view(), View::System, "boot uses start=");
    // Old contract (no lifecycle): the saved view= is kept.
    let mut fs = all_apps(true);
    fs.file(STATE_PATH, b"view=apps\nstart=system\n");
    let s = Session::new(Launcher::new(), fs, &f, Lang::En, Theme::LIGHT);
    assert_eq!(s.app.view(), View::Apps);
}

#[test]
fn prefs_load_reads_the_shared_file() {
    let mut fs = MemFs::sample(true);
    fs.file(STATE_PATH, b"view=home\nlang=vi\ntheme=color\n");
    assert_eq!(Prefs::load(&mut fs), Prefs { lang: Some(Lang::Vi), mono: Some(false) });
    assert_eq!(Prefs::load(&mut MemFs::sample(true)), Prefs::default());
}
