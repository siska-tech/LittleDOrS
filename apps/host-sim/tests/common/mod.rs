//! The media of a full product: internal apps, and the games with their
//! sidecars and optional title art on a card.
#![allow(dead_code)]
use host_sim::{MemFs, Session, repo};
use stdapps::launcher::{Launcher, art};
use stdapps::ui::{Lang, Theme};

pub const GAMES: [&str; 6] = ["breeze", "mango", "lantern", "lagoon", "lodestar", "windmill"];

/// A sidecar as a game has it. The games are made up.
fn sidecar(i: usize) -> Vec<u8> {
    let name = ["Breeze", "Mango Island", "Lantern Hall", "Lagoon", "Lodestar", "Windmill"][i];
    let ja = ["そよ風", "マンゴー島", "灯籠の広間", "青い入り江", "北極星", "風車の町"][i];
    let genre = [("Air race", "空のレース", "Đua trên không"), ("Platformer", "横スクロール", "Đi cảnh"), ("Roguelike", "ローグライク", "Roguelike")][i % 3];
    let icon = if i.is_multiple_of(2) { format!("hex:{}", "00ffff00".repeat(32)) } else { "game".into() };
    format!(
        "name={name}\nname.ja={ja}\nname.vi={name}\nshort={}\ncategory=games\ndesc=A made-up game for the tests\ndesc.ja=試験のための架空のゲーム\ndesc.vi=Trò chơi tưởng tượng để thử\ngenre={}\ngenre.ja={}\ngenre.vi={}\nversion=1.0.0\nicon={icon}\n",
        name.split(' ').next().unwrap(), genre.0, genre.1, genre.2
    )
    .into_bytes()
}

/// Title art in the format of `launcher/art.rs`: rings around a point, in
/// colours of their own for each game.
fn title_art(i: usize) -> Vec<u8> {
    let color = |k: usize, n: usize| {
        let (r, g, b) = ((k * 31 / n + i * 5) % 32, (k * 63 / n + i * 17) % 64, (31 - k * 31 / n + i * 9) % 32);
        ((r << 11 | g << 5 | b) as u16).to_le_bytes()
    };
    let ring = |x: usize, y: usize, w: usize, h: usize, n: usize| {
        let (dx, dy) = (x.abs_diff(w * (i + 1) / 7), y.abs_diff(h / 2));
        ((dx * dx + dy * dy) * 4 / h % n) as u8
    };
    let mut out = b"LDA1".to_vec();
    out.extend([64, 1, 112, 0, 64, 0, 0, 0, 0, 0, 0, 0]);
    out.extend((0..64).flat_map(|k| color(k, 64)));
    for size in [16, 40, 48, 56] {
        out.extend((0..size * size).map(|p| ring(p % size, p / size, size, size, 64)));
    }
    out.extend((0..256).flat_map(|k| color(k, 256)));
    out.extend((0..320 * 112).map(|p| ring(p % 320, p / 320, 320, 112, 256)));
    assert_eq!(out.len(), 43_792);
    out
}

/// `ART=0` drops the art, as on a card without it.
pub fn media(writable: bool, art: bool) -> MemFs {
    let mut fs = MemFs::new(writable);
    for d in ["/bin", "/etc", "/assets", "/sd", "/sd/bin"] {
        fs.mkdir_p(d);
    }
    for f in ["files", "calc", "littwren", "edit", "notes", "sheet", "organizer", "megademo", "gfxdemo", "ltracker", "lcircuit", "launcher", "editor"] {
        fs.file(&format!("/bin/{f}.xap"), &[0; 4096]);
    }
    let read = |p: &str| std::fs::read(repo().join(p)).unwrap_or_else(|e| panic!("{p}: {e}"));
    for f in ["ltracker", "lcircuit"] {
        fs.file(&format!("/bin/{f}.xai"), &read(&format!("apps/host-sim/tests/media/{f}.xai")));
    }
    let mut xap = b"LDM1\x01\x00\x40\x00\x01\x01".to_vec();
    xap.extend([littledors_sdk::ABI_MAJOR, littledors_sdk::ABI_MINOR]);
    xap.resize(90_000, 0);
    for (i, g) in GAMES.into_iter().enumerate() {
        fs.file(&format!("/sd/bin/{g}.xap"), &xap);
        fs.file(&format!("/sd/bin/{g}.xai"), &sidecar(i));
        if art {
            fs.file(&format!("/sd/bin/{g}.lda"), &title_art(i));
        }
    }
    fs
}

pub const FAVS: &str = "fav=files.xap\nfav=calc.xap\nfav=littwren.xap\nfav=breeze.xap\nfav=ltracker.xap\nfav=edit.xap\nfav=notes.xap\nfav=mango.xap\nrun=breeze.xap\nrun=edit.xap\nrun=mango.xap\nrun=calc.xap\nrun=ltracker.xap\n";

pub fn launcher() -> Launcher {
    let mut l = Launcher::new();
    l.lend_art(Box::leak(vec![0; art::POOL].into_boxed_slice()));
    l
}

pub fn session<'f>(mut fs: MemFs, cfg: &str, face: &'f [u8]) -> Session<'f, Launcher> {
    fs.file("/etc/sysmgr.cfg", cfg.as_bytes());
    let mut s = Session::new(launcher(), fs, face, Lang::En, Theme::LIGHT);
    s.redraw();
    s
}
