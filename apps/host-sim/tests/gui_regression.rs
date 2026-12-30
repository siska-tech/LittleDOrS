//! APP-7 pixel regression: after every key, the panel built from partial
//! (dirty-band, clipped) repaints must equal a full uncached repaint. This
//! covers the render fast paths (clip-once 1bpp blit, contiguous RGB565 fill),
//! the ASCII glyph index, and text drawing that skips glyphs outside the clip.
//! Each step is also compared with one unclipped full-frame paint, so a
//! defect shared by every band cannot cancel out. Host model only; the device is NOT exercised here.
use host_sim::{MemFs, Session, face};
use stdapps::App;
use stdapps::calc::Calc;
use stdapps::files::Files;
use stdapps::launcher::{Launcher, STATE_PATH};
use stdapps::ui::{Key, Lang, Theme};

const LANGS: [Lang; 3] = [Lang::En, Lang::Ja, Lang::Vi];
const THEMES: [Theme; 2] = [Theme::LIGHT, Theme::MONO];

fn check<A: App>(s: &mut Session<'_, A>, keys: &[Key], what: &str, one_shot: bool) -> usize {
    let mut checked = 0;
    for (i, &k) in keys.iter().enumerate() {
        s.key(k);
        if s.exited {
            break;
        }
        if let Some((x, y)) = s.reference_mismatch().filter(|_| one_shot) {
            panic!("{what}: step {i} ({k:?}) panel differs from a one-shot full-frame paint at ({x}, {y})");
        }
        let partial = s.screen.hash();
        s.screen.use_cache = false;
        s.redraw();
        s.screen.use_cache = true;
        assert_eq!(partial, s.screen.hash(), "{what}: step {i} ({k:?}) partial repaint differs from a full one");
        checked += 1;
    }
    checked
}

fn many() -> MemFs {
    let mut fs = MemFs::sample(true);
    for f in ["settings.xap", "edit.xap", "notes.xap", "sheet.xap", "gfxdemo.xap", "megademo.xap", "zeta-tool.xap", "a-very-long-application-name.xap"] {
        fs.file(&format!("/bin/{f}"), &[0; 2048]);
    }
    fs.file(STATE_PATH, b"view=home\nfav=calc.xap\n");
    fs
}

#[test]
fn launcher_partial_equals_full_in_every_language_theme_and_font() {
    // Focus moves (distant cells), inversion, page flips, Apps/System/list
    // views, the Status overlay and the status bar.
    let keys = [
        Key::Right, Key::Right, Key::Down, Key::End, Key::Home, Key::PageDown, Key::PageUp,
        Key::F(2), Key::Down, Key::Down, Key::Right, Key::F(4), Key::End, Key::Enter, Key::Esc,
        Key::F(5), Key::Down, Key::F(1), Key::Left,
    ];
    let (f16, f13) = (face(false), face(true));
    let mut n = 0;
    for lang in LANGS {
        for theme in THEMES {
            for f in [&f16, &f13] {
                let mut s = Session::new(Launcher::new(), many(), f, lang, theme);
                n += check(&mut s, &keys, &format!("launcher {lang:?}"), true);
            }
        }
    }
    assert!(n >= 100, "only {n} steps checked");
}

#[test]
fn files_partial_equals_full() {
    let keys = [Key::Down, Key::Down, Key::Enter, Key::Down, Key::Backspace, Key::End, Key::Home, Key::Tab, Key::Down, Key::Tab];
    let f = face(false);
    for lang in LANGS {
        for theme in THEMES {
            let mut s = Session::new(Files::new("/"), MemFs::sample(true), &f, lang, theme);
            check(&mut s, &keys, &format!("files {lang:?}"), true);
        }
    }
}

#[test]
fn calculator_partial_equals_full() {
    let mut keys: Vec<Key> = "12*sin(30)+1/3".chars().map(Key::Char).collect();
    keys.extend([Key::Enter, Key::Up, Key::Enter, Key::Backspace, Key::Esc, Key::Tab, Key::Tab, Key::Tab]);
    let f = face(false);
    for lang in LANGS {
        for theme in THEMES {
            let mut s = Session::new(Calc::new(), MemFs::sample(false), &f, lang, theme);
            check(&mut s, &keys, &format!("calc {lang:?}"), true);
        }
    }
}

#[test]
fn theme_and_language_change_repaint_matches_a_fresh_session() {
    // A runtime language/theme switch followed by a repaint must look exactly
    // like a session started in that language/theme.
    let f = face(false);
    for (lang, theme) in [(Lang::Ja, Theme::MONO), (Lang::Vi, Theme::LIGHT), (Lang::En, Theme::MONO)] {
        let mut s = Session::new(Launcher::new(), many(), &f, Lang::En, Theme::LIGHT);
        s.lang = lang;
        s.theme = theme;
        s.redraw();
        let fresh = Session::new(Launcher::new(), many(), &f, lang, theme);
        assert_eq!(s.screen.hash(), fresh.screen.hash(), "{lang:?}");
    }
}

#[test]
fn idle_clock_touches_only_the_changed_digits_once_a_minute() {
    // No RTC: the bar shows uptime at minute resolution. Seconds passing
    // send nothing; a new minute sends only the changed glyphs.
    let f = face(false);
    for lang in LANGS {
        let mut s = Session::new(Launcher::new(), many(), &f, lang, Theme::LIGHT);
        let p0 = s.screen.presenter.pixels;
        for _ in 0..30 {
            s.fs.now += 1_000;
            s.settle();
        }
        assert_eq!(s.screen.presenter.pixels, p0, "{lang:?}: seconds must not transfer");
        s.fs.now = 60_000;
        s.settle();
        let sent = s.screen.presenter.pixels - p0;
        assert!(sent > 0 && sent <= 2 * 8 * 16, "{lang:?}: minute change sent {sent} px");
        assert_eq!(s.reference_mismatch(), None, "{lang:?}");
        // Same width (0:01 -> 1:00), then wider (9:59 -> 10:00).
        for now in [3_600_000, 35_940_000, 36_000_000] {
            s.fs.now = now;
            s.settle();
            assert_eq!(s.reference_mismatch(), None, "{lang:?} at {now} ms");
        }
    }
}

#[test]
fn calculator_graph_and_programmer_partial_equals_full() {
    // APP-9: the plot (axis labels, automatic ticks), zoom, pan, trace,
    // table and the programmer pane, each step against the one-shot paint.
    // F10 4 = programmer, F10 3 = graphing (see scenarios.rs).
    let mut keys = vec![Key::F(10), Key::Char('4')];
    keys.extend("0x81 rol 1".chars().map(Key::Char));
    keys.extend([Key::Enter, Key::F(10), Key::Char('3'), Key::F(5)]);
    keys.extend([Key::Char('+'), Key::Char('+'), Key::Left, Key::Up, Key::Char('-'), Key::Char('-'), Key::Char('-')]);
    keys.extend([Key::F(4), Key::Right, Key::Right, Key::F(6), Key::Down, Key::F(5)]);
    let f = face(false);
    for lang in LANGS {
        for theme in THEMES {
            let mut s = Session::new(Calc::new(), MemFs::sample(false), &f, lang, theme);
            check(&mut s, &keys, &format!("calc graph {lang:?}"), true);
        }
    }
}

#[test]
fn graph_extreme_zoom_and_pan_stay_finite_and_paint() {
    // Zoom in until the window refuses (span below 1e-12 relative), then
    // out until the bounds would overflow, then pan: every window kept must
    // be finite and every frame must still match the one-shot paint.
    let f = face(false);
    let mut s = Session::new(Calc::new(), MemFs::sample(false), &f, Lang::En, Theme::LIGHT);
    for k in [Key::F(10), Key::Char('3'), Key::F(5)] {
        s.key(k);
    }
    let finite = |s: &Session<'_, Calc>| {
        let w = s.app.graph.window;
        [w.xmin, w.xmax, w.ymin, w.ymax].iter().all(|v| v.is_finite()) && w.xmin < w.xmax && w.ymin < w.ymax
    };
    for (key, presses) in [(Key::Char('+'), 60), (Key::Left, 20), (Key::Char('-'), 1100), (Key::Right, 40), (Key::Up, 40)] {
        for i in 0..presses {
            s.key(key);
            assert!(finite(&s), "{key:?} #{i}: {:?}", s.app.graph.window.xmin);
            if i % 97 == 0 || i + 1 == presses {
                assert_eq!(s.reference_mismatch(), None, "{key:?} #{i}");
            }
        }
    }
    let w = s.app.graph.window;
    assert!(w.xmax - w.xmin > 1e300, "zoom-out must reach the largest finite window: {}", w.xmax - w.xmin);
}

#[test]
fn automatic_ticks_and_labels_are_sound() {
    use stdapps::graph::{each_tick, labelable, tick_step};
    // The user's scale while ticks are 4 px apart; otherwise a 1-2-5
    // multiple of it, so ticks stay on Xscl multiples.
    assert_eq!(tick_step(20.0, 1.0, 320.0, 4.0), 1.0);
    assert_eq!(tick_step(2000.0, 1.0, 320.0, 4.0), 50.0);
    assert_eq!(tick_step(20.0, 1.0, 320.0, 64.0), 5.0);
    let pi2 = std::f64::consts::FRAC_PI_2;
    let s = tick_step(400.0, pi2, 320.0, 64.0);
    assert!((s / pi2 - 100.0).abs() < 1e-9, "{s}");
    // Degenerate steps never loop.
    let mut n = 0;
    each_tick(-1e308, 1e308, f64::MIN_POSITIVE, |_| n += 1);
    assert!(n <= 400);
    each_tick(0.0, 1.0, f64::INFINITY, |_| panic!("infinite step must not tick"));
    each_tick(0.0, 1.0, f64::NAN, |_| panic!("NaN step must not tick"));
    // Far from the origin with a tiny step, 6 digits cannot tell labels apart.
    assert!(labelable(-10.0, 10.0, 5.0));
    assert!(!labelable(1e6, 1e6 + 1e-3, 1e-4));
}

#[test]
fn editor_partial_equals_full() {
    // APP-10: typing (incl. wide and combining text), newline, Backspace,
    // moves, paging, find highlight, undo and the unsaved dialog, each
    // step against the one-shot paint, in every language and theme.
    use stdapps::edit::Editor;
    let mut keys: Vec<Key> = "Hello 日本語 Việt".chars().map(Key::Char).collect();
    keys.extend([Key::Enter, Key::Char('x'), Key::Backspace, Key::Up, Key::End, Key::Home, Key::Down, Key::PageDown, Key::PageUp]);
    keys.extend([Key::Ctrl('f'), Key::Char('日'), Key::Enter, Key::Ctrl('z'), Key::Ctrl('z'), Key::Esc, Key::Enter]);
    let f = face(false);
    for lang in LANGS {
        for theme in THEMES {
            let mut fs = MemFs::sample(true);
            let long: String = (0..40).map(|i| format!("row {i} {}\n", "x".repeat(i % 50))).collect();
            fs.file("/docs/long.txt", long.as_bytes());
            let mut s = Session::new(Editor::new(false), fs, &f, lang, theme);
            check(&mut s, &keys, &format!("editor {lang:?}"), true);
        }
    }
}

#[test]
fn editor_scrolling_partial_equals_full() {
    use stdapps::edit::Editor;
    use stdapps::sys::{EXEC, System};
    let f = face(false);
    let long: String = (0..60).map(|i| format!("row {i} {}\n", "wrap ".repeat(i % 17))).collect();
    let mut keys = vec![Key::PageDown, Key::PageDown, Key::Down, Key::Down, Key::Char('z'), Key::Enter, Key::Backspace];
    keys.extend([Key::Backspace, Key::PageUp, Key::Up, Key::End, Key::Char('!'), Key::Ctrl('z'), Key::Right, Key::Left]);
    for theme in THEMES {
        let mut fs = MemFs::sample(true);
        fs.file("/docs/long.txt", long.as_bytes());
        fs.file("/bin/edit.xap", &[0; 4096]);
        let mut fs = fs.with_home("/bin/launcher.xap");
        fs.next_app();
        fs.request(EXEC, "/bin/edit.xap", "/docs/long.txt").unwrap();
        fs.exit_app(0);
        fs.next_app();
        let mut s = Session::new(Editor::new(false), fs, &f, Lang::En, theme);
        assert!(s.app.text().starts_with("row 0"));
        check(&mut s, &keys, "editor scroll", true);
    }
}

#[test]
fn sheet_partial_equals_full() {
    // APP-10: cell-pointer moves (damage only), horizontal and vertical
    // scrolling, typing into the control line, commit + recalculation,
    // F2 edit, Delete, menu, graph and the unsaved dialog, against the
    // one-shot paint, in every language and theme.
    use stdapps::sheet::Sheet;
    let mut keys: Vec<Key> = "12".chars().map(Key::Char).collect();
    keys.push(Key::Enter);
    keys.extend("=A1*2+SUM(A1:A1)".chars().map(Key::Char));
    keys.extend([Key::Enter, Key::Up, Key::Right, Key::Right, Key::Down, Key::Left, Key::Up]);
    keys.extend([Key::Char('日'), Key::Char('x'), Key::Backspace, Key::Enter, Key::Up, Key::F(2), Key::Esc]);
    keys.extend([Key::End, Key::End, Key::Right, Key::Home, Key::PageDown, Key::PageDown, Key::Down, Key::PageUp, Key::Home]);
    // Save (prompt, default path): the "Saved" notice, then typing clears it.
    keys.extend([Key::Ctrl('s'), Key::Enter, Key::Char('9'), Key::Esc, Key::Down, Key::F(2), Key::Char('0'), Key::Enter]);
    keys.extend([Key::Delete, Key::Char('/'), Key::Down, Key::Esc, Key::F(6), Key::Esc, Key::Esc, Key::Enter]);
    let f = face(false);
    for lang in LANGS {
        for theme in THEMES {
            let s0 = Session::new(Sheet::new(), MemFs::sample(true), &f, lang, theme);
            let mut s = s0;
            check(&mut s, &keys, &format!("sheet {lang:?}"), true);
        }
    }
}

#[test]
fn organizer_partial_equals_full() {
    // APP-10: the no-date calendar, typing a date, month and day moves, a new
    // entry, every tab, to-do toggle, delete dialog, in every language/theme.
    use stdapps::organizer::Organizer;
    let mut keys = vec![Key::F(5)];
    keys.extend("2026-08-31".chars().map(Key::Char));
    keys.extend([Key::Enter, Key::Right, Key::PageUp, Key::Down, Key::Enter]);
    // Same-month moves (damage only), across entry days and week rows.
    keys.extend([Key::Esc, Key::Down, Key::Up, Key::Left, Key::Right, Key::Up, Key::Down, Key::Down, Key::Down]);
    keys.extend("Trip 旅行 chuyến đi".chars().map(Key::Char));
    keys.extend([Key::Enter, Key::Tab, Key::Down, Key::Tab, Key::Char('a'), Key::Enter, Key::Char(' '), Key::Delete, Key::Esc]);
    keys.extend([Key::Tab, Key::Char('Z'), Key::Enter, Key::Char('b'), Key::Enter, Key::Up, Key::Tab, Key::PageDown]);
    let f = face(false);
    for lang in LANGS {
        for theme in THEMES {
            let mut s = Session::new(Organizer::new(), MemFs::sample(true), &f, lang, theme);
            check(&mut s, &keys, &format!("organizer {lang:?}"), true);
        }
    }
}
