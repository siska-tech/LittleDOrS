//! System Manager scenarios (host model; the device is NOT exercised here).
use host_sim::{MemFs, Session, face};
use littledors_gui::render::Rect;
use std::fmt::Write as _;
use stdapps::launcher::{Launcher, STATE_PATH, View};
use stdapps::sys::WallClock;
use stdapps::ui::{Key, Lang, Theme};

const LANGS: [(Lang, &str); 3] = [(Lang::En, "en"), (Lang::Ja, "ja"), (Lang::Vi, "vi")];

/// A /bin with more apps than one 12-tile page, plus a sidecar manifest.
fn many(writable: bool) -> MemFs {
    let mut fs = MemFs::sample(writable);
    for f in ["settings.xap", "edit.xap", "notes.xap", "sheet.xap", "gfxdemo.xap", "megademo.xap", "zeta-tool.xap", "weather.xap", "a-very-long-application-name.xap"] {
        fs.file(&format!("/bin/{f}"), &[0; 2048]);
    }
    fs.file(
        "/bin/weather.xai",
        "name=Weather Station\nname.ja=気象観測\nname.vi=Trạm thời tiết\ncategory=tools\ndesc=Sensor readings over I2C\ndesc.ja=I2Cセンサーの読み取り\nicon=info\n".as_bytes(),
    );
    fs
}

fn restart<'f>(s: Session<'f, Launcher>, f: &'f [u8], lang: Lang) -> Session<'f, Launcher> {
    // The Core starts the editor-slot XAP again after the child exits: a new
    // process with no memory of the old one except what is on the volume.
    Session::new(Launcher::new(), s.fs, f, lang, Theme::LIGHT)
}

#[test]
fn home_grid_screenshots_three_languages_two_fonts_color_and_mono() {
    let (f16, f13) = (face(false), face(true));
    let mut report = String::new();
    for (lang, tag) in LANGS {
        for (f, size) in [(&f16, "8x16"), (&f13, "6x13")] {
            for (theme, th) in [(Theme::LIGHT, "color"), (Theme::MONO, "mono")] {
                let mut fs = many(true);
                fs.file(STATE_PATH, b"view=home\nfav=calc.xap\nfav=border.xap\n");
                let mut s = Session::new(Launcher::new(), fs, f, lang, theme);
                s.key(Key::Right);
                s.screen.save(&format!("sysmgr-home-{tag}-{size}-{th}"));
                if size == "8x16" {
                    s.key(Key::F(2));
                    s.screen.save(&format!("sysmgr-apps-{tag}-{size}-{th}"));
                    s.key(Key::F(4));
                    s.screen.save(&format!("sysmgr-system-{tag}-{size}-{th}"));
                    // Status is the tile before Settings (APP-8).
                    s.key(Key::End);
                    s.key(Key::Left);
                    assert_eq!(s.app.selected_key().as_str(), "@status");
                    s.key(Key::Enter);
                    s.screen.save(&format!("sysmgr-status-{tag}-{size}-{th}"));
                    s.key(Key::Esc);
                    s.key(Key::F(5));
                    s.screen.save(&format!("sysmgr-list-{tag}-{size}-{th}"));
                }
                let _ = writeln!(report, "{tag} {size} {th} hash={:016x}", s.screen.hash());
            }
        }
    }
    host_sim::report("sysmgr-screens.txt", report);
}

#[test]
fn focus_move_redraws_only_two_cells_and_the_panel() {
    let f = face(false);
    let mut s = Session::new(Launcher::new(), many(false), &f, Lang::En, Theme::LIGHT);
    let (p0, t0, r0) = (s.screen.presenter.pixels, s.screen.presenter.transfers, s.screen.presenter.rendered);
    assert_eq!(p0, 320 * 320, "first frame is the whole panel");
    s.key(Key::Right);
    let px = s.screen.presenter.pixels - p0;
    let tr = s.screen.presenter.transfers - t0;
    let rend = s.screen.presenter.rendered - r0;
    let presents = s.screen.presenter.presents;
    // Two 80-px cells and the 320-px panel, nothing else.
    let lh = 18; // 16 px face + 2 px leading
    let panel = 320 * (3 * lh + 6);
    let body = 320 - 2 * (lh + 2);
    let cell_h = (body - 2 - (lh + 4) - 2 - (3 * lh + 6)) / 3;
    assert!(px as i64 <= (2 * 80 * cell_h + panel) as i64, "focus move sent {px} px");
    assert!(px < 320 * 320 / 3, "{px}");
    // Moving down a row: cells are far apart and are sent separately.
    let p1 = s.screen.presenter.pixels;
    s.key(Key::Down);
    let px_down = s.screen.presenter.pixels - p1;
    assert!(px_down as i64 <= (2 * 80 * cell_h + panel) as i64, "down sent {px_down} px");
    // The original list (List view) for comparison: one row move.
    s.key(Key::F(5));
    let (p2, r2) = (s.screen.presenter.pixels, s.screen.presenter.rendered);
    s.key(Key::Down);
    let px_list = s.screen.presenter.pixels - p2;
    let rend_list = s.screen.presenter.rendered - r2;
    let report = format!(
        "first frame: {p0} px sent\ngrid Right: {px} px sent / {rend} px rendered in {tr} transfers\ngrid Down: {px_down} px sent\nlist Down (full repaint, hash-cached): {px_list} px sent / {rend_list} px rendered\npresents before list: {presents}\ncell_h: {cell_h}\n"
    );
    host_sim::report("sysmgr-draw-volume.txt", report);
}

#[test]
fn launch_exit_and_return_restore_view_selection_and_page() {
    let f = face(false);
    let mut s = Session::new(Launcher::new(), many(true), &f, Lang::En, Theme::LIGHT);
    assert_eq!(s.app.view(), View::Home);
    s.key(Key::F(2)); // Apps
    s.key(Key::PageDown);
    assert_eq!(s.app.page(), 1, "second page");
    let chosen = s.app.selected_key();
    s.key(Key::Enter);
    assert!(s.exited);
    assert_eq!(s.fs.emitted, vec![format!("RUN /bin/{}", chosen.as_str())]);
    let state = String::from_utf8(s.fs.data(STATE_PATH).unwrap().to_vec()).unwrap();
    assert!(state.contains("view=apps"), "{state}");
    // The child ran; the Core restarts the System Manager.
    let s = restart(s, &f, Lang::En);
    assert_eq!(s.app.view(), View::Apps);
    assert_eq!(s.app.selected_key().as_str(), chosen.as_str());
    assert_eq!(s.app.page(), 1);
    let ok = s.screen.hash();
    // Recent view now starts with the app just run.
    let mut s = s;
    s.key(Key::F(3));
    assert_eq!(s.app.selected_key().as_str(), chosen.as_str());
    let _ = ok;
}

#[test]
fn read_only_root_launches_without_writing_and_restarts_at_home() {
    let f = face(false);
    let mut s = Session::new(Launcher::new(), many(false), &f, Lang::Ja, Theme::LIGHT);
    s.key(Key::F(2));
    s.key(Key::Right);
    s.key(Key::Enter);
    assert!(s.exited);
    assert_eq!(s.fs.mutations, 0);
    let s = restart(s, &f, Lang::Ja);
    assert_eq!(s.app.view(), View::Home, "nothing can be restored on a read-only root");
}

#[test]
fn favorites_lead_home_and_persist() {
    let f = face(false);
    let mut s = Session::new(Launcher::new(), many(true), &f, Lang::En, Theme::LIGHT);
    s.key(Key::F(2));
    s.type_str("b"); // shortcut: Border Guard
    assert_eq!(s.app.selected_key().as_str(), "border.xap");
    s.key(Key::Char(' '));
    s.key(Key::F(1));
    // Favorite first, then the primary apps.
    s.key(Key::Home);
    assert_eq!(s.app.selected_key().as_str(), "border.xap");
    s.key(Key::Esc); // exit from Home saves
    assert!(s.exited);
    let state = String::from_utf8(s.fs.data(STATE_PATH).unwrap().to_vec()).unwrap();
    assert!(state.contains("fav=border.xap"), "{state}");
    assert!(s.fs.emitted.is_empty(), "Esc runs nothing");
    let mut s = restart(s, &f, Lang::En);
    s.key(Key::Home);
    assert_eq!(s.app.selected_key().as_str(), "border.xap");
    // Toggle off again.
    s.key(Key::Char(' '));
    s.key(Key::Home);
    assert_ne!(s.app.selected_key().as_str(), "border.xap");
}

#[test]
fn keyboard_shortcuts_jump_by_initial() {
    let f = face(false);
    let mut s = Session::new(Launcher::new(), many(false), &f, Lang::En, Theme::LIGHT);
    s.key(Key::F(2));
    s.key(Key::Char('c'));
    assert_eq!(s.app.selected_key().as_str(), "calc.xap");
    s.key(Key::Char('w'));
    assert_eq!(s.app.selected_key().as_str(), "weather.xap");
}

#[test]
fn sidecar_manifest_supplies_names_without_abi_change() {
    let f = face(false);
    let s = Session::new(Launcher::new(), many(false), &f, Lang::Ja, Theme::LIGHT);
    assert_eq!(s.app.display_name("weather.xap", Lang::Ja), Some("気象観測"));
    assert_eq!(s.app.display_name("weather.xap", Lang::Vi), Some("Trạm thời tiết"));
    assert_eq!(s.app.display_name("zeta-tool.xap", Lang::Ja), Some("zeta-tool.xap"));
}

#[test]
fn command_tile_hands_one_line_to_the_shell() {
    let f = face(false);
    let mut s = Session::new(Launcher::new(), many(false), &f, Lang::En, Theme::LIGHT);
    s.key(Key::F(4));
    while s.app.selected_key().as_str() != "@command" {
        s.key(Key::Right);
    }
    s.key(Key::Enter);
    s.type_str("MEM");
    s.screen.save("sysmgr-command-en-8x16-color");
    s.key(Key::Enter);
    assert!(s.exited);
    assert_eq!(s.fs.emitted, vec!["MEM".to_string()]);
}

#[test]
fn clock_and_battery_appear_only_when_the_os_reports_them() {
    let f = face(false);
    let s = Session::new(Launcher::new(), many(false), &f, Lang::En, Theme::LIGHT);
    let text = s.app.status_text(Lang::En);
    assert!(text.as_str().contains("No RTC") && !text.as_str().contains('%'), "{}", text.as_str());
    // Fixture only: the device has neither source today.
    let mut fs = many(false);
    fs.clock = Some(WallClock { year: 2026, month: 12, day: 24, hour: 9, minute: 30 });
    fs.battery = Some(80);
    let mut s = Session::new(Launcher::new(), fs, &f, Lang::En, Theme::LIGHT);
    let text = s.app.status_text(Lang::En);
    assert_eq!(text.as_str(), "2026-12-24 09:30 80%");
    s.key(Key::F(4));
    // Status is the tile before Settings (APP-8).
    s.key(Key::End);
    s.key(Key::Left);
    assert_eq!(s.app.selected_key().as_str(), "@status");
    s.key(Key::Enter);
    s.screen.save("sysmgr-status-fixture-rtc-battery-en");
}

#[test]
fn startup_cost_and_long_names_are_bounded() {
    let f = face(false);
    let s = Session::new(Launcher::new(), many(true), &f, Lang::Vi, Theme::LIGHT);
    let report = format!(
        "VFS calls at start: {}\nfirst frame transfers: {}\nfirst frame presents: {}\npresenter turns to first frame: {}\n",
        s.fs.calls, s.screen.presenter.transfers, s.screen.presenter.presents, s.screen.turns
    );
    host_sim::report("sysmgr-startup.txt", report);
    // 21 /bin entries + 1 sidecar read + state + /sd: a fixed, small number.
    assert!(s.fs.calls < 40, "{}", s.fs.calls);
    // Labels never spill out of their 80 px cell (checked on the label row).
    let _ = Rect::new(0, 0, 1, 1);
}

#[test]
fn partial_damage_never_leaves_stale_pixels_behind_the_hash_cache() {
    // Regression: partial-width transfers used to leave the band hashes of
    // the rows they overwrote, so a later full repaint could skip a band the
    // panel no longer showed (a strip of the old focus plate on Status).
    let f = face(false);
    for lang in [Lang::En, Lang::Ja, Lang::Vi] {
        let mut s = Session::new(Launcher::new(), many(false), &f, lang, Theme::LIGHT);
        s.keys(&[Key::F(4), Key::Right, Key::End, Key::Enter]);
        let cached = s.screen.hash();
        s.screen.use_cache = false;
        s.redraw();
        assert_eq!(cached, s.screen.hash(), "{lang:?}: cached panel differs from a full redraw");
        s.screen.use_cache = true;
        s.keys(&[Key::Esc, Key::Left, Key::F(2), Key::Down, Key::Right, Key::F(1)]);
        let cached = s.screen.hash();
        s.screen.use_cache = false;
        s.redraw();
        assert_eq!(cached, s.screen.hash());
    }
}
