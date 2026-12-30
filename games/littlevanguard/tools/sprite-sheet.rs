//! Standalone contact sheet through the same sprite compositor used by the game.
#[path = "../src/sprite.rs"]
mod sprite;

use sprite::{Sprite::*, row};
use std::fs::File;
use std::io::{self, BufWriter, Write};

fn main() -> io::Result<()> {
    let path = std::env::args_os().nth(1).ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidInput, "pass a destination PPM path")
    })?;
    let mut file = BufWriter::new(File::create(path)?);
    const HEIGHT: usize = 224;
    write!(file, "P6\n320 {HEIGHT}\n255\n")?;
    let frames = [
        (Cruiser, 53, 36),
        (Drill, 160, 36),
        (Citadel, 267, 36),
        (PlayerUp, 32, 94),
        (Player, 80, 94),
        (PlayerDown, 128, 94),
        (Drone, 172, 94),
        (Fighter, 218, 94),
        (Skimmer, 267, 94),
        (Missile, 305, 94),
        (Boat, 36, 146),
        (Destroyer, 98, 146),
        (Rock, 153, 146),
        (Turret, 198, 146),
        (Gate, 240, 146),
        (Module, 286, 146),
        (Cell, 20, 203),
        (Shield, 55, 203),
        (Explosion0, 101, 203),
        (Explosion1, 147, 203),
        (Explosion2, 193, 203),
        (Smoke, 243, 203),
        (Splash, 285, 203),
    ];
    let mut pixels = [0; 320];
    let mut rgb = [0; 320 * 3];
    for y in 0..HEIGHT {
        for (x, pixel) in pixels.iter_mut().enumerate() {
            *pixel = if matches!(y, 70 | 114 | 177) {
                0x32aa
            } else if ((x >> 3) + (y >> 3)) & 1 == 0 {
                0x10a4
            } else {
                0x18c6
            };
        }
        for (sprite, x, center_y) in frames {
            let (_, height) = sprite.dimensions();
            if (y as i16 - center_y).abs() <= height as i16 / 2 {
                row(sprite, x, center_y, y as i16, &mut pixels);
            }
        }
        for (pixel, output) in pixels.iter().zip(rgb.chunks_exact_mut(3)) {
            let r = (pixel >> 11) as u8;
            let g = ((pixel >> 5) & 63) as u8;
            let b = (pixel & 31) as u8;
            output.copy_from_slice(&[
                (r << 3) | (r >> 2),
                (g << 2) | (g >> 4),
                (b << 3) | (b >> 2),
            ]);
        }
        file.write_all(&rgb)?;
    }
    file.flush()
}
