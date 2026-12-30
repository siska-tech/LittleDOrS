//! Showcase films from the host model: `--ignored`, needs ffmpeg on PATH.
//! 25 frames a second of model time; not the speed of the hardware.
mod common;
use common::*;
use host_sim::{Session, repo};
use stdapps::launcher::Launcher;
use stdapps::ui::Key;
use std::io::Write;
use std::process::{Child, Command, Stdio};

struct Film(Child);

impl Film {
    fn new(name: &str) -> Self {
        let dir = repo().join("target/reports/videos");
        std::fs::create_dir_all(&dir).unwrap();
        let args = "-y -loglevel error -f rawvideo -pix_fmt rgb24 -s 320x320 -r 25 -i - -vf scale=640:640:flags=neighbor -c:v libx264 -preset medium -crf 23 -pix_fmt yuv420p -movflags +faststart";
        Self(Command::new("ffmpeg").args(args.split(' ')).arg(dir.join(name)).stdin(Stdio::piped()).spawn().expect("ffmpeg"))
    }
    fn hold(&mut self, s: &mut Session<Launcher>, seconds: f32) {
        for _ in 0..(seconds * 25.0) as u32 {
            s.fs.now += 40;
            s.settle();
            let mut raw = Vec::with_capacity(320 * 320 * 3);
            for y in 0..320 {
                for x in 0..320 {
                    let (r, g, b) = s.screen.rgb(x, y);
                    raw.extend([r, g, b]);
                }
            }
            self.0.stdin.as_mut().unwrap().write_all(&raw).unwrap();
        }
    }
    fn keys(&mut self, s: &mut Session<Launcher>, keys: &[Key], each: f32) {
        for &k in keys {
            s.key(k);
            self.hold(s, each);
        }
    }
    fn end(mut self) {
        drop(self.0.stdin.take());
        assert!(self.0.wait().unwrap().success());
    }
}

/// A: a tour of the pages in the standard theme.
#[test]
#[ignore]
fn a_tour() {
    let f = host_sim::face(false);
    let mut s = session(media(true, true), FAVS, &f);
    let mut film = Film::new("A-tour-dark.mp4");
    film.hold(&mut s, 1.0);
    use Key::*;
    film.keys(&mut s, &[Right, Right, Down, Left], 0.5);
    film.keys(&mut s, &[Tab, Right, Right, Down], 0.5);
    film.keys(&mut s, &[Tab, Right, Right, Right, Right], 1.0);
    film.keys(&mut s, &[Char('.')], 1.5);
    film.keys(&mut s, &[Esc, Tab, Down, Down], 0.6);
    film.keys(&mut s, &[Tab, Right, Tab, Down, Right, Right], 0.6);
    film.keys(&mut s, &[Esc], 1.0);
    film.end();
}

/// B: the same screens in each theme, and each language.
#[test]
#[ignore]
fn b_themes() {
    let f = host_sim::face(false);
    let mut film = Film::new("B-themes-languages.mp4");
    for look in ["skin=dark", "skin=light", "skin=retro", "theme=mono"] {
        for lang in ["en", "ja", "vi"] {
            let mut s = session(media(true, true), &format!("{look}\nlang={lang}\n{FAVS}"), &f);
            film.keys(&mut s, &[Key::Right, Key::F(6), Key::Right], 0.6);
        }
    }
    film.end();
}

/// C: every saver, and the first key that only wakes.
#[test]
#[ignore]
fn c_protection() {
    let f = host_sim::face(false);
    let mut film = Film::new("C-screen-protection.mp4");
    for kind in ["stars", "logo", "plasma", "aurora", "orbit", "clock"] {
        let mut s = session(media(true, true), &format!("saver={kind},1,0,standard\n{FAVS}"), &f);
        s.fs.now += 59_000;
        film.hold(&mut s, 5.0);
        film.keys(&mut s, &[Key::Right], 0.6);
    }
    film.end();
}
