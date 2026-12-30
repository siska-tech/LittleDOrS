// SPDX-License-Identifier: Apache-2.0
//! The application on the host harness of the standard apps.
use gui_sample::Tip;
use host_sim::{MemFs, Session};
use stdapps::ui::{Key, Lang, Theme};

/// The font of the standard apps. `scripts/make-compact-ldf1.mjs` makes it.
fn face() -> Option<Vec<u8>> {
    std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../../../target/standard-apps/face13.ldf")).ok()
}

#[test]
fn the_bill_is_covered() {
    let Some(face) = face() else { return eprintln!("skipped: no target/standard-apps/face13.ldf") };
    let mut s = Session::new(Tip::new(), MemFs::new(true), &face, Lang::En, Theme::LIGHT);
    // Compare each change with a complete picture: a forgotten damage
    // rectangle fails here.
    s.check = true;
    s.type_str("1000");
    assert_eq!(s.app.each(), Some(550)); // 1000 + 10 %, two people
    s.key(Key::Down);
    s.key(Key::Right);
    assert_eq!(s.app.each(), Some(367)); // rounded up
    s.key(Key::Down);
    for _ in 0..3 {
        s.key(Key::Left);
    }
    assert_eq!(s.app.each(), Some(334));
    s.type_str("abc");
    s.lang = Lang::Ja;
    s.redraw();
    let out = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../target/sim");
    std::fs::create_dir_all(&out).unwrap();
    std::fs::write(out.join("gui.png"), s.screen.png()).unwrap();
    s.key(Key::Esc);
    assert!(s.exited);
}
