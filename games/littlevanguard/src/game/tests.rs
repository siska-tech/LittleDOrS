extern crate std;

use self::std::{fs, io::Write, path::Path, vec::Vec};
use super::*;
use crate::{HEIGHT, PANEL_HEIGHT, render};

#[test]
fn save_rejects_damage_and_bad_lengths() {
    let saved = Save {
        high: 49231,
        cleared: true,
        difficulty: 2,
        generation: 65535,
    };
    let valid = saved.encode();
    assert_eq!(Save::decode(&valid), Some(saved));
    for index in 0..valid.len() {
        let mut corrupt = valid;
        corrupt[index] ^= 1;
        assert_eq!(Save::decode(&corrupt), None);
    }
    assert_eq!(Save::decode(&valid[1..]), None);
}

#[test]
fn edges_pause_quit_and_stage_lock() {
    let mut game = Game::new(Save::EMPTY);
    game.step(Input {
        held: 0,
        pressed: SWITCH | RIGHT,
    });
    assert_eq!(game.start, 0);
    assert_eq!(game.difficulty, 2);
    game.step(Input {
        held: 0,
        pressed: FIRE,
    });
    assert_eq!(game.screen, Screen::Launch);
    game.step(Input {
        held: 0,
        pressed: PAUSE,
    });
    let tick = game.scene_tick;
    for _ in 0..70 {
        game.step(Input {
            held: u16::MAX,
            pressed: 0,
        });
    }
    assert_eq!(game.scene_tick, tick);
    game.step(Input {
        held: 0,
        pressed: ESC,
    });
    assert_eq!(game.screen, Screen::Confirm);
    game.step(Input {
        held: 0,
        pressed: ESC,
    });
    assert_eq!(game.screen, Screen::Launch);
    game.step(Input {
        held: 0,
        pressed: ESC,
    });
    game.step(Input {
        held: 0,
        pressed: FIRE,
    });
    assert_eq!(game.screen, Screen::Exit);
    assert_eq!(Save::decode(&game.save.encode()).unwrap().difficulty, 2);
    game.load_save(Save::EMPTY);
    assert_eq!(game.screen, Screen::Exit);
}

#[test]
fn weapon_fire_collision_and_resource_caps() {
    let mut game = Game::new(Save::EMPTY);
    game.begin(0);
    game.player.x = 40 * 16;
    game.player.y = 70 * 16;
    for mode in 0..3 {
        game.shots.fill(SHOT_EMPTY);
        game.player.mode = mode;
        game.player.charge = 100;
        game.fire();
        assert_eq!(
            game.shots.iter().filter(|shot| shot.life > 0).count(),
            if mode == 1 { 3 } else { 1 }
        );
        game.special();
        assert_eq!(game.player.charge, 69);
        assert_eq!(game.drone > 0, mode == 2);
    }
    for _ in 0..200 {
        game.launch(30, 80, 1, 0, ShotKind::Pulse, 1);
        game.launch(220, 80, -1, 0, ShotKind::Hostile, 1);
        game.burst(120, 80, 0);
    }
    assert_eq!(
        game.shots.iter().filter(|shot| shot.life > 0).count(),
        SHOTS
    );
    assert_eq!(
        game.particles.iter().filter(|p| p.life > 0).count(),
        PARTICLES
    );
    assert!(core::mem::size_of::<Game>() <= 16 * 1024);
    assert!(near((7, 5), (0, 0), (7, 5)));
    assert!(!near((8, 5), (0, 0), (7, 5)));
    game.shots.fill(SHOT_EMPTY);
    game.enemies[0] = Enemy {
        kind: Fighter,
        x: 80 * 16,
        y: 70 * 16,
        base: 70,
        hp: 2,
        flash: 0,
        age: 0,
        offset: 0,
    };
    game.launch(70, 70, 160, 0, ShotKind::Pulse, 3);
    game.move_shots();
    assert_eq!(game.enemies[0].hp, 0);
    assert_eq!(game.combo, 1);
    assert_eq!(game.score, 100);
    game.player.invuln = 0;
    game.launch(40, 70, 0, 0, ShotKind::Hostile, 1);
    game.move_shots();
    assert_eq!(game.player.shield, 2);
    assert_eq!(game.combo, 0);
}

#[test]
fn gameover_and_clean_retry_resets_state() {
    let mut game = Game::new(Save::EMPTY);
    game.difficulty = 2; // Ace: 3 lives
    game.step(Input { held: 0, pressed: FIRE });
    assert_eq!(game.screen, Screen::Launch);
    assert_eq!(game.player.lives, 3);
    // Drain all shields & lives to trigger GameOver
    for _ in 0..16 {
        game.player.invuln = 0;
        game.hit();
        if game.screen == Screen::GameOver {
            break;
        }
    }
    assert_eq!(game.screen, Screen::GameOver);
    // Pressing FIRE returns cleanly to Title, and deploying again starts fresh
    game.step(Input { held: 0, pressed: FIRE });
    assert_eq!(game.screen, Screen::Title);
    game.step(Input { held: 0, pressed: FIRE });
    assert_eq!(game.screen, Screen::Launch);
    assert_eq!(game.player.lives, 3);
    assert_eq!(game.score, 0);
}

#[test]
fn particle_stress_worst_case_explosion_and_water_splash() {
    let mut game = Game::new(Save::EMPTY);
    game.begin(0);
    game.screen = Screen::Boss;
    game.boss = Some(Boss::new(0, 2));
    // Trigger simultaneous worst-case boss explosions + water splashes + shield hits
    for i in 0..8 {
        game.vfx.emit_explosion(100 + i * 24, 90, 3);
        game.vfx.emit_water_splash(80 + i * 28, 150, 3);
    }
    game.vfx.emit_shield_hit(60, 80);
    assert_eq!(game.vfx.active_count(), crate::particle::MAX_PARTICLES);
    let mut line = [0u16; WIDTH];
    for _ in 0..90 {
        game.step(Input { held: FIRE, pressed: 0 });
        for y in 0..FIELD {
            render::row(&game, y, &mut line);
        }
    }
    assert!(core::mem::size_of::<Game>() <= 16 * 1024);
    assert!(game.vfx.peak_active <= crate::particle::MAX_PARTICLES);
    assert!(game.vfx.secondary_ripples > 0);
}

#[test]
fn weapons_target_boss_parts_and_unlock_phases() {
    for sector in 0..3 {
        let mut game = Game::new(Save::EMPTY);
        game.begin(sector);
        game.boss = Some(Boss::new(sector, 1));
        let boss = game.boss.as_mut().unwrap();
        boss.x = 255;
        boss.age = 50;
        let initial = boss.health;
        let at = boss.part(sector, 0);
        let mut projectile = Shot {
            x: at.0 * 16,
            y: at.1 * 16,
            damage: 255,
            life: 1,
            ..SHOT_EMPTY
        };
        game.boss_hit(&mut projectile, (0, 0));
        assert_eq!(game.boss.unwrap().health, initial);
        let at = game.boss.unwrap().part(sector, 1);
        projectile.x = at.0 * 16;
        projectile.y = at.1 * 16;
        game.boss_hit(&mut projectile, (0, 0));
        assert_eq!(game.boss.unwrap().phase(), 1);
        let at = game.boss.unwrap().part(sector, 0);
        projectile.x = at.0 * 16;
        projectile.y = at.1 * 16;
        game.boss_hit(&mut projectile, (0, 0));
        assert_eq!(game.boss.unwrap().dying, 1);
    }
}

fn pilot(game: &Game) -> Input {
    let (x, y) = game.player.pos();
    let preferred_x = if game.stage == 0 { 85 } else { 80 };
    let (top, bottom) = game.bounds(preferred_x);
    let center = (top + bottom) / 2;
    let target_y = if let Some(boss) = game.boss.filter(|boss| boss.dying == 0 && boss.x < 310) {
        let part = if boss.health[1] > 0 {
            1
        } else if boss.health[2] > 0 {
            2
        } else {
            0
        };
        boss.part(game.stage, part).1
    } else if let Some(p) = game
        .pickups
        .iter()
        .find(|p| p.life > 0 && (p.x / 16 - x).abs() < 38)
    {
        p.y / 16
    } else if let Some(enemy) = game
        .enemies
        .iter()
        .filter(|e| e.hp > 0 && (x + 20..315).contains(&e.pos().0))
        .min_by_key(|e| (e.pos().1 - y).abs() * 2 + (e.pos().0 - x) / 3)
    {
        enemy.pos().1.clamp(top + 15, bottom - 15)
    } else {
        center
    };
    let mut best = (i32::MAX, 0u16);
    for (dx, x_bit) in [(-1, LEFT), (0, 0), (1, RIGHT)] {
        for (dy, y_bit) in [(-1, UP), (0, 0), (1, DOWN)] {
            let ux = (x + dx * 9).clamp(12, 294);
            let uy = (y + dy * 9).clamp(9, 166);
            let (ceiling, floor) = game.bounds(ux);
            let mut expense = i32::from((preferred_x - ux).abs() + (target_y - uy).abs() * 3);
            if uy < ceiling + 9 || uy > floor - 9 {
                expense += 4000;
            }
            for shot in game.shots[32..].iter().filter(|shot| shot.life != 0) {
                for horizon in [0, 3, 7] {
                    let sx = (shot.x + shot.vx * horizon) / 16;
                    let sy = (shot.y + shot.vy * horizon) / 16;
                    let distance = (sx - ux).abs().max((sy - uy).abs());
                    if distance < 16 {
                        expense += i32::from(16 - distance) * 28;
                    }
                }
            }
            for enemy in game.enemies.iter().filter(|enemy| enemy.hp > 0) {
                if near(enemy.pos(), (ux, uy), (22, 12)) {
                    expense += 600;
                }
            }
            if let Some((left, beam, _)) = game.boss.and_then(|boss| boss.laser(game.stage)) {
                if ux < left && (uy - beam).abs() < 9 {
                    expense += 700;
                }
            }
            if expense < best.0 {
                best = (expense, x_bit | y_bit);
            }
        }
    }
    let mut held = best.1 | FIRE;
    if matches!(game.screen, Screen::Flight | Screen::Boss) && game.player.charge >= 55 {
        held |= SPECIAL;
    }
    Input { held, pressed: 0 }
}

fn capture(game: &Game, dir: Option<&Path>, name: &str) -> u64 {
    let mut hash = 0xcbf29ce484222325u64;
    let mut image = Vec::with_capacity(WIDTH * PANEL_HEIGHT * 3);
    let mut line = [0; WIDTH];
    for y in 0..PANEL_HEIGHT {
        render::panel_row(game, y, &mut line);
        for pixel in line {
            hash = (hash ^ u64::from(pixel)).wrapping_mul(0x100000001b3);
            image.extend([
                (((pixel >> 11) & 31) * 255 / 31) as u8,
                (((pixel >> 5) & 63) * 255 / 63) as u8,
                ((pixel & 31) * 255 / 31) as u8,
            ]);
        }
    }
    if let Some(dir) = dir {
        fs::create_dir_all(dir).unwrap();
        let mut file = fs::File::create(dir.join(name)).unwrap();
        std::write!(file, "P6\n{WIDTH} {PANEL_HEIGHT}\n255\n").unwrap();
        file.write_all(&image).unwrap();
    }
    hash
}

#[test]
fn input_replay_clears_all_three_stages() {
    let dir = std::env::var_os("LV_CAPTURE_DIR");
    let dir = dir.as_deref().map(Path::new);
    let mut game = Game::new(Save {
        difficulty: 0,
        ..Save::EMPTY
    });
    let mut hashes = Vec::new();
    hashes.push(capture(&Game::new(Save::EMPTY), dir, "title.ppm"));
    game.step(Input {
        held: FIRE,
        pressed: FIRE,
    });
    let mut visited = 0u8;
    let mut seen_audio = game.take_audio();
    let mut wins = 0;
    let mut previous = game.screen;
    let mut timings = Vec::new();
    let mut line = [0; WIDTH];
    for tick in 0..28500 {
        let input = pilot(&game);
        if tick % 16 == 0 {
            let started = std::time::Instant::now();
            game.step(input);
            for y in 0..HEIGHT {
                render::row(&game, y, &mut line);
                std::hint::black_box(&line);
            }
            timings.push(started.elapsed().as_micros() as u64);
        } else {
            game.step(input);
        }
        seen_audio |= game.take_audio();
        if game.screen == Screen::Flight && game.flight == 440 {
            let name = ["ocean.ppm", "cavern.ppm", "citadel.ppm"][game.stage as usize];
            hashes.push(capture(&game, dir, name));
        }
        if game.screen == Screen::Boss && game.screen != previous {
            visited |= 1 << game.stage;
            std::println!(
                "boss {} reached tick {}, lives {}, score {}",
                game.stage + 1,
                tick,
                game.player.lives,
                game.score
            );
        }
        if game.screen == Screen::Boss && game.scene_tick == 130 {
            let name =
                ["ocean-boss.ppm", "cavern-boss.ppm", "citadel-boss.ppm"][game.stage as usize];
            hashes.push(capture(&game, dir, name));
        }
        if game.screen == Screen::Debrief && previous == Screen::Boss {
            wins += 1;
        }
        if game.screen == Screen::Escape && previous == Screen::Boss {
            wins += 1;
        }
        if game.screen == Screen::Ending {
            hashes.push(capture(&game, dir, "ending.ppm"));
            std::println!(
                "ending tick {tick}, score {}, lives {}, audio mask {seen_audio:05x}, Game {} bytes",
                game.score,
                game.player.lives,
                core::mem::size_of::<Game>()
            );
            assert!(
                (12 * 60 * 30..=20 * 60 * 30).contains(&tick),
                "duration {tick}"
            );
            break;
        }
        assert_ne!(
            game.screen,
            Screen::GameOver,
            "stage {}, tick {tick}",
            game.stage + 1
        );
        previous = game.screen;
    }
    timings.sort_unstable();
    let percentile = |pct: usize| timings[(pct * timings.len()).div_ceil(100) - 1];
    std::println!(
        "host tick+render samples {}, p50 {}us p95 {}us p99 {}us max {}us",
        timings.len(),
        percentile(50),
        percentile(95),
        percentile(99),
        percentile(100)
    );
    assert_eq!(visited, 7);
    assert_eq!(wins, 3);
    assert_eq!(game.screen, Screen::Ending);
    assert!(game.save.cleared);
    assert_eq!(game.save.high, game.score);
    assert_eq!(
        seen_audio & (ALARM | MASSIVE | DESTROYED | ACCOMPLISHED),
        ALARM | MASSIVE | DESTROYED | ACCOMPLISHED
    );
    hashes.sort_unstable();
    hashes.dedup();
    assert!(hashes.len() >= 7);
    for _ in 0..550 {
        game.step(Input::default());
    }
    assert_eq!(game.screen, Screen::Title);
    game.step(Input {
        held: 0,
        pressed: SWITCH,
    });
    assert_eq!(game.start, 1);
}
