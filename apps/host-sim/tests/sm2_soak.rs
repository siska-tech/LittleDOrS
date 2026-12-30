//! Reliability runs (model). `--ignored`; each test is one parallel part.
mod common;
use common::*;
use host_sim::face;
use stdapps::launcher::Sleep;
use stdapps::ui::Key;

const MIN: u64 = 60_000;

fn random_keys(seed: u32) {
    let f = face(false);
    let mut r = seed;
    let mut next = |n: u32| {
        r ^= r << 13;
        r ^= r >> 17;
        r ^= r << 5;
        (r >> 8) % n
    };
    let theme = ["skin=dark", "skin=light", "skin=retro", "theme=mono"][seed as usize % 4];
    let mut fs = media(true, true);
    let mut done = 0;
    let mut cfg = format!("{theme}\n{FAVS}");
    // The app is started again after each exit, as the Core does.
    'run: loop {
        let mut s = session(fs, &cfg, &f);
        while done < 10_000 {
            let k = match next(40) {
                0..=4 => Key::Right,
                5..=8 => Key::Left,
                9..=13 => Key::Down,
                14..=17 => Key::Up,
                18..=20 => Key::F(1 + next(6) as u8),
                21 | 22 => Key::Tab,
                23 => Key::PageDown,
                24 => Key::PageUp,
                25 => Key::Home,
                26 => Key::End,
                27 => Key::Char(' '),
                28 => Key::Char('.'),
                29 => Key::Char('/'),
                30 => Key::Char((b'a' + next(26) as u8) as char),
                31 => Key::Backspace,
                32 => Key::Delete,
                33 => Key::F(7 + next(4) as u8),
                34 | 35 => Key::Esc,
                36 => Key::Char('p'),
                37 => {
                    // Pull or insert the card.
                    if s.fs.exists("/sd") {
                        s.fs.remove_tree("/sd");
                    } else {
                        let full = media(true, true);
                        for p in full.paths().iter().filter(|p| p.starts_with("/sd")) {
                            match full.data(p) {
                                Some(d) if !d.is_empty() => s.fs.file(p, d),
                                _ => s.fs.mkdir_p(p),
                            }
                        }
                    }
                    s.fs.now += 1500;
                    s.settle();
                    continue;
                }
                38 => {
                    s.fs.now += u64::from(next(12)) * MIN;
                    s.settle();
                    continue;
                }
                _ => Key::Enter,
            };
            s.key(k);
            done += 1;
            if done % 4 == 0 {
                assert_eq!(s.reference_mismatch(), None, "seed {seed} key {done} {k:?} {:?} {:?} {:?}", s.app.view(), s.app.selected_key().as_str(), s.app.message_text(s.lang));
            }
            if s.exited {
                fs = s.into_fs();
                cfg = String::from_utf8(fs.data("/etc/sysmgr.cfg").unwrap().to_vec()).unwrap();
                continue 'run;
            }
        }
        break;
    }
}

#[test]
#[ignore]
fn keys_1() { random_keys(0x1111_1110) }
#[test]
#[ignore]
fn keys_2() { random_keys(0x2222_2225) }
#[test]
#[ignore]
fn keys_3() { random_keys(0x3333_333A) }
#[test]
#[ignore]
fn keys_4() { random_keys(0x4444_4443) }
#[test]
#[ignore]
fn keys_5() { random_keys(0x5555_5554) }
#[test]
#[ignore]
fn keys_6() { random_keys(0x6666_6661) }
#[test]
#[ignore]
fn keys_7() { random_keys(0x7777_7776) }
#[test]
#[ignore]
fn keys_8() { random_keys(0x0888_888B) }

/// Saver and black, entered and left: the screen always comes back.
fn cycles(kind: &str) {
    let f = face(false);
    let mut s = session(media(true, true), &format!("saver={kind},1,5,showcase\n{FAVS}"), &f);
    for n in 0..2_500u32 {
        s.fs.now = s.fs.now / (60 * MIN) * 60 * MIN + 60 * MIN;
        s.key(Key::F(1 + (n % 6) as u8)); // wakes from the last round
        s.key(Key::F(1 + (n % 6) as u8));
        let (view, key) = (s.app.view(), s.app.selected_key());
        s.fs.now += MIN;
        s.settle();
        assert_eq!(s.app.sleep(), Sleep::Saver(false));
        for _ in 0..3 {
            s.fs.now += 40;
            s.settle();
        }
        if n % 5 == 0 {
            s.fs.now += 5 * MIN;
            s.settle();
            assert_eq!(s.app.sleep(), Sleep::Black);
        }
        s.key(Key::Enter);
        assert!(s.app.sleep() == Sleep::Awake && !s.exited);
        assert_eq!((s.app.view(), s.app.selected_key().as_str()), (view, key.as_str()));
        if n % 25 == 0 {
            assert_eq!(s.reference_mismatch(), None);
        }
    }
}

#[test]
#[ignore]
fn cycles_stars() { cycles("stars") }
#[test]
#[ignore]
fn cycles_logo() { cycles("logo") }
#[test]
#[ignore]
fn cycles_plasma() { cycles("plasma") }
#[test]
#[ignore]
fn cycles_clock() { cycles("clock") }

/// One hour of each moving saver in Showcase, 25 steps a second.
fn hour(kind: &str) {
    let f = face(false);
    let mut s = session(media(true, true), &format!("saver={kind},1,0,showcase\n"), &f);
    s.fs.now += MIN;
    s.settle();
    let calls = s.fs.calls;
    for n in 0..90_000u32 {
        s.fs.now += 40;
        s.settle();
        if n % 9_000 == 0 {
            assert_eq!(s.reference_mismatch(), None);
        }
    }
    assert_eq!((s.app.sleep(), s.fs.calls), (Sleep::Saver(false), calls));
}

#[test]
#[ignore]
fn hour_stars() { hour("stars") }
#[test]
#[ignore]
fn hour_aurora() { hour("aurora") }
#[test]
#[ignore]
fn hour_orbit() { hour("orbit") }
#[test]
#[ignore]
fn hour_logo() { hour("logo") }

/// Eight hours awake, a turn every 50 ms, protection off: one small clock
/// update a minute and nothing else.
#[test]
#[ignore]
fn idle_eight_hours() {
    let f = face(false);
    let mut s = session(media(true, true), "saver=stars,0,0,eco\n", &f);
    let px = s.screen.presenter.pixels;
    for _ in 0..8 * 60 * 60 * 20 {
        s.fs.now += 49;
        s.settle();
    }
    let sent = s.screen.presenter.pixels - px;
    assert!(sent <= 480 * 190 * 22, "{sent}");
    assert!(sent > 0);
    assert_eq!(s.reference_mismatch(), None);
    println!("idle 8 h: {sent} px sent");
}
