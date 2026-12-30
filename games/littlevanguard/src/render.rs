//! Compose one RGB565 row. Coordinates are logical pixels, with HUD below play.
use crate::backdrop;
use crate::game::ShotKind;
use crate::player::{GADGETS, WEAPONS};
use crate::sprite::{self, Sprite};
use crate::stage::{EnemyKind, STAGES, triangle};
use crate::{FIELD, Game, HEIGHT, Screen, WIDTH};

mod panel;
pub use panel::panel_row;

type Row = [u16; WIDTH];
const fn rgb(r: u16, g: u16, b: u16) -> u16 {
    (r >> 3) << 11 | (g >> 2) << 5 | b >> 3
}
const PAPER: u16 = rgb(228, 244, 247);
const AIR: u16 = rgb(119, 226, 255);
const GOLD: u16 = rgb(255, 183, 82);
const HURT: u16 = rgb(255, 80, 88);
const BLACK: u16 = rgb(5, 12, 24);
const FRAME: u16 = rgb(29, 68, 96);

fn span(out: &mut Row, left: i16, right: i16, color: u16) {
    let left = left.clamp(0, WIDTH as i16) as usize;
    let right = right.clamp(0, WIDTH as i16) as usize;
    if left < right {
        out[left..right].fill(color);
    }
}
fn box_row(out: &mut Row, y: i16, x: i16, top: i16, width: i16, height: i16, color: u16) {
    if (top..top + height).contains(&y) {
        span(out, x, x + width, color);
    }
}

fn ocean(game: &Game, y: i16, out: &mut Row) {
    backdrop::row(0, game.scroll, game.age, y, game.dusk, false, out);
    if y >= 136 {
        let dusk = game.dusk;
        let sun_x = backdrop::ocean_sun_x(game.scroll);
        // Precompute dusk-adjusted ocean palette once per scanline (zero per-column shift)
        let c_foam0 = backdrop::dusk_rgb565(rgb(228, 244, 242), dusk);
        let c_sun0 = backdrop::dusk_rgb565(rgb(246, 198, 138), dusk);
        let c_crest0 = backdrop::dusk_rgb565(rgb(142, 192, 198), dusk);
        let c_foam1 = backdrop::dusk_rgb565(rgb(192, 222, 224), dusk);
        let c_sun1 = backdrop::dusk_rgb565(rgb(232, 166, 112), dusk);
        let c_top1 = backdrop::dusk_rgb565(rgb(44, 108, 126), dusk);
        let c_foam2 = backdrop::dusk_rgb565(rgb(96, 152, 164), dusk);
        let c_sun2 = backdrop::dusk_rgb565(rgb(168, 114, 88), dusk);
        let c_slope2 = backdrop::dusk_rgb565(rgb(32, 82, 104), dusk);
        let c_mid2 = backdrop::dusk_rgb565(rgb(22, 62, 86), dusk);
        let c_deep_hi = backdrop::dusk_rgb565(rgb(18, 52, 74), dusk);
        let c_deep = backdrop::dusk_rgb565(rgb(10, 32, 52), dusk);
        let age_half = (game.age >> 1) as i16;
        let deep_row = (y & 3) == 1;
        for x in (0..WIDTH as i16).step_by(4) {
            let col = x as usize / 4;
            let (_, surface) = game.ground[col];
            if y >= surface {
                let depth = y - surface;
                let foam = game.water.foam[col];
                let slope = game.water.slope_at_col(col);
                let d0 = (x - sun_x).abs();
                let d1 = (x - (sun_x + 256)).abs();
                let d2 = (x - (sun_x - 256)).abs();
                let sun_dist = d0.min(d1).min(d2);
                let sun_glint = sun_dist < 28 + depth
                    && (slope < -1 || (depth <= 2 && ((x + y * 3 + age_half) & 7) < 4));
                let color = match depth {
                    0 => {
                        if foam > 24 || slope.abs() >= 2 {
                            c_foam0
                        } else if sun_glint {
                            c_sun0
                        } else {
                            c_crest0
                        }
                    }
                    1 | 2 => {
                        if foam > 72 {
                            c_foam1
                        } else if sun_glint {
                            c_sun1
                        } else {
                            c_top1
                        }
                    }
                    3..=6 => {
                        if foam > 120 && ((x + y * 3) & 7) < 4 {
                            c_foam2
                        } else if sun_glint && (y & 1) == 0 {
                            c_sun2
                        } else if slope < -2 {
                            c_slope2
                        } else {
                            c_mid2
                        }
                    }
                    _ if deep_row && ((i32::from(x + y * 5) + (game.scroll >> 1)) & 31) < 9 => {
                        c_deep_hi
                    }
                    _ => c_deep,
                };
                span(out, x, x + 4, color);
            }
        }
    }
}
fn industrial(game: &Game, y: i16, out: &mut Row, cavern: bool) {
    let scroll = game.scroll;
    let escape_alert = !cavern && game.screen == Screen::Escape && (game.age / 8) % 2 == 0;
    backdrop::row(if cavern { 1 } else { 2 }, scroll, game.age, y, 0, escape_alert, out);
    // Foreground collision rock walls / armored bulkheads (exact match to game.ground bounds,
    // unified in palette and material texture with the LV-F13/F14 painted stage backdrops)
    for x in (0..320).step_by(4) {
        let (top, bottom) = game.ground[x as usize / 4];
        let depth = (top - y).max(y - bottom + 1);
        if depth < 0 {
            continue;
        }
        let tile = (i32::from(x) + scroll).rem_euclid(if cavern { 59 } else { 36 });
        let color = if cavern {
            let ceiling = y < top;
            let crag = ((tile * 13 + i32::from(y) * 7) ^ (tile * 3)).rem_euclid(17);
            match depth {
                0 => {
                    if crag == 0 {
                        rgb(244, 148, 66) // hot lava-lit mineral crest
                    } else if ceiling {
                        rgb(214, 108, 54) // warm under-lit stalactite rim
                    } else {
                        rgb(186, 86, 48) // basalt floor rim
                    }
                }
                1..=3 => {
                    if crag < 5 {
                        rgb(118, 56, 40)
                    } else {
                        rgb(88, 42, 34)
                    }
                }
                4..=9 => {
                    if crag == 1 && (tile + i32::from(y)) % 19 == 0 {
                        rgb(196, 82, 36) // recessed magma fissure vein
                    } else if (tile + i32::from(y) * 2).rem_euclid(13) < 4 {
                        rgb(64, 34, 30) // stratified basalt ridge
                    } else if crag < 4 {
                        rgb(28, 16, 18) // dark rock shadow
                    } else {
                        rgb(44, 24, 24)
                    }
                }
                _ => {
                    if (tile * 3 + i32::from(y)).rem_euclid(15) < 4 {
                        rgb(36, 20, 22)
                    } else {
                        rgb(22, 12, 15)
                    }
                }
            }
        } else {
            match depth {
                0 => {
                    if tile < 4 {
                        rgb(84, 104, 118) // panel seam bevel
                    } else {
                        rgb(122, 148, 164) // machined gunmetal rim
                    }
                }
                1 => rgb(68, 86, 102),
                2..=4 => {
                    if tile >= 4 && tile < 12 && (tile + i32::from(y)).rem_euclid(8) < 4 {
                        if escape_alert {
                            rgb(216, 74, 58)
                        } else {
                            rgb(196, 128, 56) // muted industrial ochre hatch stripe
                        }
                    } else {
                        rgb(36, 48, 60)
                    }
                }
                _ if tile < 4 || depth % 12 == 0 => rgb(24, 34, 44), // dark recessed bulkhead seam
                _ if tile == 4 && depth % 12 == 2 => rgb(78, 98, 114), // corner rivet highlight
                _ if tile >= 16 && tile < 24 && depth % 12 == 6 => {
                    if escape_alert {
                        rgb(176, 62, 58) // alert conduit glow
                    } else {
                        rgb(74, 158, 174) // recessed reactor conduit slit
                    }
                }
                _ => rgb(48, 64, 78), // matte gunmetal armor plate
            }
        };
        span(out, x, x + 4, color);
    }
}
fn title_back(game: &Game, y: i16, out: &mut Row) {
    let y64 = (y / 5) as u16;
    out.fill(rgb(7 + y64 / 2, 13 + y64 / 2, 35 + y64));
    for n in 0..26 {
        let x = ((n * 71 + 16 - (game.age / 4) as i32).rem_euclid(335) - 7) as i16;
        let star = (n * 97 % 178) as i16;
        if y == star {
            span(out, x, x + 1 + (n % 2) as i16, rgb(93, 158, 181));
        }
    }
    if (74..164).contains(&y) {
        let dy = (y - 120).abs();
        let extent = (75 - dy * dy / 32).max(0);
        span(
            out,
            225 - extent,
            225 + extent,
            rgb(12 + (dy / 7) as u16, 45, 77),
        );
        if y % 4 == 1 {
            span(out, 225 - extent, 225 + extent, rgb(20, 66, 101));
        }
        if extent > 0 {
            span(out, 225 - extent, 227 - extent, rgb(58, 111, 143));
        }
    }
    if y >= 155 {
        let dist = y - 155;
        if matches!(dist, 0 | 4 | 10 | 18 | 29 | 44) {
            out.fill(rgb(34, 68, 94));
        }
        for n in -6i16..=6 {
            let x = 160 + n * (13 + dist);
            span(out, x, x + 1, FRAME);
        }
    }
}

fn combat(game: &Game, y: i16, out: &mut Row) {
    if game.stage == 0 {
        ocean(game, y, out);
    } else {
        industrial(game, y, out, game.stage == 1);
    }
    // Background ambient particles (embers, wake foam, thruster trails, diffusing smoke, dust) behind actors.
    // Legacy stacked round explosion icons (`game.particles`) are retired in favor of `game.vfx`
    // (incandescent flash + organic translucent fireballs + radial sparks + shrapnel + pressure rings).
    game.vfx.render_row(y, out, true);
    for enemy in &game.enemies {
        if enemy.hp == 0 {
            continue;
        }
        let (x, ey) = enemy.pos();
        let sprite = match enemy.kind {
            EnemyKind::Fighter => Sprite::Fighter,
            EnemyKind::Skimmer => Sprite::Skimmer,
            EnemyKind::Boat => Sprite::Boat,
            EnemyKind::Destroyer => Sprite::Destroyer,
            EnemyKind::Rock => Sprite::Rock,
            EnemyKind::Turret => Sprite::Turret,
            EnemyKind::Gate => Sprite::Gate,
        };
        let tint = if enemy.flash > 0 { Some(PAPER) } else { None };
        sprite::row_tinted(sprite, x, ey, y, out, tint);
        if matches!(enemy.kind, EnemyKind::Boat | EnemyKind::Destroyer) {
            if y == ey + 4 {
                span(out, x + 8, x + 24, 0x35d7);
            }
            if enemy.hp < 7 {
                sprite::row(Sprite::Smoke, x, ey - 10, y, out);
            }
        }
    }
    if let Some(boss) = game.boss {
        if boss.dying < 105 {
            let sprite = match game.stage {
                0 => Sprite::Cruiser,
                1 => Sprite::Drill,
                _ => Sprite::Citadel,
            };
            let btint = if boss.flash > 0 { Some(PAPER) } else { None };
            sprite::row_tinted(sprite, boss.x, boss.y, y, out, btint);
            for part in 1..=2 {
                let (x, ey) = boss.part(game.stage, part);
                if boss.health[part] > 0 {
                    sprite::row_tinted(Sprite::Module, x, ey, y, out, btint);
                } else if (game.age / 4 + part as u32) % 3 != 0 {
                    sprite::row(Sprite::Smoke, x, ey - 4, y, out);
                }
            }
            // Expanding shockwave ring during boss final destruction
            if boss.dying > 0 {
                let r = ((boss.dying % 24) * 3) as i16;
                let dy = (y - boss.y).abs();
                if dy <= r {
                    let dx = r - dy / 2;
                    if dy == r || (r - dy) <= 2 {
                        span(out, boss.x - dx, boss.x + dx, GOLD);
                    } else {
                        span(out, boss.x - dx, boss.x - dx + 3, PAPER);
                        span(out, boss.x + dx - 3, boss.x + dx, PAPER);
                    }
                }
            }
            if let Some((left, beam, active)) = boss.laser(game.stage) {
                let seg = if active {
                    Sprite::VfxBossLaserBeam
                } else {
                    Sprite::VfxBossLaserWarn
                };
                if (y - beam).abs() <= 5 {
                    let mut lx = left - 16;
                    while lx > -16 {
                        sprite::row(seg, lx, beam, y, out);
                        lx -= 32;
                    }
                }
            }
        }
    }
    for pickup in &game.pickups {
        if pickup.life == 0 || pickup.life < 50 && pickup.life % 8 >= 4 {
            continue;
        }
        let sway = triangle(i32::from(pickup.life) * 3, 61) / 25;
        sprite::row(
            if pickup.shield {
                Sprite::Shield
            } else {
                Sprite::Cell
            },
            pickup.x / 16,
            pickup.y / 16 + sway,
            y,
            out,
        );
    }
    // Foreground physical combat particles (water droplet fans, sparks, metal debris, shield glints)
    // Rendered BEFORE shots so enemy bullets always remain 100% readable!
    game.vfx.render_row(y, out, false);
    for shot in &game.shots {
        if shot.life == 0 {
            continue;
        }
        let (x, sy) = shot.pos();
        let d = (y - sy).abs();
        if d > 8 {
            continue;
        }
        match shot.kind {
            ShotKind::Homing | ShotKind::Rocket => sprite::row(Sprite::Missile, x, sy, y, out),
            ShotKind::Pulse => {
                let spr = if shot.vy != 0 { Sprite::VfxSpread } else { Sprite::VfxPulse };
                sprite::row(spr, x, sy, y, out);
            }
            ShotKind::Beam => sprite::row(Sprite::VfxLaserSeg, x, sy, y, out),
            ShotKind::Blast => sprite::row(Sprite::VfxPlasmaBlast, x, sy, y, out),
            ShotKind::Hostile => sprite::row(Sprite::VfxEnemyOrb, x, sy, y, out),
        }
    }
    let (x, py) = game.player.pos();
    if game.drone > 0 {
        sprite::row(Sprite::Drone, x - 5, py + 15, y, out);
    }
    if (game.player.invuln / 4) % 3 != 1 && !matches!(game.screen, Screen::Debrief | Screen::Ending)
    {
        let art = match game.player.bank {
            -3..=-2 => Sprite::PlayerUp,
            2..=3 => Sprite::PlayerDown,
            _ => Sprite::Player,
        };
        let launching = game.screen == Screen::Launch;
        let boosting = game.player.thrust > 0 || launching;
        let braking = game.player.thrust < 0 && !launching;
        let thr = if boosting || (game.player.thrust == 0 && game.age % 2 == 0) {
            Sprite::VfxThruster0
        } else {
            Sprite::VfxThruster1
        };
        let thr_x = x - 21 - if boosting { 2 } else if braking { -2 } else { 0 };
        sprite::row(thr, thr_x, py, y, out);
        if boosting && (y - py).abs() <= 2 {
            // Twin-turbine afterburner plasma streak during boost / launch
            let len = if launching { 14 } else { 10 } - (y - py).abs() * 3;
            span(out, x - 19 - len, x - 18, if y == py { PAPER } else { AIR });
        } else if braking && (y - py).abs() == 5 {
            // Forward canard retro-thruster flare when braking
            span(out, x + 5, x + 9, GOLD);
        }
        let dmg_tint = if game.player.shield == 0 && (game.age / 14) % 5 == 0 {
            Some(rgb(255, 164, 148))
        } else {
            None
        };
        sprite::row_tinted(art, x, py, y, out, dmg_tint);
        if game.player.invuln > 0 && (y - py).abs() <= 11 {
            let dy = (y - py).abs();
            let rx = 20 - dy / 2;
            if dy == 11 {
                span(out, x - rx, x + rx, AIR);
            } else if (game.age + y as u32) % 2 == 0 {
                span(out, x - rx, x - rx + 1, AIR);
                span(out, x + rx - 1, x + rx, AIR);
            }
        }
    }
}

fn glyph(byte: u8) -> [u8; 7] {
    match byte {
        b'A' => [14, 17, 17, 31, 17, 17, 17],
        b'B' => [30, 17, 17, 30, 17, 17, 30],
        b'C' => [14, 17, 16, 16, 16, 17, 14],
        b'D' => [30, 17, 17, 17, 17, 17, 30],
        b'E' => [31, 16, 16, 30, 16, 16, 31],
        b'F' => [31, 16, 16, 30, 16, 16, 16],
        b'G' => [14, 17, 16, 23, 17, 17, 15],
        b'H' => [17, 17, 17, 31, 17, 17, 17],
        b'I' => [31, 4, 4, 4, 4, 4, 31],
        b'J' => [7, 2, 2, 2, 18, 18, 12],
        b'K' => [17, 18, 20, 24, 20, 18, 17],
        b'L' => [16, 16, 16, 16, 16, 16, 31],
        b'M' => [17, 27, 21, 21, 17, 17, 17],
        b'N' => [17, 25, 21, 19, 17, 17, 17],
        b'O' => [14, 17, 17, 17, 17, 17, 14],
        b'P' => [30, 17, 17, 30, 16, 16, 16],
        b'Q' => [14, 17, 17, 17, 21, 18, 13],
        b'R' => [30, 17, 17, 30, 20, 18, 17],
        b'S' => [15, 16, 16, 14, 1, 1, 30],
        b'T' => [31, 4, 4, 4, 4, 4, 4],
        b'U' => [17, 17, 17, 17, 17, 17, 14],
        b'V' => [17, 17, 17, 17, 17, 10, 4],
        b'W' => [17, 17, 17, 21, 21, 21, 10],
        b'X' => [17, 17, 10, 4, 10, 17, 17],
        b'Y' => [17, 17, 10, 4, 4, 4, 4],
        b'Z' => [31, 1, 2, 4, 8, 16, 31],
        b'0' => [14, 17, 19, 21, 25, 17, 14],
        b'1' => [4, 12, 4, 4, 4, 4, 14],
        b'2' => [14, 17, 1, 2, 4, 8, 31],
        b'3' => [30, 1, 1, 14, 1, 1, 30],
        b'4' => [2, 6, 10, 18, 31, 2, 2],
        b'5' => [31, 16, 16, 30, 1, 1, 30],
        b'6' => [14, 16, 16, 30, 17, 17, 14],
        b'7' => [31, 1, 2, 4, 8, 8, 8],
        b'8' => [14, 17, 17, 14, 17, 17, 14],
        b'9' => [14, 17, 17, 15, 1, 1, 14],
        b'-' => [0, 0, 0, 31, 0, 0, 0],
        b'/' => [1, 1, 2, 4, 8, 16, 16],
        b'.' => [0, 0, 0, 0, 0, 12, 12],
        b',' => [0, 0, 0, 0, 0, 12, 8],
        b'!' => [4, 4, 4, 4, 4, 0, 4],
        b'?' => [14, 17, 1, 2, 4, 0, 4],
        b'<' => [0, 2, 4, 8, 4, 2, 0],
        b'>' => [0, 8, 4, 2, 4, 8, 0],
        b'+' => [0, 4, 4, 31, 4, 4, 0],
        _ => [0; 7],
    }
}
fn text(out: &mut Row, y: i16, x: i16, top: i16, label: &[u8], scale: i16, color: u16) {
    if !(top..top + 7 * scale).contains(&y) {
        return;
    }
    let r = ((y - top) / scale) as usize;
    for (i, byte) in label.iter().enumerate() {
        let px = x + i as i16 * 6 * scale;
        let mask = glyph(*byte)[r];
        for bit in 0..5 {
            if mask & (16 >> bit) != 0 {
                span(out, px + bit * scale, px + (bit + 1) * scale, color);
            }
        }
    }
}
fn headline(out: &mut Row, y: i16, x: i16, top: i16, label: &str, height: i16, color: u16) {
    crate::typography::row(out, (x + 1, top + 1), y, height, label, BLACK);
    crate::typography::row(out, (x, top), y, height, label, color);
}
/// The mark of Siska Tech Lab., 50 x 50: rectangles as x, y, width, height.
const MARK: [[u8; 4]; 16] = [
    [7, 7, 36, 4], [7, 39, 36, 4], [7, 11, 4, 28], [39, 11, 4, 28],
    [14, 0, 4, 7], [14, 43, 4, 7], [0, 14, 7, 4], [43, 14, 7, 4],
    [23, 0, 4, 7], [23, 43, 4, 7], [0, 23, 7, 4], [43, 23, 7, 4],
    [32, 0, 4, 7], [32, 43, 4, 7], [0, 32, 7, 4], [43, 32, 7, 4],
];

fn center(out: &mut Row, y: i16, top: i16, label: &str, scale: i16, color: u16) {
    if scale > 1 {
        let height = scale * 7 + 2;
        let step = crate::typography::advance(height);
        let left = 160 - (label.len() as i16 * step - 2) / 2;
        headline(out, y, left, top, label, height, color);
    } else {
        text(
            out,
            y,
            160 - (label.len() as i16 * 6 - 1) / 2,
            top,
            label.as_bytes(),
            1,
            color,
        );
    }
}
fn number<const N: usize>(mut value: u32) -> [u8; N] {
    let mut digits = [b'0'; N];
    for digit in digits.iter_mut().rev() {
        *digit = b'0' + (value % 10) as u8;
        value /= 10;
    }
    digits
}
fn card(out: &mut Row, y: i16, top: i16, height: i16) {
    box_row(out, y, 22, top, 276, height, BLACK);
    if y == top || y == top + height - 1 {
        span(out, 22, 298, FRAME);
    }
    if y == top + 3 || y == top + height - 4 {
        span(out, 22, 55, AIR);
        span(out, 265, 298, AIR);
    }
}
fn hud(game: &Game, y: i16, out: &mut Row) {
    out.fill(BLACK);
    if y == 176 {
        out.fill(FRAME);
        span(out, 6, 48, AIR);
        span(out, 272, 314, GOLD);
    }
    if game.screen == Screen::Title {
        return;
    }
    text(out, y, 7, 181, b"SCORE", 1, AIR);
    text(out, y, 43, 181, &number::<8>(game.score), 1, PAPER);
    text(out, y, 7, 191, b"CHAIN", 1, AIR);
    text(
        out,
        y,
        43,
        191,
        &number::<2>(u32::from(game.combo)),
        1,
        if game.combo >= 8 { HURT } else { GOLD },
    );
    text(out, y, 76, 191, b"LIVES", 1, AIR);
    text(
        out,
        y,
        112,
        191,
        &number::<1>(u32::from(game.player.lives)),
        1,
        PAPER,
    );
    let link_col = [AIR, GOLD, PAPER][game.player.mode as usize];
    box_row(out, y, 138, 180, 3, 17, link_col);
    text(
        out,
        y,
        144,
        181,
        WEAPONS[game.player.mode as usize].as_bytes(),
        1,
        link_col,
    );
    text(
        out,
        y,
        144,
        191,
        GADGETS[game.player.mode as usize].as_bytes(),
        1,
        PAPER,
    );
    text(out, y, 192, 181, b"LV", 1, AIR);
    text(
        out,
        y,
        205,
        181,
        &number::<1>(u32::from(game.player.power + 1)),
        1,
        GOLD,
    );
    for i in 0..3 {
        let active = i < game.player.shield as i16;
        box_row(out, y, 218 + i * 9, 181, 7, 6, if active { AIR } else { FRAME });
        if active {
            box_row(out, y, 220 + i * 9, 183, 3, 2, PAPER);
        }
    }
    text(out, y, 250, 181, b"SHIELD", 1, if game.player.shield == 0 { HURT } else { AIR });
    box_row(out, y, 193, 191, 109, 6, FRAME);
    let gauge_col = if game.player.charge >= 31 && (game.age / 6) % 2 == 0 {
        PAPER
    } else {
        GOLD
    };
    box_row(out, y, 194, 192, i16::from(game.player.charge), 4, gauge_col);
    if game.player.cells > 0 {
        box_row(out, y, 300, 183, 4 * i16::from(game.player.cells), 3, GOLD);
    }
}

fn ending_back(game: &Game, y: i16, out: &mut Row) {
    // Dawn sky over liberated ocean cities
    if y < 118 {
        let t = y as u16;
        let r = 16 + (t * t) / 59;
        let g = 42 + (t * t) / 88;
        let b = (86 + t / 2).min(148);
        out.fill(rgb(r.min(255), g.min(255), b));
        // Rising golden sun on horizon
        if y >= 78 {
            let dy = 118 - y;
            let rad = (34 * 34 - i32::from(dy) * i32::from(dy)).max(0);
            let mut w = 0i16;
            while i32::from(w + 1) * i32::from(w + 1) <= rad {
                w += 1;
            }
            if w > 0 {
                span(out, 160 - w, 160 + w, rgb(255, 240, 182));
            }
        }
        // Liberated ocean city skyline silhouettes with warm lights
        for (bx, bw, bh) in [(22, 14, 24), (40, 18, 32), (64, 12, 18), (232, 16, 28), (254, 20, 34), (278, 14, 22)] {
            if y >= 118 - bh {
                span(out, bx, bx + bw, rgb(22, 46, 74));
                if (y - (118 - bh)) % 5 == 3 {
                    span(out, bx + 3, bx + 5, GOLD);
                    span(out, bx + bw - 5, bx + bw - 3, GOLD);
                }
            }
        }
    } else {
        let dy = (y - 118) as u16;
        out.fill(rgb(34 - dy / 3, 124 - dy, 156 - dy));
        if y % 3 == 0 {
            let w = 24 + (y - 118);
            let shift = ((game.age as i16 / 3 + y) % 6) - 3;
            span(out, 160 - w + shift, 160 + w + shift, rgb(255, 214, 142));
        }
    }
    // Vanguard returning home across the sunrise sky
    let vx = ((game.scene_tick as i16 * 2) - 20).clamp(40, 260);
    let vy = 108 + triangle(game.age as i32, 90) / 18;
    sprite::row(Sprite::VfxThruster0, vx - 21, vy, y, out);
    sprite::row(Sprite::Player, vx, vy, y, out);
}

pub fn row(game: &Game, y: usize, out: &mut Row) {
    if y >= HEIGHT {
        out.fill(BLACK);
        return;
    }
    let y = y as i16;
    if y >= FIELD as i16 {
        hud(game, y, out);
        return;
    }
    let screen = if matches!(game.screen, Screen::Confirm | Screen::Pause) {
        game.return_to
    } else {
        game.screen
    };
    match screen {
        Screen::Ending => ending_back(game, y, out),
        Screen::Title | Screen::Credits | Screen::Exit => title_back(game, y, out),
        _ => combat(game, y, out),
    }
    match screen {
        Screen::Title => {
            // Winged metallic crest & crimson arcade emblem behind title
            if (62..106).contains(&y) {
                let dy = (y - 84).abs();
                let wing = (128 - dy * 3).max(0);
                span(out, 160 - wing, 160 + wing, rgb(14, 34, 60));
                if y == 63 || y == 104 {
                    span(out, 160 - wing, 160 + wing, FRAME);
                }
                if y == 105 {
                    span(out, 52, 268, HURT);
                }
            }
            let bob = triangle(game.age as i32, 96) / 20;
            sprite::row(Sprite::VfxThruster0, 139, 27 + bob, y, out);
            sprite::row(Sprite::Player, 160, 27 + bob, y, out);
            center(out, y, 44, "LITTLE", 3, PAPER);
            let logo_col = if y < 86 { PAPER } else if y < 94 { AIR } else { GOLD };
            center(out, y, 71, "VANGUARD", 4, logo_col);
            let deploy_col = if (game.age / 14) % 2 == 0 { GOLD } else { PAPER };
            center(out, y, 112, "F5  DEPLOY", 2, deploy_col);
            center(
                out,
                y,
                135,
                ["<  CADET  >", "<  STANDARD  >", "<  ACE  >"][game.difficulty as usize],
                1,
                PAPER,
            );
            center(
                out,
                y,
                148,
                if game.save.cleared {
                    STAGES[game.start as usize].name
                } else {
                    "OCEAN DEFENCE COMMAND"
                },
                1,
                AIR,
            );
            text(out, y, 91, 162, b"HIGH", 1, GOLD);
            text(out, y, 124, 162, &number::<8>(game.save.high), 1, PAPER);
        }
        Screen::Launch | Screen::Warning | Screen::Debrief => {
            let stage = &STAGES[game.stage as usize];
            if screen == Screen::Warning {
                // Scrolling hazard-stripe boss warning banner
                if (50..116).contains(&y) {
                    if y < 56 || y >= 110 {
                        let phase = (game.age as i16 * 2) * if y < 56 { 1 } else { -1 };
                        for x in (0..WIDTH as i16).step_by(4) {
                            let stripe = ((x + y + phase).rem_euclid(16)) < 8;
                            span(out, x, x + 4, if stripe { GOLD } else { BLACK });
                        }
                    } else {
                        out.fill(if (game.age / 6) % 2 == 0 { rgb(48, 16, 28) } else { BLACK });
                    }
                }
            } else {
                card(out, y, 52, 61);
            }
            let (header, body) = match screen {
                Screen::Launch => ("SORTIE CLEARANCE", stage.theatre),
                Screen::Warning => ("WARNING // BOSS", stage.boss),
                _ => ("SECTOR SECURE", "VANGUARD ADVANCING"),
            };
            center(
                out,
                y,
                65,
                header,
                2,
                if screen == Screen::Warning { HURT } else { AIR },
            );
            center(out, y, 93, body, 1, PAPER);
        }
        Screen::Boss => {
            if let Some(b) = game.boss {
                text(
                    out,
                    y,
                    10,
                    5,
                    STAGES[game.stage as usize].boss.as_bytes(),
                    1,
                    GOLD,
                );
                for part in 0..3 {
                    let x = 125 + part as i16 * 57;
                    box_row(out, y, x, 5, 53, 4, FRAME);
                    let hp = (u32::from(b.health[part]) * 53 / u32::from(b.max[part])) as i16;
                    box_row(out, y, x, 5, hp, 4, if part == 0 { HURT } else { GOLD });
                }
            }
        }
        Screen::Flight => {
            let stage = &STAGES[game.stage as usize];
            let length = u32::from(stage.sector_frames) * u32::from(stage.sectors);
            box_row(out, y, 7, 4, 44, 2, FRAME);
            box_row(out, y, 7, 4, (44 * game.flight / length) as i16, 2, AIR);
        }
        Screen::Escape => center(out, y, 23, "REACTOR BREACH / EVACUATE", 1, HURT),
        Screen::GameOver => {
            card(out, y, 52, 61);
            center(out, y, 65, "SIGNAL LOST", 2, HURT);
            center(out, y, 94, "F5  RETURN TO COMMAND", 1, PAPER);
        }
        Screen::Ending => {
            center(out, y, 22, "MISSION COMPLETE", 2, AIR);
            center(out, y, 50, "THE BLOCKADE HAS FALLEN.", 1, PAPER);
            center(out, y, 64, "THE OCEAN CITIES ARE FREE.", 1, PAPER);
            center(out, y, 152, "VANGUARD RETURNING HOME.", 1, GOLD);
        }
        Screen::Credits => {
            center(out, y, 29, "LITTLE VANGUARD", 2, AIR);
            let top = 91 - (game.scene_tick / 7).min(27) as i16;
            center(out, y, top, "A LITTLEDO RS NATIVE GAME", 1, PAPER);
            center(out, y, top + 19, "DESIGN / ART / ENGINEERING", 1, GOLD);
            center(out, y, top + 33, "SISKA TECH LAB.", 1, PAPER);
            center(out, y, top + 57, "THANK YOU FOR FLYING.", 1, AIR);
            for [mx, my, w, h] in MARK {
                box_row(out, y, 14 + i16::from(mx), 72 + i16::from(my), i16::from(w), i16::from(h), rgb(101, 214, 188));
            }
            center(out, y, 160, "F5  RETURN TO TITLE", 1, PAPER);
        }
        _ => {}
    }
    if matches!(game.screen, Screen::Confirm | Screen::Pause) {
        card(out, y, 53, 65);
        if game.screen == Screen::Pause {
            center(out, y, 67, "PAUSED", 2, AIR);
            center(out, y, 93, "F2 / SPACE  RESUME", 1, PAPER);
        } else {
            center(out, y, 66, "LEAVE SORTIE?", 2, GOLD);
            center(out, y, 93, "F5  CONFIRM   F4/ESC  CANCEL", 1, PAPER);
        }
    }
}
