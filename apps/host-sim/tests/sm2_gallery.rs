//! Pictures of every page, theme and language, for the comparison with the
//! approved concepts. Writes to target/sm2-shots; run with `--ignored`.
mod common;
use common::*;
use host_sim::{Session, repo};
use stdapps::launcher::Launcher;
use stdapps::ui::Key;

fn shot(s: &Session<Launcher>, name: &str) {
    assert_eq!(s.reference_mismatch(), None, "{name}");
    let dir = repo().join("target/sm2-shots");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(format!("{name}.png")), s.screen.png()).unwrap();
}

fn gallery(theme: &str) {
    let face = host_sim::face(false);
    for lang in ["en", "ja", "vi"] {
        let look = if theme == "mono" { "theme=mono".into() } else { format!("skin={theme}") };
        let cfg = format!("lang={lang}\n{look}\n{FAVS}");
        let mut s = session(media(true, true), &cfg, &face);
        s.fs.now = 84 * 60_000;
        s.key(Key::Right);
        let take = |s: &mut Session<Launcher>, page: &str| shot(s, &format!("{theme}-{page}-{lang}"));
        take(&mut s, "Home");
        s.key(Key::F(2));
        s.keys(&[Key::Right, Key::Right]);
        take(&mut s, "Apps");
        s.key(Key::F(6));
        take(&mut s, "Games");
        s.key(Key::End);
        take(&mut s, "Games2");
        s.key(Key::Home);
        s.key(Key::Char('.'));
        take(&mut s, "Detail");
        s.keys(&[Key::Esc, Key::F(3), Key::Down]);
        take(&mut s, "Recent");
        s.key(Key::F(4));
        take(&mut s, "System");
        s.keys(&[Key::F(5), Key::Down, Key::Down]);
        take(&mut s, "List");
        s.keys(&[Key::F(4), Key::End]);
        s.key(Key::Left);
        s.key(Key::Enter);
        take(&mut s, "Status");
        s.keys(&[Key::Esc, Key::End, Key::Enter, Key::Down]);
        take(&mut s, "Settings");
        s.keys(&[Key::Down, Key::Down, Key::Down, Key::Down, Key::Right]);
        take(&mut s, "Saver");
        s.keys(&[Key::Esc, Key::Esc]);
        let compact = format!("grid=compact\nview=apps\n{cfg}");
        let s = session(media(true, true), &compact, &face);
        shot(&s, &format!("{theme}-Compact-{lang}"));
        let s = session(media(true, false), &format!("view=games\n{cfg}"), &face);
        shot(&s, &format!("{theme}-NoArt-{lang}"));
    }
}

#[test]
#[ignore]
fn dark() {
    gallery("dark");
}
#[test]
#[ignore]
fn light() {
    gallery("light");
}
#[test]
#[ignore]
fn retro() {
    gallery("retro");
}
#[test]
#[ignore]
fn mono() {
    gallery("mono");
}
