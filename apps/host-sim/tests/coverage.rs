//! Glyph coverage of the symbols the UI draws, in both shipped LDF1 faces.
//! (U+02B3 ʳ, ⌫, ✓, ≤, ≥ are absent from the faces, so the UI avoids them;
//! see FONT gap.)
use host_sim::face;
use littledors_gui::ldf1::Ldf1Font;

#[test]
fn ui_symbols_are_covered() {
    for compact in [false, true] {
        let bytes = face(compact);
        let f = Ldf1Font::open(&bytes, 2).unwrap();
        let used = "←→↑↓▲▼…·∞π√²×÷−θ∫±^∞°日本語ệắữ";
        let missing: String = used.chars().filter(|&c| !f.covers(c)).collect();
        assert!(missing.is_empty(), "face {compact}: missing [{missing}]");
        let absent: String = "ʳ⌫✓≤≥".chars().filter(|&c| !f.covers(c)).collect();
        eprintln!("face {}: absent (avoided by UI) [{absent}]", if compact { "6x13" } else { "8x16" });
    }
}
