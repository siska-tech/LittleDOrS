//! APP-10 Pocket Sheet on the host model (VirtualDisplay + MemFs).
//! Formulas are evaluated by LittleMath; launching with a CSV goes through
//! the Core's own launch stack. Host evidence only; not hardware.
use host_sim::*;
use littledors_runtime::launch::Request;
use stdapps::sheet::{CellError, MAX_CELLS, Sheet, Value, parse_ref};
use stdapps::sys::{EXEC, System};
use stdapps::ui::{Key, Lang, Theme};

fn launched(arg: &str, mut fs: MemFs) -> MemFs {
    fs.file("/bin/sheet.xap", &[0; 4096]);
    let mut fs = fs.with_home("/bin/launcher.xap");
    assert_eq!(fs.next_app().as_deref(), Some("/bin/launcher.xap"));
    fs.request(EXEC, "/bin/sheet.xap", arg).expect("EXEC");
    assert_eq!(fs.exit_app(0), Request::Exec);
    assert_eq!(fs.next_app().as_deref(), Some("/bin/sheet.xap"));
    fs
}

fn sheet<'f>(fs: MemFs, face: &'f [u8], arg: &str) -> Session<'f, Sheet> {
    Session::new(Sheet::new(), launched(arg, fs), face, Lang::En, Theme::LIGHT)
}

/// Fill cells directly; then recalculate.
fn grid(cells: &[(&str, &str)]) -> Sheet {
    let mut s = Sheet::new();
    for (at, src) in cells {
        let (c, r) = parse_ref(at).unwrap();
        assert!(s.set(c, r, src));
    }
    s.recalc();
    s
}

fn num(s: &Sheet, at: &str) -> f64 {
    match s.value(at) {
        Value::Num(v) => v,
        v => panic!("{at} = {v:?} ({})", s.source(at)),
    }
}

fn err(s: &Sheet, at: &str) -> CellError {
    match s.value(at) {
        Value::Error(e) => e,
        v => panic!("{at} = {v:?}, expected an error ({})", s.source(at)),
    }
}

#[test]
fn references_arithmetic_and_aggregates() {
    let s = grid(&[
        ("A1", "10"),
        ("A2", "20"),
        ("A3", "30.5"),
        ("A4", "'label"),
        ("B1", "=A1+A2*2"),
        ("B2", "=SUM(A1:A3)"),
        ("B3", "=average(A1:A3)"),
        ("B4", "=MIN(A1:A3, 5)"),
        ("B5", "=max(A1:A3,B1)"),
        ("B6", "=COUNT(A1:A4)"),
        ("B7", "=sum(A1:A2, A3, 1)"),
        ("B8", "=AVERAGE(A1, A2)"),
        ("B9", "=$A$1*2"),
        ("C1", "=B2/2+sqrt(16)"),
        ("C2", "=1.5e3+A1"),
        ("C3", "=Z99"),
        ("C4", "=SUM(B1:B2)-SUM(A1:A3)"),
        ("C5", "=SUM(D1:D9)"),
        ("C6", "=MAX(D1:D9, 7)"),
        ("C7", "=COUNT(A1, A4, A2)"),
    ]);
    assert_eq!(num(&s, "B1"), 50.0);
    assert_eq!(num(&s, "B2"), 60.5);
    assert!((num(&s, "B3") - 60.5 / 3.0).abs() < 1e-12);
    assert_eq!(num(&s, "B4"), 5.0);
    assert_eq!(num(&s, "B5"), 50.0);
    assert_eq!(num(&s, "B6"), 3.0, "labels are not counted");
    assert_eq!(num(&s, "B7"), 61.5);
    assert_eq!(num(&s, "B8"), 15.0);
    assert_eq!(num(&s, "B9"), 20.0);
    assert_eq!(num(&s, "C1"), 34.25);
    assert_eq!(num(&s, "C2"), 1510.0);
    assert_eq!(num(&s, "C3"), 0.0, "an empty cell is 0");
    assert_eq!(num(&s, "C4"), 50.0);
    assert_eq!(num(&s, "C5"), 0.0, "empty range sums to 0");
    assert_eq!(num(&s, "C6"), 7.0, "empty ranges drop out of MAX");
    assert_eq!(num(&s, "C7"), 2.0);
    assert_eq!(s.value("A4"), Value::Text);
}

#[test]
fn values_round_trip_exactly_through_the_rewrite() {
    // 0.1 + 0.2 and a tiny/large pair: the literal written for a reference
    // is the shortest exact form, so a reference loses nothing.
    let s = grid(&[("A1", "0.1"), ("A2", "0.2"), ("A3", "=A1+A2"), ("A4", "1e-300"), ("A5", "=A4*1e300"), ("A6", "=A3")]);
    assert_eq!(num(&s, "A3"), 0.1 + 0.2);
    assert_eq!(num(&s, "A6"), 0.1 + 0.2);
    assert!((num(&s, "A5") - 1.0).abs() < 1e-12);
}

#[test]
fn if_and_comparisons() {
    let s = grid(&[
        ("A1", "7"),
        ("A2", "3"),
        ("B1", "=IF(A1>A2, 1, 2)"),
        ("B2", "=if(A1<=A2, 1, 2)"),
        ("B3", "=IF(A1=7, A1*10, 0)"),
        ("B4", "=IF(SUM(A1:A2)<>10, 1, 0)"),
        ("B5", "=(A1>5)+(A2>5)"),
    ]);
    assert_eq!(num(&s, "B1"), 1.0);
    assert_eq!(num(&s, "B2"), 2.0);
    assert_eq!(num(&s, "B3"), 70.0);
    assert_eq!(num(&s, "B4"), 0.0);
    assert_eq!(num(&s, "B5"), 1.0);
}

#[test]
fn errors_are_spreadsheet_codes_and_propagate() {
    let s = grid(&[
        ("A1", "'text"),
        ("A2", "0"),
        ("B1", "=A1+1"),
        ("B2", "=1/A2"),
        ("B3", "=B2+1"),
        ("B4", "=sqrt(-1)"),
        ("B5", "=nosuch(1)"),
        ("B6", "=1+"),
        ("B7", "=A100"),
        ("B8", "=AA1"),
        ("B9", "=A1:A2+1"),
        ("C1", "=SUM(B2:B3)"),
        ("C2", "=AVERAGE(D1:D5)"),
        ("C3", "=COUNT(1+2)"),
        ("C4", "=exp(1000)"),
    ]);
    assert_eq!(err(&s, "B1"), CellError::Value);
    assert_eq!(err(&s, "B2"), CellError::Div0);
    assert_eq!(err(&s, "B3"), CellError::Div0, "errors propagate");
    assert_eq!(err(&s, "B4"), CellError::Num);
    assert_eq!(err(&s, "B5"), CellError::Name);
    assert_eq!(err(&s, "B6"), CellError::Err);
    assert_eq!(err(&s, "B7"), CellError::Ref);
    assert_eq!(err(&s, "B8"), CellError::Ref);
    assert_eq!(err(&s, "B9"), CellError::Value, "a range outside an aggregate");
    assert_eq!(err(&s, "C1"), CellError::Div0, "an error inside a range propagates");
    assert_eq!(err(&s, "C2"), CellError::Div0, "AVERAGE of nothing");
    assert_eq!(err(&s, "C3"), CellError::Value);
    assert_eq!(err(&s, "C4"), CellError::Num);
    assert_eq!(CellError::Div0.code(), "#DIV/0!");
}

#[test]
fn circular_references_are_detected_and_propagate() {
    let s = grid(&[
        ("A1", "=A1+1"),
        ("B1", "=C1"),
        ("C1", "=D1*2"),
        ("D1", "=B1"),
        ("E1", "=B1+5"),
        ("F1", "=SUM(F2:F3)"),
        ("F2", "1"),
        ("F3", "=F1"),
        ("G1", "=H1+1"),
        ("H1", "41"),
    ]);
    assert_eq!(err(&s, "A1"), CellError::Circ, "self reference");
    for at in ["B1", "C1", "D1", "E1"] {
        assert_eq!(err(&s, at), CellError::Circ, "{at}");
    }
    assert_eq!(err(&s, "F1"), CellError::Circ, "through a range");
    assert_eq!(err(&s, "F3"), CellError::Circ);
    assert_eq!(num(&s, "G1"), 42.0, "unrelated cells still compute");
}

#[test]
fn long_dependency_chains_need_no_recursion() {
    // A1..A99 then B1..B99, each one more than the previous: a chain of 198
    // evaluated in dependency order with the app's explicit stack.
    let mut cells = vec![("A1".to_string(), "1".to_string())];
    for r in 2..=99 {
        cells.push((format!("A{r}"), format!("=A{}+1", r - 1)));
    }
    cells.push(("B1".into(), "=A99+1".into()));
    for r in 2..=99 {
        cells.push((format!("B{r}"), format!("=B{}+1", r - 1)));
    }
    // Insert in reverse so every formula is reached before its inputs.
    cells.reverse();
    let refs: Vec<(&str, &str)> = cells.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
    let s = grid(&refs);
    assert_eq!(num(&s, "B99"), 198.0);
}

#[test]
fn the_sheet_holds_256_cells_and_refuses_more() {
    let mut s = Sheet::new();
    let mut n = 0;
    'fill: for c in 0..26 {
        for r in 0..99 {
            if n == MAX_CELLS {
                break 'fill;
            }
            assert!(s.set(c, r, "1"));
            n += 1;
        }
    }
    assert!(!s.set(25, 98, "1"), "cell 257 refused");
    // Clearing one frees a slot, and the index stays right.
    assert!(s.set(0, 5, ""));
    assert!(s.set(25, 98, "=SUM(A1:A99)"));
    s.recalc();
    assert_eq!(num(&s, "Z99"), 98.0);
    assert_eq!(s.value("A6"), Value::Empty);
}

#[test]
fn typing_editing_and_moving_with_the_keyboard() {
    let f = face(false);
    let mut s = Session::new(Sheet::new(), MemFs::sample(true), &f, Lang::En, Theme::LIGHT);
    s.type_str("12");
    s.key(Key::Enter);
    s.type_str("30");
    s.key(Key::Enter);
    s.type_str("=SUM(A1:A2)*2");
    s.key(Key::Enter);
    assert_eq!(num(&s.app, "A3"), 84.0);
    assert_eq!(s.app.cur, (0, 3));
    // F2 edits the existing text; Esc cancels the edit.
    s.key(Key::Up);
    s.key(Key::F(2));
    s.key(Key::Backspace);
    s.type_str("3");
    s.key(Key::Enter);
    assert_eq!(s.app.source("A3"), "=SUM(A1:A2)*3");
    assert_eq!(num(&s.app, "A3"), 126.0);
    s.key(Key::Up);
    s.type_str("999");
    s.key(Key::Esc);
    assert_eq!(s.app.source("A3"), "=SUM(A1:A2)*3", "Esc cancels");
    // Delete clears a cell and dependents recompute.
    s.key(Key::Home);
    s.key(Key::Delete);
    assert_eq!(num(&s.app, "A3"), 90.0);
    // Tab moves right; typing in B1.
    s.key(Key::Tab);
    s.type_str("'note");
    s.key(Key::Enter);
    assert_eq!(s.app.value("B1"), Value::Text);
    assert!(s.app.modified());
    s.screen.save("sheet-edit-en");
}

#[test]
fn csv_round_trip_keeps_formulas_quotes_and_unicode() {
    let f = face(false);
    let mut fs = MemFs::sample(true);
    fs.file("/data/budget.csv", "Item,Cost\r\n\"Rent, flat\",800\r\n食費,\"=B3*0+250\"\r\nTotal,=SUM(B2:B3)\r\n\"say \"\"hi\"\"\",\n".as_bytes());
    let mut s = sheet(fs, &f, "/data/budget.csv");
    assert_eq!(s.app.path(), "/data/budget.csv");
    assert_eq!(s.app.source("A2"), "Rent, flat");
    assert_eq!(s.app.source("A3"), "食費");
    assert_eq!(s.app.source("A5"), "say \"hi\"");
    assert_eq!(err(&s.app, "B3"), CellError::Circ);
    // Fix B3 and save: the file is written through the crash-safe job.
    s.key(Key::Down);
    s.key(Key::Down);
    s.key(Key::Right);
    s.type_str("250");
    s.key(Key::Enter);
    assert_eq!(num(&s.app, "B4"), 1050.0);
    s.screen.save("sheet-csv-en");
    s.key(Key::Ctrl('s'));
    s.settle();
    assert!(!stdapps::App::busy(&s.app));
    assert!(!s.app.modified());
    assert!(!s.fs.exists("/data/budget.csv.~tmp"));
    let saved = String::from_utf8(s.fs.data("/data/budget.csv").unwrap().to_vec()).unwrap();
    assert_eq!(saved, "Item,Cost\n\"Rent, flat\",800\n食費,250\nTotal,=SUM(B2:B3)\n\"say \"\"hi\"\"\",\n");
    // Reopen what was written: the same sheet.
    let mut fs = MemFs::sample(true);
    fs.file("/data/budget.csv", saved.as_bytes());
    let s2 = sheet(fs, &f, "/data/budget.csv");
    for at in ["A1", "A2", "A3", "A5", "B2", "B3", "B4"] {
        assert_eq!(s2.app.source(at), s.app.source(at), "{at}");
    }
    assert_eq!(num(&s2.app, "B4"), 1050.0);
}

#[test]
fn csv_that_does_not_fit_is_flagged() {
    let f = face(false);
    let mut fs = MemFs::sample(true);
    let long = "x".repeat(80);
    let mut body = format!("{long},ok\n");
    body.push_str(&"1,".repeat(30));
    body.push('\n');
    fs.file("/data/wide.csv", body.as_bytes());
    let s = sheet(fs, &f, "/data/wide.csv");
    // The first 64 bytes of the long field, the 26 columns that fit.
    assert_eq!(s.app.source("A1").len(), 64);
    assert_eq!(s.app.source("B1"), "ok");
    assert_eq!(s.app.source("Z2"), "1");
    s.screen.save("sheet-truncated-en");
    assert_eq!(s.reference_mismatch(), None);
}

#[test]
fn save_as_creates_the_directory_and_read_only_refuses() {
    let f = face(false);
    let mut s = Session::new(Sheet::new(), MemFs::sample(true), &f, Lang::En, Theme::LIGHT);
    s.type_str("5");
    s.key(Key::Enter);
    // No path yet: Ctrl+S asks, prefilled with /data/SHEET.CSV.
    s.key(Key::Ctrl('s'));
    for _ in 0.."/data/SHEET.CSV".len() {
        s.key(Key::Backspace);
    }
    s.type_str("/sheets/new.csv");
    s.key(Key::Enter);
    s.settle();
    assert_eq!(s.fs.data("/sheets/new.csv").unwrap(), b"5\n");
    assert_eq!(s.app.path(), "/sheets/new.csv");
    // Read-only media: nothing is written.
    let mut fs = MemFs::sample(false);
    fs.file("/data/ro.csv", b"1\n");
    let mut s = sheet(fs, &f, "/data/ro.csv");
    s.type_str("2");
    s.key(Key::Enter);
    s.key(Key::Ctrl('s'));
    s.settle();
    assert_eq!(s.fs.data("/data/ro.csv").unwrap(), b"1\n");
    assert!(s.app.modified());
    s.screen.save("sheet-readonly-en");
    s.key(Key::Enter);
    // A failed write leaves the original and no temporary file.
    let mut fs = MemFs::sample(true);
    fs.file("/data/w.csv", b"1\n");
    let mut s = sheet(fs, &f, "/data/w.csv");
    s.type_str("2");
    s.key(Key::Enter);
    s.fs.fail_next = Some(stdapps::sys::status::NO_SPACE);
    s.key(Key::Ctrl('s'));
    s.settle();
    assert_eq!(s.fs.data("/data/w.csv").unwrap(), b"1\n");
    assert!(!s.fs.exists("/data/w.csv.~tmp"));
    assert!(s.app.modified());
}

#[test]
fn quitting_with_changes_asks_and_defaults_to_keep() {
    let f = face(false);
    let mut s = Session::new(Sheet::new(), MemFs::sample(true), &f, Lang::Ja, Theme::LIGHT);
    s.type_str("1");
    s.key(Key::Enter);
    s.key(Key::Esc);
    assert!(!s.exited, "asks first");
    s.screen.save("sheet-unsaved-ja");
    // Enter takes the default (No): still in the sheet.
    s.key(Key::Enter);
    assert_eq!(num(&s.app, "A1"), 1.0);
    s.key(Key::Esc);
    assert!(!s.exited);
    s.key(Key::Char('y'));
    assert!(s.exited);
}

#[test]
fn graph_of_the_current_column() {
    let f = face(false);
    let mut s = Session::new(Sheet::new(), MemFs::sample(true), &f, Lang::En, Theme::LIGHT);
    for v in ["3", "7", "-2", "5", "=A1+A2", "'x", "1"] {
        s.type_str(v);
        s.key(Key::Enter);
    }
    s.key(Key::F(6));
    assert!(s.app.graphing());
    s.screen.save("sheet-graph-en");
    s.key(Key::Esc);
    assert!(!s.app.graphing());
    // An empty column says so instead.
    s.key(Key::Right);
    s.key(Key::F(6));
    assert!(!s.app.graphing());
}
