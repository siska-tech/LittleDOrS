//! System Manager 2.0 on the host model (no hardware evidence).
mod common;
use common::*;
use host_sim::{MemFs, Session, face};
use littledors_gui::render::Rect;
use stdapps::launcher::saver::Kind;
use stdapps::launcher::skin::{Look, Skin};
use stdapps::launcher::{Launcher, STATE_PATH, Sleep, View};
use stdapps::ui::{Key, Lang, Theme};

const MIN: u64 = 60_000;

fn cfg(s: &Session<Launcher>) -> String {
    String::from_utf8(s.fs.data(STATE_PATH).unwrap().to_vec()).unwrap()
}

#[test]
fn f_keys_keep_their_views_and_f6_and_tab_reach_games() {
    let f = face(false);
    let mut s = session(media(true, true), "", &f);
    for (k, v) in [(1, View::Home), (2, View::Apps), (3, View::Recent), (4, View::System), (5, View::List), (6, View::Games)] {
        s.key(Key::F(k));
        assert_eq!(s.app.view(), v, "F{k}");
    }
    s.key(Key::F(1));
    for v in [View::Apps, View::Games, View::Recent, View::System, View::List, View::Home] {
        s.key(Key::Tab);
        assert_eq!(s.app.view(), v);
    }
}

#[test]
fn games_come_from_metadata_only() {
    let f = face(false);
    let mut fs = media(true, true);
    // A game nobody knows, on the internal volume.
    fs.file("/bin/newgame.xap", &[0; 512]);
    fs.file("/bin/newgame.xai", b"name=New Game\ncategory=games\n");
    let mut s = session(fs, "", &f);
    s.key(Key::F(6));
    let mut seen = Vec::new();
    for _ in 0..12 {
        let k = s.app.selected_key().as_str().to_string();
        if !seen.contains(&k) {
            seen.push(k);
        }
        s.key(Key::Right);
        assert_eq!(s.reference_mismatch(), None);
    }
    assert_eq!(seen.len(), 7, "{seen:?}");
    assert!(seen.contains(&"newgame.xap".to_string()));
    // Without a card only that one is left, and nothing breaks.
    s.fs.remove_tree("/sd");
    s.fs.now += 2000;
    s.settle();
    assert_eq!(s.app.selected_key().as_str(), "newgame.xap");
    assert_eq!(s.reference_mismatch(), None);
}

#[test]
fn a_start_without_card_art_or_pool_works() {
    let f = face(false);
    for pool in [false, true] {
        let mut fs = MemFs::new(true);
        fs.mkdir_p("/bin");
        fs.mkdir_p("/etc");
        fs.file("/bin/calc.xap", &[0; 64]);
        let app = if pool { launcher() } else { Launcher::new() };
        let mut s = Session::new(app, fs, &f, Lang::En, Theme::LIGHT);
        for k in 1..=6 {
            s.key(Key::F(k));
            assert_eq!(s.reference_mismatch(), None);
        }
    }
    // Art on the card but no memory for it: icons only, no file is opened.
    let mut s = Session::new(Launcher::new(), media(true, true), &f, Lang::En, Theme::LIGHT);
    let calls = s.fs.calls;
    s.key(Key::F(6));
    assert_eq!(s.fs.calls, calls);
}

#[test]
fn damaged_art_falls_back_and_is_not_read_again() {
    let f = face(false);
    let good = media(true, true).data("/sd/bin/breeze.lda").unwrap().to_vec();
    let mut foreign = good.clone();
    foreign[4] = 0;
    for bad in [&good[..0], &good[..10], &good[..300], &good[..9000], &foreign[..]] {
        let mut fs = media(true, true);
        fs.file("/sd/bin/breeze.lda", bad);
        let mut s = session(fs, "view=games\ngames=breeze.xap\n", &f);
        assert_eq!(s.app.selected_key().as_str(), "breeze.xap");
        assert_eq!(s.reference_mismatch(), None, "{} B", bad.len());
        let calls = s.fs.calls;
        s.settle();
        assert_eq!(s.fs.calls, calls);
        // The others still show theirs.
        s.key(Key::Right);
        assert_eq!(s.reference_mismatch(), None);
    }
}

#[test]
fn a_card_pulled_while_art_loads_does_no_harm() {
    let f = face(false);
    for ticks in [1, 3, 9, 20, 30] {
        let mut s = session(media(true, true), "", &f);
        let ctx = stdapps::ui::Ctx { font: &littledors_gui::ldf1::Ldf1Font::open(&f, 2).unwrap(), lang: Lang::En, theme: Theme::LIGHT };
        use stdapps::App;
        s.app.key(Key::F(6), &mut s.fs, &ctx);
        for _ in 0..ticks {
            s.app.tick(&mut s.fs, &ctx);
        }
        s.fs.remove_tree("/sd");
        s.redraw();
        s.fs.now += 1500;
        s.redraw();
        s.key(Key::F(1));
        assert_eq!(s.reference_mismatch(), None);
    }
}

#[test]
fn idle_draws_and_reads_nothing_in_every_theme_and_view() {
    let f = face(false);
    for theme in ["skin=dark", "skin=light", "skin=retro", "theme=mono"] {
        let mut s = session(media(true, true), &format!("{theme}\n{FAVS}"), &f);
        for k in 1..=6 {
            s.key(Key::F(k));
            let (px, turns) = (s.screen.presenter.pixels, s.screen.presenter.transfers);
            for _ in 0..200 {
                s.settle();
            }
            assert_eq!((s.screen.presenter.pixels, s.screen.presenter.transfers), (px, turns), "{theme} F{k}");
        }
    }
}

#[test]
fn saver_then_black_then_the_first_key_only_wakes() {
    let f = face(false);
    let mut s = session(media(true, true), FAVS, &f);
    s.keys(&[Key::F(2), Key::Down, Key::Right]);
    let (hash, key) = (s.screen.hash(), s.app.selected_key());
    // Uptime is on screen, so start and end within the same shown minute.
    s.fs.now += 5 * MIN - 1000;
    s.settle();
    assert_eq!(s.app.sleep(), Sleep::Awake);
    s.fs.now += 2000;
    s.settle();
    assert_eq!(s.app.sleep(), Sleep::Saver(false));
    let calls = s.fs.calls;
    for _ in 0..50 {
        s.fs.now += 200;
        s.settle();
        assert_eq!(s.reference_mismatch(), None);
    }
    s.fs.now += 5 * MIN;
    s.settle();
    assert_eq!(s.app.sleep(), Sleep::Black);
    assert_eq!(s.screen.count(Rect::new(0, 0, 320, 320), |p| p != (0, 0, 0)), 0);
    let px = s.screen.presenter.pixels;
    for _ in 0..500 {
        s.fs.now += 1000;
        s.settle();
    }
    assert_eq!(s.screen.presenter.pixels, px, "black sends nothing");
    assert_eq!(s.fs.calls, calls, "and reads nothing");
    s.key(Key::Enter);
    assert!(!s.exited && s.fs.emitted.is_empty(), "the waking key starts no app");
    assert_eq!(s.app.sleep(), Sleep::Awake);
    assert_eq!(s.app.selected_key().as_str(), key.as_str());
    assert_eq!(s.reference_mismatch(), None);
    // The same picture but for the uptime.
    s.fs.now = 0;
    s.fs.now += 1;
    s.redraw();
    assert_eq!(s.screen.hash(), hash);
    s.key(Key::Enter);
    assert!(s.exited, "the next one does");
}

#[test]
fn protection_can_be_off_and_the_minutes_are_kept() {
    let f = face(false);
    let mut s = session(media(true, true), "saver=plasma,0,0,eco\n", &f);
    s.fs.now += 600 * MIN;
    s.settle();
    assert_eq!(s.app.sleep(), Sleep::Awake);
    // Black without a saver first.
    let mut s = session(media(true, true), "saver=plasma,0,5,eco\n", &f);
    s.fs.now += 5 * MIN;
    s.settle();
    assert_eq!(s.app.sleep(), Sleep::Black);
    // Nonsense in the file means the defaults.
    let s = session(media(true, true), "saver=what,7,x\n", &f);
    let d = stdapps::launcher::Set::DEFAULT;
    assert_eq!(s.app.settings(), d);
}

#[test]
fn preview_returns_to_the_page_and_changes_are_saved() {
    let f = face(false);
    let mut s = session(media(true, true), "", &f);
    s.keys(&[Key::F(4), Key::End, Key::Enter]);
    s.keys(&[Key::Down, Key::Down, Key::Right, Key::Down, Key::Right, Key::Down, Key::Down, Key::Right]);
    s.keys(&[Key::Right, Key::Right, Key::Down, Key::Right]); // Plasma, 10 min
    s.key(Key::Char('p'));
    assert_eq!(s.app.sleep(), Sleep::Saver(true));
    for _ in 0..40 {
        s.fs.now += 200;
        s.settle();
    }
    assert_eq!(s.reference_mismatch(), None);
    s.key(Key::Esc);
    assert_eq!(s.app.sleep(), Sleep::Awake);
    assert_eq!(s.reference_mismatch(), None);
    s.keys(&[Key::Esc, Key::Enter]);
    let c = cfg(&s);
    for l in ["grid=compact", "order=name", "saver=plasma,10,10,eco"] {
        assert!(c.lines().any(|x| x == l), "{l}: {c}");
    }
    let s = session(s.into_fs(), &c, &f);
    let set = s.app.settings();
    assert!(set.compact && set.order == 1 && set.saver == Kind::Plasma);
}

/// Every saver, in every motion level: dim, sparse enough, never the same
/// lit pixel for long, and cheap per step.
#[test]
fn savers_are_dim_and_leave_no_pixel_lit() {
    let f = face(false);
    let mut report = String::from("saver,level,max_channel,longest_lit_s,mean_px_per_s,max_px_per_step\n");
    for kind in ["stars", "logo", "plasma", "aurora", "orbit", "clock"] {
        for (level, period) in [("eco", 200u64), ("showcase", 40)] {
            let mut s = session(media(true, true), &format!("saver={kind},1,0,{level}\n"), &f);
            s.fs.now += MIN;
            s.settle();
            assert_eq!(s.app.sleep(), Sleep::Saver(false), "{kind}");
            let (mut since, mut longest, mut bright, mut step_max) = (vec![0u64; 320 * 320], 0, 0, 0);
            let steps = 1500;
            let first = s.screen.presenter.pixels;
            let t0 = s.fs.now;
            for n in 0..steps {
                let p = s.screen.presenter.pixels;
                s.fs.now += period;
                s.settle();
                step_max = step_max.max(s.screen.presenter.pixels - p);
                if n % 5 == 0 {
                    for y in 0..320 {
                        for x in 0..320 {
                            let (r, g, b) = s.screen.rgb(x, y);
                            let m = r.max(g).max(b);
                            bright = bright.max(m);
                            // "Lit": clearly above the dark end of the ramps.
                            let i = y * 320 + x;
                            if m > 48 {
                                if since[i] == 0 {
                                    since[i] = s.fs.now;
                                }
                                longest = longest.max(s.fs.now - since[i]);
                            } else {
                                since[i] = 0;
                            }
                        }
                    }
                }
            }
            assert_eq!(s.reference_mismatch(), None, "{kind}");
            let rate = (s.screen.presenter.pixels - first) * 1000 / (s.fs.now - t0);
            report += &format!("{kind},{level},{bright},{:.1},{rate},{step_max}\n", longest as f64 / 1000.0);
            assert!(bright <= 160, "{kind}: {bright}");
            assert!(longest <= 120_000, "{kind} {level}: lit {longest} ms");
            assert!(step_max <= 320 * 32, "{kind}: {step_max} px");
        }
    }
    let dir = host_sim::repo().join("target/reports");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("savers.csv"), report).unwrap();
}

#[test]
fn the_session_copy_fits_with_every_setting_changed() {
    let f = face(false);
    // A read-only root: the 192 B session copy is all there is.
    let fs = media(false, true).with_home("/bin/launcher.xap");
    let mut fs = fs;
    fs.next_app();
    let mut s = session(fs, "", &f);
    s.keys(&[Key::F(4), Key::End, Key::Enter, Key::Right, Key::Down, Key::Right, Key::Down, Key::Right, Key::Down, Key::Right, Key::Down, Key::Right, Key::Down, Key::Right]);
    s.keys(&[Key::Right, Key::Down, Key::Right, Key::Down, Key::Right, Key::Down, Key::Right, Key::Esc, Key::Enter]);
    let set = s.app.settings();
    s.keys(&[Key::F(6), Key::Right]);
    let (view, app) = (s.app.view(), s.app.selected_key());
    s.key(Key::Enter);
    assert!(s.exited);
    let mut fs = s.into_fs();
    fs.exit_app(0);
    fs.next_app();
    fs.exit_app(0);
    assert_eq!(fs.next_app().as_deref(), Some("/bin/launcher.xap"));
    let s = Session::new(launcher(), fs, &f, Lang::En, Theme::LIGHT);
    assert_eq!(s.app.settings(), set);
    assert_eq!((s.app.view(), s.app.selected_key().as_str()), (view, app.as_str()));
    assert_eq!(s.lang, Lang::Ja);
}

#[test]
fn order_and_density_change_only_the_arrangement() {
    let f = face(false);
    let all = |c: &str| {
        let mut s = session(media(true, false), &format!("view=apps\n{c}"), &f);
        s.key(Key::Home);
        let mut v = vec![s.app.selected_key().as_str().to_string()];
        loop {
            s.key(Key::Right);
            let k = s.app.selected_key().as_str().to_string();
            if v.last() == Some(&k) {
                return v;
            }
            v.push(k);
        }
    };
    let usual = all("");
    assert_eq!(all("grid=compact\n"), usual);
    let mut name = all("order=name\n");
    assert_ne!(name, usual);
    name.sort();
    let mut u = usual;
    u.sort();
    assert_eq!(name, u);
}

fn luma(c: u32) -> f64 {
    let ch = |s: u32| {
        let v = f64::from(c >> s & 255) / 255.0;
        if v <= 0.03928 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
    };
    0.2126 * ch(16) + 0.7152 * ch(8) + 0.0722 * ch(0)
}

#[test]
fn text_colours_have_enough_contrast() {
    let ratio = |a: u32, b: u32| {
        let (a, b) = (luma(a), luma(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    };
    for look in Look::ALL {
        let s: &Skin = look.skin();
        for bg in s.panel {
            for (n, c) in [("fg", s.fg), ("dim", s.dim), ("off", s.off), ("error", s.error), ("accent", s.accent)] {
                assert!(ratio(c, bg) >= 4.5, "{look:?} {n}: {:.2}", ratio(c, bg));
            }
        }
        for (a, b) in [(s.ink, s.pill[0]), (s.ink, s.pill[1]), (s.on_select[0], s.select[0]), (s.on_select[1], s.select[0]), (s.keycap[1], s.keycap[0])] {
            assert!(ratio(a, b) >= 4.5, "{look:?} {a:06x} on {b:06x}: {:.2}", ratio(a, b));
        }
    }
}

#[test]
fn a_focus_move_stays_a_small_update() {
    let f = face(false);
    let mut out = String::from("theme,view,px,transfers\n");
    for theme in ["dark", "light", "retro"] {
        let mut s = session(media(true, true), &format!("skin={theme}\n{FAVS}"), &f);
        for (k, name) in [(1, "home"), (6, "games"), (3, "recent"), (4, "system"), (5, "list")] {
            s.key(Key::F(k));
            let (px, tr) = (s.screen.presenter.pixels, s.screen.presenter.transfers);
            s.key(if matches!(k, 3 | 5) { Key::Down } else { Key::Right });
            let (px, tr) = (s.screen.presenter.pixels - px, s.screen.presenter.transfers - tr);
            out += &format!("{theme},{name},{px},{tr}\n");
            // Games also replaces the 320 x 112 title band; this harness
            // reads all of it before it draws, so the rectangles merge.
            let limit = if k == 6 { 72_000 } else { 30_000 };
            assert!(px <= limit, "{theme} {name}: {px}");
            assert_eq!(s.reference_mismatch(), None);
        }
    }
    let dir = host_sim::repo().join("target/reports");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("focus-damage.csv"), out).unwrap();
}

#[test]
fn sounds_are_off_by_default_optional_and_always_given_back() {
    let f = face(false);
    let with = |taken| Some(host_sim::MockAudio { taken, ..Default::default() });
    // Off: audio is never touched.
    let mut fs = media(true, true);
    fs.audio = with(false);
    let mut s = session(fs, "", &f);
    s.keys(&[Key::Right, Key::F(6), Key::Right]);
    assert_eq!(s.fs.audio.as_ref().unwrap().acquired, 0);
    // Turned on in the settings.
    s.keys(&[Key::F(4), Key::End, Key::Enter]);
    s.keys(&[Key::Down; 6]);
    s.keys(&[Key::Right, Key::Enter, Key::F(1), Key::Right]);
    assert!(cfg(&s).contains("sound=on"));
    let a = s.fs.audio.as_ref().unwrap();
    assert!(a.starts >= 2 && a.samples.iter().any(|&v| v.unsigned_abs() > 2000));
    assert!(a.samples.iter().all(|&v| v.unsigned_abs() <= 8192), "quarter scale at most");
    assert_eq!(a.session, None, "released when quiet");
    // Silent while protected, and released before another app runs.
    s.fs.now += 5 * MIN;
    s.settle();
    let n = s.fs.audio.as_ref().unwrap().acquired;
    s.key(Key::Right);
    assert_eq!(s.fs.audio.as_ref().unwrap().acquired, n, "the waking key is silent");
    s.key(Key::Enter);
    assert!(s.exited && s.fs.audio.as_ref().unwrap().session.is_none());
    // Taken by someone else, or no audio at all: everything else works.
    for audio in [with(true), None] {
        let mut fs = media(true, true);
        let none = audio.is_none();
        fs.audio = audio;
        let mut s = session(fs, "sound=on\n", &f);
        s.keys(&[Key::Right, Key::F(6), Key::Right, Key::Enter]);
        assert!(s.exited && (none || s.fs.audio.as_ref().unwrap().starts == 0));
    }
}

/// Found by the random key run: the title band did not follow the focus in
/// Mono, which has no art to announce the change.
#[test]
fn the_title_band_follows_the_focus_in_every_theme() {
    let f = face(false);
    for look in ["", "skin=light\n", "skin=retro\n", "theme=mono\n"] {
        let mut s = session(media(true, true), look, &f);
        s.key(Key::F(6));
        for k in [Key::Right, Key::Left, Key::Down, Key::Up, Key::End, Key::Left, Key::Home, Key::Right].repeat(3) {
            s.key(k);
            assert_eq!(s.reference_mismatch(), None, "{look} {k:?} {}", s.app.selected_key().as_str());
        }
    }
}

/// Found by the random key run: the notice about a pulled card stayed on
/// screen where the next key moved the focus only.
#[test]
fn the_notice_about_a_pulled_card_goes_away_completely() {
    let f = face(false);
    for page in 1..=6 {
        let mut s = session(media(true, true), FAVS, &f);
        s.keys(&[Key::F(page), Key::End]);
        s.fs.remove_tree("/sd");
        s.fs.now += 1500;
        s.settle();
        for k in [Key::Left, Key::Right, Key::Up] {
            s.key(k);
            assert_eq!(s.reference_mismatch(), None, "F{page} {k:?}");
        }
    }
}
