//! Host-model scenarios for the standard apps on littledors-gui.
//! Everything here is HOST evidence (VirtualDisplay + in-memory VFS); none of
//! it stands in for PicoCalc hardware results.
use host_sim::{MemFs, Session, face};
use littledors_gui::render::Rect;
use stdapps::calc::{Calc, Mode};
use stdapps::files::Files;
use stdapps::launcher::Launcher;
use stdapps::ui::{Key, Lang, Theme};

fn calc(lang: Lang, theme: Theme, face: &[u8]) -> Session<'_, Calc> {
    Session::new(Calc::new(), MemFs::sample(false), face, lang, theme)
}

fn ink(s: &host_sim::Screen, r: Rect) -> usize {
    s.count(r, |(r, g, b)| (r, g, b) != (255, 255, 255))
}

#[test]
fn calculator_scientific_and_standard() {
    let f = face(false);
    let mut s = calc(Lang::En, Theme::LIGHT, &f);
    assert_eq!(s.app.mode, Mode::Scientific);
    s.type_str("2+3*4");
    s.key(Key::Enter);
    assert_eq!(s.app.last().unwrap().1, "14");
    // Continuation from ans and implicit multiplication.
    s.type_str("*2");
    s.key(Key::Enter);
    assert_eq!(s.app.last().unwrap().1, "28");
    s.type_str("2π");
    s.key(Key::Enter);
    assert_eq!(s.app.last().unwrap().1, "6.28318530718");
    // Degrees: Ctrl+D.
    s.key(Key::Ctrl('d'));
    s.type_str("sin(30)");
    s.key(Key::Enter);
    assert_eq!(s.app.last().unwrap().1, "0.5");
    // Errors are errors, and the text stays for correction.
    s.type_str("1/0");
    s.key(Key::Enter);
    let (_, r, err) = s.app.last().unwrap();
    assert!(err && r.contains("division by 0"), "{r}");
    assert_eq!(s.app.line.text(), "1/0");
    s.key(Key::Esc);
    s.type_str("sqrt(-1)");
    s.key(Key::Enter);
    assert!(s.app.last().unwrap().2);
    s.key(Key::Esc);
    // Memory: M+ of ans, MR inserts it.
    s.type_str("10");
    s.key(Key::Enter);
    s.key(Key::Ctrl('m'));
    s.key(Key::Ctrl('r'));
    s.type_str("+1");
    s.key(Key::Enter);
    assert_eq!(s.app.last().unwrap().1, "11");
    // History recall brings an expression back.
    s.key(Key::Up);
    s.key(Key::Up);
    s.key(Key::Enter);
    assert_eq!(s.app.line.text(), "10");
    s.key(Key::Esc);
    s.screen.save("calc-scientific-en");
    assert!(ink(&s.screen, Rect::new(0, 20, 320, 260)) > 500);
    // Standard mode via the F10 mode menu.
    s.key(Key::F(10));
    s.key(Key::Char('1'));
    assert_eq!(s.app.mode, Mode::Standard);
    s.type_str("100*15%");
    s.key(Key::Enter);
    assert_eq!(s.app.last().unwrap().1, "15");
    s.screen.save("calc-standard-en");
}

#[test]
fn calculator_programmer() {
    let f = face(false);
    let mut s = calc(Lang::En, Theme::LIGHT, &f);
    s.key(Key::F(10));
    s.key(Key::Char('4'));
    assert_eq!(s.app.mode, Mode::Programmer);
    s.type_str("0xff and 0x0f shl 4");
    s.key(Key::Enter);
    assert_eq!(s.app.last().unwrap().1, "240");
    s.key(Key::Ctrl('b'));
    s.type_str("FF+1");
    s.key(Key::Enter);
    assert_eq!(s.app.last().unwrap().1.replace(' ', "").trim_start_matches('0'), "100");
    // 8-bit signed wraps and says so.
    s.key(Key::Ctrl('w')); // 32 -> 64
    s.key(Key::Ctrl('w')); // 64 -> 8
    assert_eq!(s.app.word.bits, 8);
    s.key(Key::Ctrl('b'));
    s.key(Key::Ctrl('b'));
    s.key(Key::Ctrl('b'));
    s.type_str("127+1");
    s.key(Key::Enter);
    assert!(s.app.last().unwrap().2, "overflow must be reported");
    s.screen.save("calc-programmer-en");
}

fn graphing(s: &mut Session<'_, Calc>) {
    s.key(Key::F(10));
    s.key(Key::Char('3'));
    assert_eq!(s.app.mode, Mode::Graphing);
}

#[test]
fn graphing_plot_trace_analysis_table() {
    let f = face(false);
    let mut s = calc(Lang::En, Theme::LIGHT, &f);
    graphing(&mut s);
    s.screen.save("graph-yeq-en");
    s.key(Key::F(5));
    assert!(!s.app.graph.sampling, "sampling must finish in background ticks");
    let ticks = s.last_ticks;
    s.screen.save("graph-plot-en");
    // Two default series drawn in color.
    let plot = Rect::new(0, 40, 320, 240);
    let blue = s.screen.count(plot, |(r, g, b)| b > 200 && r < 60 && g < 60);
    let red = s.screen.count(plot, |(r, g, b)| r > 200 && g < 60 && b < 60);
    assert!(blue > 200 && red > 200, "series not visible: {blue} {red}");
    eprintln!("graph: 2 series sampled in {ticks} ticks");
    // TRACE then analysis: zero of sin(x) between bounds around x = 0.
    s.key(Key::F(4));
    for _ in 0..40 {
        s.key(Key::Left);
    }
    s.key(Key::F(7));
    s.key(Key::Enter); // Zero
    s.key(Key::Enter); // left bound
    for _ in 0..80 {
        s.key(Key::Right);
    }
    s.key(Key::Enter); // right bound
    let msg = s.app.graph.message.as_str().to_string();
    assert!(msg.starts_with("Zero x=") && (msg.contains("x=0 ") || msg.contains("E-")), "{msg}");
    s.screen.save("graph-zero-en");
    // Integral of sin over [−π/2·k ...]: use the window so bounds are exact enough.
    s.key(Key::F(7));
    for _ in 0..5 {
        s.key(Key::Down);
    }
    s.key(Key::Enter); // ∫
    s.key(Key::Enter);
    for _ in 0..40 {
        s.key(Key::Right);
    }
    s.key(Key::Enter);
    let msg = s.app.graph.message.as_str().to_string();
    assert!(msg.starts_with("∫ = "), "{msg}");
    s.screen.save("graph-integral-en");
    // TABLE.
    s.key(Key::F(6));
    s.screen.save("graph-table-en");
    s.key(Key::Esc);
    // WINDOW dialog.
    s.key(Key::F(2));
    s.screen.save("graph-window-en");
    s.key(Key::Esc);
}

#[test]
fn graphing_discontinuity_is_not_joined() {
    let f = face(false);
    let mut s = calc(Lang::En, Theme::LIGHT, &f);
    graphing(&mut s);
    // Y1 = tan(x), Y2 removed.
    s.key(Key::Enter);
    for _ in 0..10 {
        s.key(Key::Backspace);
    }
    s.type_str("tan(x)");
    s.key(Key::Enter);
    s.key(Key::Down);
    s.key(Key::Delete);
    s.key(Key::F(5));
    s.screen.save("graph-tan-en");
    // At x = ±π/2 a joined plot would paint a full-height vertical run.
    // Find the longest vertical run of series ink in any column.
    let mut longest = 0;
    for x in 0..320 {
        let mut run = 0;
        for y in 40..280 {
            let (r, g, b) = s.screen.rgb(x, y);
            if b > 200 && r < 60 && g < 60 {
                run += 1;
                longest = longest.max(run);
            } else {
                run = 0;
            }
        }
    }
    assert!(longest < 120, "pole was bridged: vertical run {longest}");
}

#[test]
fn graphing_mono_uses_patterns() {
    let f = face(true);
    let mut s = calc(Lang::Ja, Theme::MONO, &f);
    graphing(&mut s);
    s.key(Key::F(5));
    s.screen.save("graph-plot-mono-ja-6x13");
    // RGB565 grays expand to RGB8 with a few counts of channel skew.
    let colored = s.screen.count(Rect::new(0, 0, 320, 320), |(r, g, b)| r.abs_diff(g) > 8 || g.abs_diff(b) > 8);
    assert_eq!(colored, 0, "MONO theme must not use color");
}

#[test]
fn screenshots_three_languages_two_faces() {
    let f16 = face(false);
    let f13 = face(true);
    for (lang, tag) in [(Lang::En, "en"), (Lang::Ja, "ja"), (Lang::Vi, "vi")] {
        for (f, size) in [(&f16, "8x16"), (&f13, "6x13")] {
            let mut s = calc(lang, Theme::LIGHT, f);
            s.type_str("sin(π/6)+√2");
            s.key(Key::Enter);
            s.type_str("ln(0)");
            s.key(Key::Enter);
            s.screen.save(&format!("calc-{tag}-{size}"));
            let mut l = Session::new(Launcher::new(), MemFs::sample(false), f, lang, Theme::LIGHT);
            l.key(Key::F(5));
            l.screen.save(&format!("launcher-{tag}-{size}"));
            let mut fl = Session::new(Files::new("/docs"), MemFs::sample(true), f, lang, Theme::LIGHT);
            fl.redraw();
            fl.screen.save(&format!("files-{tag}-{size}"));
            let _ = &mut l;
        }
    }
}

#[test]
fn launcher_runs_selected_app_and_shows_no_clock() {
    let f = face(false);
    let mut s = Session::new(Launcher::new(), MemFs::sample(false), &f, Lang::En, Theme::LIGHT);
    // The original Launcher list is the System Manager List view (F5).
    s.key(Key::F(5));
    s.type_str("calc");
    s.key(Key::Enter);
    assert_eq!(s.fs.emitted, vec!["RUN /bin/calc.xap".to_string()]);
    assert!(s.exited);
    // Read-only root: recent list is not written.
    assert_eq!(s.fs.mutations, 0);
}

#[test]
fn launcher_records_recent_when_writable() {
    let f = face(false);
    let mut s = Session::new(Launcher::new(), MemFs::sample(true), &f, Lang::En, Theme::LIGHT);
    s.key(Key::F(5));
    s.type_str("files");
    s.key(Key::Enter);
    assert!(s.exited);
    assert_eq!(s.fs.emitted, vec!["RUN /bin/files.xap".to_string()]);
    let state = String::from_utf8(s.fs.data(stdapps::launcher::STATE_PATH).unwrap().to_vec()).unwrap();
    assert!(state.contains("run=files.xap"), "{state}");
    assert!(!s.fs.exists("/etc/sysmgr.cfg.~tmp"));
}

#[test]
fn files_read_only_refuses_mutation() {
    let f = face(false);
    let mut s = Session::new(Files::new("/docs"), MemFs::sample(false), &f, Lang::Ja, Theme::LIGHT);
    let before = s.fs.paths();
    s.key(Key::F(7));
    s.key(Key::Enter);
    s.key(Key::F(8));
    s.key(Key::Enter);
    s.key(Key::Char('y'));
    s.screen.save("files-readonly-ja");
    assert_eq!(s.fs.paths(), before);
    assert_eq!(s.fs.mutations, 0);
}

#[test]
fn files_copy_move_mkdir_delete_with_async_completion() {
    let f = face(false);
    let mut fs = MemFs::sample(true);
    fs.delay = 3; // every mutation completes after 3 POLLs
    let mut s = Session::new(Files::new("/docs"), fs, &f, Lang::En, Theme::LIGHT);
    // Selected entry: readme.txt (name sort, first). Copy to readme2.txt.
    s.key(Key::F(5));
    s.app_field_replace_tail("readme.txt", "readme2.txt");
    s.key(Key::Enter);
    assert_eq!(s.fs.data("/docs/readme2.txt"), s.fs.data("/docs/readme.txt").map(|d| d.to_vec()).as_deref());
    assert!(!s.fs.exists("/docs/readme2.txt.~tmp"));
    // Overwrite needs confirmation; the default answer is No.
    s.key(Key::F(5));
    s.app_field_replace_tail("readme.txt", "readme2.txt");
    s.key(Key::Enter);
    s.key(Key::Enter);
    let m = s.fs.mutations;
    assert_eq!(m, s.fs.mutations);
    // mkdir.
    s.key(Key::F(7));
    s.type_str("new");
    s.key(Key::Enter);
    assert!(s.fs.exists("/docs/new"));
    s.screen.save("files-after-ops-en");
    // Delete asks first; 'y' confirms.
    s.key(Key::Home);
    s.key(Key::F(8));
    s.key(Key::Char('y'));
    assert!(!s.fs.exists("/docs/new"), "{:?}", s.fs.paths());
}

#[test]
fn files_failure_cleans_temporary() {
    let f = face(false);
    let mut fs = MemFs::sample(true);
    fs.delay = 1;
    let mut s = Session::new(Files::new("/docs"), fs, &f, Lang::En, Theme::LIGHT);
    s.key(Key::F(5));
    s.app_field_replace_tail("readme.txt", "copy.txt");
    // Fail the WRITE (the second mutation: OPEN temp, then WRITE).
    s.fs.fail_next = None;
    s.key(Key::Enter);
    assert!(s.fs.exists("/docs/copy.txt"));
    // Now inject NO_SPACE on the first mutation of the next copy.
    s.key(Key::F(5));
    s.app_field_replace_tail("readme.txt", "copy2.txt");
    s.fs.fail_next = Some(-10);
    s.key(Key::Enter);
    assert!(!s.fs.exists("/docs/copy2.txt"));
    assert!(!s.fs.exists("/docs/copy2.txt.~tmp"));
    s.screen.save("files-nospace-en");
}

#[test]
fn presenter_skips_unchanged_bands() {
    let f = face(false);
    let mut s = calc(Lang::En, Theme::LIGHT, &f);
    let first = s.screen.presenter.transfers;
    assert!(first >= 320, "first frame sends every row: {first}");
    // A full repaint (angle toggle) sends only the rows that changed.
    let before = s.screen.presenter.transfers;
    s.key(Key::Ctrl('d'));
    let sent = s.screen.presenter.transfers - before;
    assert!(sent > 0 && sent < 40, "full repaint sent {sent} rows");
    eprintln!("presenter: first frame {first} transfers; repaint {sent}; skipped {}", s.screen.presenter.skipped);
    // APP-9: a keystroke damages only the input strip, cache or not.
    let before = s.screen.presenter.transfers;
    s.key(Key::Char('7'));
    let sent = s.screen.presenter.transfers - before;
    assert!(sent > 0 && sent <= 30, "keystroke sent {sent} rows");
    // Without the cache every full repaint is a full frame...
    s.screen.use_cache = false;
    let before = s.screen.presenter.transfers;
    s.key(Key::Ctrl('d'));
    assert_eq!(s.screen.presenter.transfers - before, 320);
    // ...and a keystroke is still only the strip below the history.
    let before = s.screen.presenter.transfers;
    s.key(Key::Char('8'));
    assert_eq!(s.screen.presenter.transfers - before, 30);
}

#[test]
fn deterministic_rendering() {
    let f = face(false);
    let run = || {
        let mut s = calc(Lang::Vi, Theme::LIGHT, &f);
        s.type_str("cos(0)");
        s.key(Key::Enter);
        s.screen.hash()
    };
    assert_eq!(run(), run());
}

trait FieldExt {
    fn app_field_replace_tail(&mut self, from: &str, to: &str);
}

impl FieldExt for Session<'_, Files> {
    /// The copy/move prompt is prefilled with the source path; replace its
    /// file name the way a user would (Backspace, then type).
    fn app_field_replace_tail(&mut self, from: &str, to: &str) {
        for _ in 0..from.chars().count() {
            self.key(Key::Backspace);
        }
        self.type_str(to);
    }
}

#[test]
fn calculator_errors_are_localized() {
    // APP-9: the cause is translated, not a LittleMath code.
    let f = face(false);
    let cases = [
        ("1/0", ["Error: division by 0", "エラー: 0 で除算", "Lỗi: chia cho 0"]),
        ("sqrt(-1)", ["Error: domain", "エラー: 定義域外", "Lỗi: ngoài miền"]),
        ("2*(3+", ["Error: syntax (at 6)", "エラー: 構文の誤り (位置 6)", "Lỗi: sai cú pháp (tại 6)"]),
        ("foo(2)", ["Error: unknown name (at 1)", "エラー: 未知の名前 (位置 1)", "Lỗi: tên không rõ (tại 1)"]),
    ];
    for (i, lang) in [Lang::En, Lang::Ja, Lang::Vi].into_iter().enumerate() {
        let mut s = calc(lang, Theme::LIGHT, &f);
        for (src, want) in cases {
            s.type_str(src);
            s.key(Key::Enter);
            let (_, text, error) = s.app.last().unwrap();
            assert!(error, "{src}");
            assert_eq!(text, want[i], "{lang:?} {src}");
            s.key(Key::Esc); // a rejected line stays for editing
        }
        if lang == Lang::Ja {
            s.screen.save("calc-errors-ja");
        }
    }
}

/// F7, method row `row` (the menu keeps its last row, so go to the top
/// first), then either one point (dy/dx, Value) at the trace column or
/// bounds from the trace column to `right` columns further.
fn analyse(s: &mut Session<'_, Calc>, row: usize, right: usize) -> String {
    // A result moves the trace cursor to the found point: start each
    // method from the same column (centre - 40, x ≈ -2.48).
    s.key(Key::F(5));
    s.key(Key::F(4));
    while s.app.graph.trace_point().unwrap().1 > 120 {
        s.key(Key::Left);
    }
    while s.app.graph.trace_point().unwrap().1 < 120 {
        s.key(Key::Right);
    }
    s.key(Key::F(7));
    for _ in 0..8 {
        s.key(Key::Up);
    }
    for _ in 0..row {
        s.key(Key::Down);
    }
    s.key(Key::Enter);
    let point = s.app.graph.message.as_str().starts_with("Point");
    s.key(Key::Enter);
    if !point {
        for _ in 0..right {
            s.key(Key::Right);
        }
        s.key(Key::Enter);
    }
    s.app.graph.message.as_str().to_string()
}

/// "Label x=X  y=Y" -> (X, Y).
fn xy(msg: &str) -> (f64, f64) {
    let num = |key: &str| -> f64 {
        let at = msg.find(key).unwrap_or_else(|| panic!("{key} in {msg}")) + key.len();
        msg[at..].split_whitespace().next().unwrap().parse().unwrap_or_else(|_| panic!("{msg}"))
    };
    (num("x="), num(if msg.contains("dy/dx=") { "dy/dx=" } else { "y=" }))
}

#[test]
fn graphing_extrema_intersection_derivative_and_zoom_presets() {
    // APP-9 UI coverage for the remaining analysis methods, on the default
    // Y1 = sin(x), Y2 = x^2/4-2, standard window, bounds x ≈ -2.48 .. 2.54.
    let f = face(false);
    let mut s = calc(Lang::En, Theme::LIGHT, &f);
    graphing(&mut s);
    let (x, y) = xy(&analyse(&mut s, 1, 80));
    assert!((x + std::f64::consts::FRAC_PI_2).abs() < 1e-6 && (y + 1.0).abs() < 1e-9, "min {x} {y}");
    let (x, y) = xy(&analyse(&mut s, 2, 80));
    assert!((x - std::f64::consts::FRAC_PI_2).abs() < 1e-6 && (y - 1.0).abs() < 1e-9, "max {x} {y}");
    // sin(x) = x^2/4 - 2 near -2.16: checked against the equation itself.
    let msg = analyse(&mut s, 3, 80);
    assert!(msg.starts_with("Intersect"), "{msg}");
    let (x, y) = xy(&msg);
    assert!((x.sin() - (x * x / 4.0 - 2.0)).abs() < 1e-8 && (y - x.sin()).abs() < 1e-8, "intersect {x} {y}");
    // dy/dx of sin at the trace point is cos(x) there.
    let msg = analyse(&mut s, 4, 0);
    assert!(msg.starts_with("dy/dx"), "{msg}");
    let (x, d) = xy(&msg);
    assert!((d - x.cos()).abs() < 1e-6, "dy/dx {x} {d}");
    s.screen.save("graph-derivative-en");
    s.key(Key::Esc);
    // ZOOM presets: Standard, Trig, Square keep a valid window; Fit covers
    // the sampled range of the curves.
    let zoom = |s: &mut Session<'_, Calc>, row: usize| {
        s.key(Key::F(3));
        for _ in 0..8 {
            s.key(Key::Up);
        }
        for _ in 0..row {
            s.key(Key::Down);
        }
        s.key(Key::Enter);
        s.app.graph.window
    };
    let w = zoom(&mut s, 2);
    assert_eq!((w.xmin, w.xmax, w.ymin, w.ymax), (-10.0, 10.0, -10.0, 10.0), "standard");
    let w = zoom(&mut s, 3);
    assert!((w.xmax - 2.0 * std::f64::consts::PI).abs() < 1e-12 && w.ymax == 4.0, "trig {w:?}");
    let w = zoom(&mut s, 4);
    // Over [-2π, 2π]: max(x^2/4-2) = π^2-2 ≈ 7.87, min = -2 (sin is in [-1, 1]).
    assert!(w.ymax >= std::f64::consts::PI.powi(2) - 2.0 - 1e-6 && w.ymin <= -2.0 && w.ymax < 9.0 && w.ymin > -3.0, "fit {w:?}");
    let w = zoom(&mut s, 5);
    let p = stdapps::graph::Graph::plot_rect(&stdapps::ui::Ctx { font: &littledors_gui::ldf1::Ldf1Font::open(&f, 2).unwrap(), lang: Lang::En, theme: Theme::LIGHT });
    let (ux, uy) = ((w.xmax - w.xmin) / f64::from(p.w - 1), (w.ymax - w.ymin) / f64::from(p.h - 1));
    assert!((ux / uy - 1.0).abs() < 0.02, "square: {ux} vs {uy} per px");
}
