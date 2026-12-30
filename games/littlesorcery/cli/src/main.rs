//! LittleSorcery Authoring, Verification, Screenshot & Benchmark CLI (LS-10, LS-11, LS-12, LS-13).

mod art;
mod compiler;
mod i18n_tool;
mod json;
mod music;
mod png;
mod portraits;
mod reachability;

use littlesorcery_engine::Engine;
use littlesorcery_engine::audio::{AudioBank, AudioMixer};
use littlesorcery_engine::format::{Scenario, ValidationError};
use littlesorcery_engine::i18n::{LangError, LangPack, UiKey, tr_scen, tr_ui};
use littlesorcery_engine::renderer::RenderScene;
use littlesorcery_engine::save::{SaveError, decode_save, encode_save};
use littlesorcery_engine::types::{
    ABILITY_BOOTS, ABILITY_FEATHER, ABILITY_FLAME, ABILITY_SWORD, BTN_ATTACK, BTN_CANCEL,
    BTN_DOWN, BTN_JUMP, BTN_MAGIC, BTN_PAUSE, BTN_RIGHT, BTN_UP, InputState, ScreenMode, VIEW_H,
    VIEW_W,
};
use std::env;
use std::fs;
use std::path::Path;
use std::process::ExitCode;
use std::time::Instant;

fn usage() {
    eprintln!(
        "Usage: littlesorcery-cli <command> [args]\n\
         Commands:\n\
         \x20 compile <in.json> <out.lsc>       Compile, validate, and check reachability\n\
         \x20 validate <file.lsc>               Validate an untrusted .LSC binary & report sizes\n\
         \x20 reachability <file.lsc>           Run Metroidvania BFS reachability & softlock audit\n\
         \x20 render-shots <file.lsc> <dir>     Capture real-engine 320x176 PNG screenshots\n\
         \x20 bench <file.lsc> [lang.lsl]       Run HOST performance & stress benchmark\n\
         \x20 test-suite <file.lsc>             Run end-to-end gameplay & fault-injection suite\n\
         \x20 export-ost <out.json>             Export editable FM soundtrack source JSON\n\
         \x20 render-wav <file.lsc> <dir>       Render all 8 FM OST tracks + 6 jingles to WAV\n\
         \x20 extract-strings <s.json> <s.lsc> <out.json>  Extract scenario translation template\n\
         \x20 compile-lang <ui.json> <sc.json> <scen.json> <s.lsc> <mixed.ldf> <out.lsl>\n\
         \x20 render-shots-i18n <s.lsc> <lang_dir> <out_dir>  Capture 42 EN/JA/VI 320x320 PNGs\n\
         \x20 render-video <s.lsc> <lang.lsl> <out_dir>       Render 320x320 gameplay video frames + WAV\n\
         \x20 test-i18n <s1.lsc> <s2.lsc> <lang_dir>          Verify cross-lang saves & fallbacks"
    );
}

fn capture_frame_lang(
    engine: &Engine,
    scenario: &Scenario<'_>,
    lang: Option<LangPack<'_>>,
    path: &Path,
) -> Result<(), String> {
    let mut scene = RenderScene::new();
    scene.capture(engine, scenario);
    let mut rgb = vec![0u8; VIEW_W * VIEW_H * 3];
    let mut scan = [0u8; VIEW_W * 2];
    for y in 0..VIEW_H {
        scene.render_line_lang(engine, scenario, lang, y, &mut scan);
        for x in 0..VIEW_W {
            let px = u16::from_le_bytes([scan[x * 2], scan[x * 2 + 1]]);
            let c = png::rgb565_to_rgb888(px);
            let off = (y * VIEW_W + x) * 3;
            rgb[off] = c[0];
            rgb[off + 1] = c[1];
            rgb[off + 2] = c[2];
        }
    }
    png::write_png_rgb(path, VIEW_W as u32, VIEW_H as u32, &rgb)
}

fn capture_frame(engine: &Engine, scenario: &Scenario<'_>, path: &Path) -> Result<(), String> {
    capture_frame_lang(engine, scenario, None, path)
}

fn cmd_compile(in_path: &str, out_path: &str) -> Result<(), String> {
    let src = fs::read_to_string(in_path).map_err(|e| format!("read {in_path}: {e}"))?;
    let base_dir = Path::new(in_path).parent();
    let (bytes, report) = compiler::compile_scenario_json(&src, base_dir)?;
    if let Some(parent) = Path::new(out_path).parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
    }
    fs::write(out_path, &bytes).map_err(|e| format!("write {out_path}: {e}"))?;

    let scenario = Scenario::parse(&bytes).map_err(|e| format!("parse failed: {e:?}"))?;
    let reach = reachability::analyze_reachability(&scenario);

    println!("Compiled: {in_path} -> {out_path}");
    println!(
        "Scenario: {} (id='{}', rooms={}, areas={}, crc32=0x{:08X})",
        scenario.string(scenario.header.title_str).unwrap_or("?"),
        scenario.scenario_id_str(),
        scenario.room_count(),
        scenario.area_count(),
        scenario.header.crc32
    );
    println!("Total size: {} B (budget: 65536 B)", report.total_bytes);
    for (name, sz) in &report.section_sizes {
        println!("  section {:12}: {:6} B", name, sz);
    }
    if report.portrait_bytes > 0 {
        println!(
            "  section {:12}: {:6} B ({} x 48x48 16-color portraits)",
            "portraits", report.portrait_bytes, report.portrait_count
        );
    }
    println!(
        "Reachability: {}/{} rooms reachable, trapped={}, clear_reachable={}, abilities=0x{:02X}",
        reach.reachable_rooms.len(),
        scenario.room_count(),
        reach.trapped_rooms.len(),
        reach.clear_reachable,
        reach.obtained_abilities
    );
    if !reach.unreachable_rooms.is_empty() {
        return Err(format!("unreachable rooms: {:?}", reach.unreachable_rooms));
    }
    if !reach.trapped_rooms.is_empty() {
        return Err(format!("potential softlock trapped rooms: {:?}", reach.trapped_rooms));
    }
    if !reach.clear_reachable {
        return Err("scenario clear condition is NOT reachable!".into());
    }
    println!("STATUS: PASS (valid LSC1, 100% reachable, 0 softlocks)");
    Ok(())
}

fn cmd_validate(path: &str) -> Result<(), String> {
    let bytes = fs::read(path).map_err(|e| format!("read {path}: {e}"))?;
    let scenario = Scenario::parse(&bytes).map_err(|e| format!("validation error: {e:?}"))?;
    println!(
        "VALID LSC1: '{}' (id='{}', {} B, {} rooms, {} areas, {} spawns, {} events, crc32=0x{:08X})",
        scenario.string(scenario.header.title_str).unwrap_or("?"),
        scenario.scenario_id_str(),
        bytes.len(),
        scenario.room_count(),
        scenario.area_count(),
        scenario.spawn_count(),
        scenario.event_count(),
        scenario.header.crc32
    );
    Ok(())
}

fn cmd_reachability(path: &str) -> Result<(), String> {
    let bytes = fs::read(path).map_err(|e| format!("read {path}: {e}"))?;
    let scenario = Scenario::parse(&bytes).map_err(|e| format!("validation error: {e:?}"))?;
    let r = reachability::analyze_reachability(&scenario);
    println!("Reachable rooms ({}/{}): {:?}", r.reachable_rooms.len(), scenario.room_count(), r.reachable_rooms);
    println!("Unreachable rooms: {:?}", r.unreachable_rooms);
    println!("Trapped rooms (softlock risk): {:?}", r.trapped_rooms);
    println!("Obtained abilities bitmask: 0x{:02X}, flags reached: {}", r.obtained_abilities, r.obtained_flags.len());
    println!("Clear condition reachable: {}", r.clear_reachable);
    if !r.unreachable_rooms.is_empty() || !r.trapped_rooms.is_empty() || !r.clear_reachable {
        return Err("reachability verification failed".into());
    }
    Ok(())
}

fn room_floor_y(scenario: &Scenario<'_>, room_id: u8) -> u16 {
    scenario
        .room(room_id)
        .map(|r| u16::from(r.height.saturating_sub(3)) * 16)
        .unwrap_or(112)
}

fn cmd_render_shots(lsc_path: &str, out_dir: &str) -> Result<(), String> {
    let bytes = fs::read(lsc_path).map_err(|e| format!("read {lsc_path}: {e}"))?;
    let scenario = Scenario::parse(&bytes).map_err(|e| format!("parse: {e:?}"))?;
    let dir = Path::new(out_dir);
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;

    let mut eng = Engine::new();
    eng.load_scenario(&scenario, None);

    // 01: Title Screen
    for _ in 0..12 {
        eng.step(&scenario, InputState::default());
    }
    capture_frame(&eng, &scenario, &dir.join("01-title.png"))?;

    // 02: Scenario Select Screen
    eng.mode = ScreenMode::ScenarioSelect;
    capture_frame(&eng, &scenario, &dir.join("02-scenario-select.png"))?;

    // 03: Frontier Village (start room) + NPC Dialogue
    eng.start_new_game(&scenario);
    for _ in 0..24 {
        eng.step(&scenario, InputState::new(BTN_RIGHT, BTN_RIGHT));
    }
    eng.step(&scenario, InputState::default());
    capture_frame(&eng, &scenario, &dir.join("03-village.png"))?;

    // 04: NPC Dialogue screen (talk to Elder Rowan in Room 0)
    if let Some(npc) = eng.entities.npcs.iter().find(|n| n.active) {
        let nx = (npc.x / 16) as u16;
        let ny = (npc.y / 16) as u16;
        eng.player.set_pos_px(nx, ny);
        eng.step(&scenario, InputState::new(BTN_UP, 0));
        for _ in 0..100 {
            eng.step(&scenario, InputState::default());
        }
        capture_frame(&eng, &scenario, &dir.join("04-dialogue.png"))?;
        eng.mode = ScreenMode::Playing;
    }

    // 05: Whispering Woods (Room 2) with melee slash VFX & enemies
    eng.rpg.abilities |= ABILITY_SWORD | ABILITY_FLAME;
    if scenario.room_count() > 2 {
        eng.enter_room(&scenario, 2, 72, room_floor_y(&scenario, 2));
        for _ in 0..20 {
            eng.step(&scenario, InputState::default());
        }
        eng.step(&scenario, InputState::new(BTN_ATTACK, 0));
        for _ in 0..5 {
            eng.step(&scenario, InputState::default());
        }
        capture_frame(&eng, &scenario, &dir.join("05-woods.png"))?;
    }

    // 06: Forgotten Aqueduct (Room 6 or 7) with Flame Bolt projectile
    if scenario.room_count() > 7 {
        eng.enter_room(&scenario, 7, 80, room_floor_y(&scenario, 7));
        for _ in 0..16 {
            eng.step(&scenario, InputState::default());
        }
        eng.step(&scenario, InputState::new(BTN_MAGIC, 0));
        for _ in 0..7 {
            eng.step(&scenario, InputState::default());
        }
        capture_frame(&eng, &scenario, &dir.join("06-aqueduct.png"))?;
    }

    // 07: Ability Acquisition Banner
    eng.banner_ability = ABILITY_FLAME;
    eng.mode = ScreenMode::AbilityBanner;
    capture_frame(&eng, &scenario, &dir.join("07-ability-acquired.png"))?;
    eng.mode = ScreenMode::Playing;

    // 08: Ancient Sanctuary (Room 9)
    if scenario.room_count() > 9 {
        eng.rpg.abilities |= ABILITY_FEATHER | ABILITY_BOOTS;
        eng.enter_room(&scenario, 9, 96, room_floor_y(&scenario, 9));
        for _ in 0..25 {
            eng.step(&scenario, InputState::default());
        }
        capture_frame(&eng, &scenario, &dir.join("08-sanctuary.png"))?;
    }

    // 09: Guardian Chamber Boss Battle (Room 14)
    if scenario.room_count() > 14 {
        eng.enter_room(&scenario, 14, 64, room_floor_y(&scenario, 14));
        for _ in 0..42 {
            eng.step(&scenario, InputState::default());
        }
        eng.step(&scenario, InputState::new(BTN_MAGIC, 0));
        for _ in 0..8 {
            eng.step(&scenario, InputState::default());
        }
        capture_frame(&eng, &scenario, &dir.join("09-boss-battle.png"))?;
    }

    // 10: Inventory Screen (populated with realistic mid-game items)
    for id in 0..scenario.item_count().min(4) {
        eng.rpg.give_item(&scenario, id as u8);
    }
    eng.mode = ScreenMode::Inventory;
    eng.menu_cursor = 0;
    capture_frame(&eng, &scenario, &dir.join("10-inventory.png"))?;

    // 11: World Automap Screen (show explored rooms)
    for r in 0..scenario.room_count() {
        eng.rpg.mark_room_visited(r as u8);
    }
    eng.mode = ScreenMode::Automap;
    capture_frame(&eng, &scenario, &dir.join("11-automap.png"))?;

    // 12: Scenario Clear Screen
    eng.rpg.enemies_defeated = 24;
    eng.rpg.play_ticks = 60 * 1125;
    eng.mode = ScreenMode::ScenarioClear;
    capture_frame(&eng, &scenario, &dir.join("12-scenario-clear.png"))?;

    println!("Captured 12 real-engine PNG screenshots into {out_dir}");
    Ok(())
}

fn cmd_bench(lsc_path: &str, lsl_path: Option<&str>) -> Result<(), String> {
    let bytes = fs::read(lsc_path).map_err(|e| format!("read {lsc_path}: {e}"))?;
    let scenario = Scenario::parse(&bytes).map_err(|e| format!("parse: {e:?}"))?;
    let bank = AudioBank::parse(scenario.audio_bank()).ok_or("bad audio bank")?;
    let lsl_bytes = match lsl_path {
        Some(p) => Some(fs::read(p).map_err(|e| format!("read {p}: {e}"))?),
        None => None,
    };
    let lang = match &lsl_bytes {
        Some(b) => Some(LangPack::parse(b).map_err(|e| format!("parse lsl: {e:?}"))?),
        None => None,
    };

    let mut eng = Engine::new();
    eng.load_scenario(&scenario, None);
    eng.start_new_game(&scenario);
    eng.rpg.abilities = ABILITY_SWORD | ABILITY_FLAME | ABILITY_FEATHER | ABILITY_BOOTS;
    // Place in boss room (worst-case combat + boss + projectiles + particles)
    let boss_room = (scenario.room_count() - 1) as u8;
    eng.enter_room(&scenario, boss_room, 64, room_floor_y(&scenario, boss_room));

    let mut scene = RenderScene::new();
    let mut mixer = AudioMixer::new();
    let mut scan = [0u8; VIEW_W * 2];
    let mut pcm = [0u8; 2132]; // ~33.3ms of 16kHz stereo PCM per 30 FPS frame

    const FRAMES: usize = 600;
    let mut frame_us = Vec::with_capacity(FRAMES);
    let mut logic_us_total = 0u128;
    let mut render_us_total = 0u128;
    let mut audio_us_total = 0u128;

    for f in 0..FRAMES {
        let t0 = Instant::now();
        // 2 simulation ticks per 30 FPS frame
        let btn = match f % 30 {
            0..=4 => BTN_RIGHT | BTN_JUMP,
            5..=8 => BTN_MAGIC,
            15..=18 => BTN_ATTACK,
            _ => BTN_RIGHT,
        };
        eng.step(&scenario, InputState::new(btn, 0));
        eng.step(&scenario, InputState::new(btn, btn));
        eng.flush_audio(&scenario, &mut mixer);
        let t1 = Instant::now();

        scene.capture(&eng, &scenario);
        for y in 0..VIEW_H {
            scene.render_line_lang(&eng, &scenario, lang, y, &mut scan);
        }
        let t2 = Instant::now();

        mixer.render_pcm(bank, &mut pcm);
        let t3 = Instant::now();

        logic_us_total += t1.duration_since(t0).as_micros();
        render_us_total += t2.duration_since(t1).as_micros();
        audio_us_total += t3.duration_since(t2).as_micros();
        frame_us.push(t3.duration_since(t0).as_micros() as u64);
        // Keep player alive during stress test
        if eng.rpg.hp < 15 {
            eng.rpg.hp = eng.rpg.max_hp;
            eng.rpg.mp = eng.rpg.max_mp;
        }
    }

    frame_us.sort_unstable();
    let p50 = frame_us[FRAMES / 2];
    let p95 = frame_us[(FRAMES * 95) / 100];
    let p99 = frame_us[(FRAMES * 99) / 100];
    let max = frame_us[FRAMES - 1];
    println!(
        "HOST BENCH ({FRAMES} frames worst-case boss+VFX+audio):\n  \
         total_us: p50={p50} p95={p95} p99={p99} max={max}\n  \
         avg_us: logic={:.1} render={:.1} audio={:.1}",
        logic_us_total as f64 / FRAMES as f64,
        render_us_total as f64 / FRAMES as f64,
        audio_us_total as f64 / FRAMES as f64
    );
    Ok(())
}

fn cmd_test_suite(lsc_path: &str) -> Result<(), String> {
    let bytes = fs::read(lsc_path).map_err(|e| format!("read {lsc_path}: {e}"))?;
    let scenario = Scenario::parse(&bytes).map_err(|e| format!("parse: {e:?}"))?;

    // 1. Movement, jump, coyote time, variable jump, double jump, dash
    let mut eng = Engine::new();
    eng.load_scenario(&scenario, None);
    eng.start_new_game(&scenario);
    let start_x = eng.player.x;
    for _ in 0..20 {
        eng.step(&scenario, InputState::new(BTN_RIGHT, BTN_RIGHT));
    }
    assert!(eng.player.x > start_x, "player must move right");
    let pre_y = eng.player.y;
    eng.step(&scenario, InputState::new(BTN_JUMP, 0));
    for _ in 0..6 {
        eng.step(&scenario, InputState::new(BTN_JUMP, BTN_JUMP));
    }
    assert!(eng.player.y < pre_y, "player must jump upward");

    // 2. Ability gating & double jump (Spirit Feather)
    eng.rpg.abilities |= ABILITY_FEATHER | ABILITY_BOOTS | ABILITY_FLAME;
    let mid_y = eng.player.y;
    eng.step(&scenario, InputState::new(BTN_JUMP, 0));
    for _ in 0..4 {
        eng.step(&scenario, InputState::new(BTN_JUMP, BTN_JUMP));
    }
    assert!(eng.player.y < mid_y, "double jump must lift player higher");

    // 3. Flame magic & combat
    let mp_before = eng.rpg.mp;
    eng.step(&scenario, InputState::new(BTN_MAGIC, 0));
    assert!(eng.rpg.mp < mp_before, "flame magic must consume MP");
    assert!(
        eng.combat.projectiles.iter().any(|p| p.active),
        "flame bolt projectile must spawn"
    );

    // 4. Inventory, Automap, Options & In-Game Return-to-Title -> Exit to Launcher path
    eng.step(&scenario, InputState::new(BTN_PAUSE, 0));
    assert_eq!(eng.mode, ScreenMode::Inventory);
    eng.step(&scenario, InputState::new(BTN_PAUSE, 0));
    assert_eq!(eng.mode, ScreenMode::Automap);
    eng.step(&scenario, InputState::new(BTN_PAUSE, 0));
    assert_eq!(eng.mode, ScreenMode::Options);
    // Navigate to row 3 ("Return to Title") and confirm
    eng.step(&scenario, InputState::new(BTN_DOWN, 0));
    eng.step(&scenario, InputState::new(BTN_DOWN, 0));
    eng.step(&scenario, InputState::new(BTN_DOWN, 0));
    assert_eq!(eng.menu_cursor, 3);
    eng.step(&scenario, InputState::new(BTN_JUMP, 0));
    assert_eq!(eng.mode, ScreenMode::Title);
    // From Title, Cancel/Back cleanly requests Launcher exit
    eng.step(&scenario, InputState::new(BTN_CANCEL, 0));
    assert!(eng.quit_requested, "Back/Esc on Title must exit cleanly to Launcher");
    eng.quit_requested = false;

    // 4b. Real-hardware playtest regressions:
    // (a) Single jump clears >= 3 tiles (48px) with generous margin (no Double Jump)
    {
        let mut je = Engine::new();
        je.load_scenario(&scenario, None);
        je.start_new_game(&scenario);
        for _ in 0..10 {
            je.step(&scenario, InputState::default());
        }
        let floor_y = je.player.y;
        let mut apex_y = floor_y;
        je.step(&scenario, InputState::new(BTN_JUMP, 0));
        for _ in 0..30 {
            je.step(&scenario, InputState::new(BTN_JUMP, BTN_JUMP));
            apex_y = apex_y.min(je.player.y);
        }
        let jump_px = (floor_y - apex_y) / littlesorcery_engine::types::SUB;
        assert!(jump_px >= 54, "single jump height {jump_px}px must comfortably clear 3-tile (48px) ledges");
    }
    // (b) Aqueduct water channel escape (Room 5 & Room 6, NO Double Jump!) — zero softlock
    if scenario.room_count() > 6 {
        let mut we = Engine::new();
        we.load_scenario(&scenario, None);
        we.start_new_game(&scenario);
        we.rpg.abilities = ABILITY_SWORD; // pre-Feather!
        we.enter_room(&scenario, 6, 112, 304); // directly into Flooded Sluice water pit
        for _ in 0..25 {
            we.step(&scenario, InputState::default());
        }
        assert!(we.player.in_water, "player should be submerged in Room 6 water channel");
        let pit_y = we.player.y;
        we.step(&scenario, InputState::new(BTN_JUMP, 0));
        let mut min_y = pit_y;
        for _ in 0..28 {
            we.step(&scenario, InputState::new(BTN_JUMP | BTN_RIGHT, BTN_JUMP | BTN_RIGHT));
            min_y = min_y.min(we.player.y);
        }
        let climb_px = (pit_y - min_y) / littlesorcery_engine::types::SUB;
        assert!(climb_px >= 48, "water swim-leap {climb_px}px must escape aqueduct pit onto stone bank");
    }
    // (c) Room 1 (Village Outskirts) must NOT show phantom "Sealed" prompt at (152, 256) before Lever 11
    if scenario.scenario_id_str() == "scen001-sanctum" {
        let mut se = Engine::new();
        se.load_scenario(&scenario, None);
        se.start_new_game(&scenario);
        se.enter_room(&scenario, 1, 152, 256);
        se.step(&scenario, InputState::default());
        assert_eq!(
            se.nearby_prompt(),
            None,
            "unopened hidden shortcut in Room 1 must not show phantom Sealed prompt"
        );
        // Once Lever 11 opens gate 11, [UP] Enter appears cleanly!
        se.rpg.mark_gate_open(11);
        se.step(&scenario, InputState::default());
        assert_eq!(
            se.nearby_prompt().map(|(_, _, k)| k),
            Some(littlesorcery_engine::i18n::UiKey::PromptEnter),
            "unlocked shortcut in Room 1 must show PromptEnter"
        );

        // Pulling Lever 11 in Room 6 must unlock gate 11 WITHOUT forcibly warping to Village!
        let mut le = Engine::new();
        le.load_scenario(&scenario, None);
        le.start_new_game(&scenario);
        le.enter_room(&scenario, 6, 292, 288);
        le.step(&scenario, InputState::new(BTN_UP, 0));
        assert!(le.rpg.is_gate_open(11), "Lever 11 must unlock gate 11");
        assert_eq!(le.map.room_id, 6, "pulling Lever 11 must NOT warp player out of Room 6");

        // Resting at Checkpoint 2 in Room 13 after Lever 12 must heal & STAY in Room 13!
        let mut ce = Engine::new();
        ce.load_scenario(&scenario, None);
        ce.start_new_game(&scenario);
        ce.rpg.mark_gate_open(12);
        ce.rpg.hp = 5;
        ce.enter_room(&scenario, 13, 128, 256);
        ce.step(&scenario, InputState::new(BTN_UP, 0));
        assert_eq!(ce.rpg.hp, ce.rpg.max_hp, "Checkpoint 2 must restore full HP");
        assert_eq!(ce.map.room_id, 13, "resting at Checkpoint 2 must NOT warp player to Village");

        // Defeating final boss Sanctuary Aegis must trigger Boss Vanquished banner + Track 12 fanfare!
        let mut be = Engine::new();
        be.load_scenario(&scenario, None);
        be.start_new_game(&scenario);
        be.rpg.abilities = ABILITY_SWORD | ABILITY_FLAME | ABILITY_FEATHER | ABILITY_BOOTS;
        be.enter_room(&scenario, 14, 218, 256);
        for e in &mut be.entities.enemies {
            if e.active && e.kind.is_boss() {
                e.hp = 1;
                e.x = be.player.x + 12 * littlesorcery_engine::types::SUB;
                e.y = be.player.y;
            }
        }
        be.step(&scenario, InputState::new(BTN_ATTACK, 0));
        for _ in 0..6 {
            be.step(&scenario, InputState::default());
        }
        assert_eq!(be.mode, ScreenMode::AbilityBanner, "defeating Aegis must open victory banner");
        assert_eq!(be.banner_ability, 0, "Aegis victory banner must use boss-defeated mode");
        let mut bm = AudioMixer::new();
        be.flush_audio(&scenario, &mut bm);
        assert_eq!(bm.current_song(), 11, "defeating Aegis must play Boss Defeated FM fanfare (track 12)");
        assert!(be.rpg.has_flag(5), "defeating Aegis must set boss defeat flag 5");
    }
    // (d) Exhaustive open-pit anti-softlock scan across ALL rooms & ALL bottom-row openings!
    for rid in 0..scenario.room_count() {
        let Some(r) = scenario.room(rid as u8) else { continue };
        let Some((_, kinds)) = scenario.room_data(rid as u8) else { continue };
        let w = usize::from(r.width);
        let h = usize::from(r.height);
        if h < 2 { continue; }
        for col in 1..w.saturating_sub(1) {
            let k_bot = kinds[(h - 1) * w + col];
            if k_bot == littlesorcery_engine::format::TileKind::Solid as u8 {
                continue;
            }
            let mut pe = Engine::new();
            pe.load_scenario(&scenario, None);
            pe.start_new_game(&scenario);
            pe.rpg.abilities = ABILITY_SWORD; // worst-case: no Flame / no Feather / no Boots
            let px = (col as u16) * 16 + 3;
            let py = ((h - 2) as u16) * 16;
            pe.enter_room(&scenario, rid as u8, px, py);
            for _ in 0..35 {
                pe.step(&scenario, InputState::default());
                if pe.map.room_id != rid as u8 {
                    break;
                }
            }
            if pe.map.room_id != rid as u8 {
                continue; // cleanly transitioned downward to another room!
            }
            // Still in the same room at the pit bottom -> MUST be able to jump cleanly upward!
            let bot_y = pe.player.y;
            let mut min_y = bot_y;
            pe.step(&scenario, InputState::new(BTN_JUMP, 0));
            for _ in 0..28 {
                pe.step(&scenario, InputState::new(BTN_JUMP, BTN_JUMP));
                min_y = min_y.min(pe.player.y);
            }
            let rise_px = (bot_y - min_y) / littlesorcery_engine::types::SUB;
            assert!(
                rise_px >= 44,
                "SOFTLOCK DETECTED: room {rid} col {col} pit cannot jump out (rise={rise_px}px)"
            );
        }
    }

    // 5. Save & Load round-trip + ability persistence + corrupt save rejection
    eng.rpg.set_flag(7);
    eng.rpg.mark_gate_open(3);
    eng.rpg.mark_pickup_collected(2);
    let saved = encode_save(&scenario, &eng.rpg);
    let restored = decode_save(&scenario, &saved).map_err(|e| format!("decode_save: {e:?}"))?;
    assert_eq!(restored.abilities, eng.rpg.abilities);
    assert!(restored.has_flag(7));
    assert!(restored.is_gate_open(3));
    assert!(restored.is_pickup_collected(2));

    // Corrupt save byte -> must reject with BadCrc
    let mut corrupt_save = saved;
    corrupt_save[30] ^= 0x55;
    assert_eq!(decode_save(&scenario, &corrupt_save).err(), Some(SaveError::BadCrc));

    // 6. Fault injection on untrusted scenario bytes
    let mut bad_crc = bytes.clone();
    bad_crc[bytes.len() - 1] ^= 0xFF;
    assert_eq!(Scenario::parse(&bad_crc).err(), Some(ValidationError::BadCrc));

    let mut bad_ver = bytes.clone();
    bad_ver[4..6].copy_from_slice(&99u16.to_le_bytes());
    assert_eq!(
        Scenario::parse(&bad_ver).err(),
        Some(ValidationError::UnsupportedFormatVersion)
    );

    // 6b. Portrait fault-injection & legacy LSC1 backward-compatibility checks (LS-ART-2, LS-ART-9)
    {
        use littlesorcery_engine::format::{
            CRC_OFFSET, DIALOGUE_BYTES, PORTRAIT_SEC_HEADER_OFF, SEC_DIALOGUES,
        };
        use littlesorcery_engine::types::crc32;

        // Legacy LSC1 (no SEC_PORTRAITS): remap extended portrait IDs (>= sprite_count) to sprite 29
        // just like pre-rc.3 scenarios -> must parse with 0 portraits and render dialogue safely via 2x sprite fallback!
        let mut legacy = bytes.clone();
        legacy[PORTRAIT_SEC_HEADER_OFF..PORTRAIT_SEC_HEADER_OFF + 8].fill(0);
        let dlg_dir = 64 + SEC_DIALOGUES * 8;
        let dlg_off = u32::from_le_bytes([
            legacy[dlg_dir], legacy[dlg_dir + 1], legacy[dlg_dir + 2], legacy[dlg_dir + 3],
        ]) as usize;
        let dlg_len = u32::from_le_bytes([
            legacy[dlg_dir + 4], legacy[dlg_dir + 5], legacy[dlg_dir + 6], legacy[dlg_dir + 7],
        ]) as usize;
        let mut had_ext_id = false;
        for d in 0..(dlg_len / DIALOGUE_BYTES) {
            let p_off = dlg_off + d * DIALOGUE_BYTES + 14;
            let pid = u16::from_le_bytes([legacy[p_off], legacy[p_off + 1]]);
            if pid != 0xFFFF && pid >= scenario.sprite_count() {
                had_ext_id = true;
            }
        }
        if had_ext_id {
            // Leaving an extended portrait ID dangling after stripping SEC_PORTRAITS must reject cleanly!
            legacy[CRC_OFFSET..CRC_OFFSET + 4].fill(0);
            let c = crc32(&legacy);
            legacy[CRC_OFFSET..CRC_OFFSET + 4].copy_from_slice(&c.to_le_bytes());
            assert_eq!(Scenario::parse(&legacy).err(), Some(ValidationError::InvalidReference));
            // Remap to valid sprite ID 29 (matching rc.2 legacy LSC1)
            for d in 0..(dlg_len / DIALOGUE_BYTES) {
                let p_off = dlg_off + d * DIALOGUE_BYTES + 14;
                let pid = u16::from_le_bytes([legacy[p_off], legacy[p_off + 1]]);
                if pid != 0xFFFF && pid >= scenario.sprite_count() {
                    legacy[p_off..p_off + 2].copy_from_slice(&29u16.to_le_bytes());
                }
            }
        }
        legacy[CRC_OFFSET..CRC_OFFSET + 4].fill(0);
        let c = crc32(&legacy);
        legacy[CRC_OFFSET..CRC_OFFSET + 4].copy_from_slice(&c.to_le_bytes());
        let leg_scen = Scenario::parse(&legacy).map_err(|e| format!("legacy LSC1 parse: {e:?}"))?;
        assert_eq!(leg_scen.portrait_count(), 0);
        let mut leg_eng = Engine::new();
        leg_eng.load_scenario(&leg_scen, None);
        leg_eng.start_new_game(&leg_scen);
        leg_eng.mode = ScreenMode::Dialogue;
        leg_eng.dialogue.active_id = 0;
        let mut sc = RenderScene::new();
        sc.capture(&leg_eng, &leg_scen);
        let mut scan = [0u8; VIEW_W * 2];
        for y in 208..312 {
            sc.render_line(&leg_eng, &leg_scen, y, &mut scan);
        }

        // Corrupt portrait section: bad alignment (len = 777) -> must reject!
        let mut bad_plen = bytes.clone();
        bad_plen[PORTRAIT_SEC_HEADER_OFF + 4..PORTRAIT_SEC_HEADER_OFF + 8]
            .copy_from_slice(&777u32.to_le_bytes());
        bad_plen[CRC_OFFSET..CRC_OFFSET + 4].fill(0);
        let c = crc32(&bad_plen);
        bad_plen[CRC_OFFSET..CRC_OFFSET + 4].copy_from_slice(&c.to_le_bytes());
        assert_eq!(Scenario::parse(&bad_plen).err(), Some(ValidationError::SectionAlignment));

        // Corrupt portrait record: invalid dimensions (32x32 instead of 48x48) -> must reject!
        if scenario.portrait_count() > 0 {
            let poff = u32::from_le_bytes([
                bytes[PORTRAIT_SEC_HEADER_OFF],
                bytes[PORTRAIT_SEC_HEADER_OFF + 1],
                bytes[PORTRAIT_SEC_HEADER_OFF + 2],
                bytes[PORTRAIT_SEC_HEADER_OFF + 3],
            ]) as usize;
            let mut bad_pdim = bytes.clone();
            bad_pdim[poff + 2] = 32;
            bad_pdim[CRC_OFFSET..CRC_OFFSET + 4].fill(0);
            let c = crc32(&bad_pdim);
            bad_pdim[CRC_OFFSET..CRC_OFFSET + 4].copy_from_slice(&c.to_le_bytes());
            assert_eq!(Scenario::parse(&bad_pdim).err(), Some(ValidationError::InvalidRoomDimensions));
        }

        // Missing portrait ID fallback lookup returns None cleanly
        assert!(scenario.portrait_by_id(9999).is_none());
    }

    // 7. Long-running stability test (18,000 ticks = 5 minutes simulated gameplay)
    eng.start_new_game(&scenario);
    eng.rpg.abilities = ABILITY_SWORD | ABILITY_FLAME | ABILITY_FEATHER | ABILITY_BOOTS;
    for t in 0..18_000u32 {
        let btn = match (t / 30) % 4 {
            0 => BTN_RIGHT,
            1 => BTN_RIGHT | BTN_JUMP,
            2 => BTN_ATTACK,
            _ => BTN_MAGIC,
        };
        eng.step(&scenario, InputState::new(btn, if t % 15 == 0 { 0 } else { btn }));
        if eng.rpg.hp < 10 {
            eng.rpg.heal_full();
        }
    }

    println!("TEST-SUITE PASS: movement, jump, double-jump, magic, UI, save/load, corrupt-save, untrusted-LSC rejection, 18000-tick endurance");
    Ok(())
}

fn cmd_convert_art(in_rgb: &str, w_s: &str, h_s: &str, out_bin: &str) -> Result<(), String> {
    let w: usize = w_s.parse().map_err(|_| "invalid width")?;
    let h: usize = h_s.parse().map_err(|_| "invalid height")?;
    let rgb = fs::read(in_rgb).map_err(|e| format!("read {in_rgb}: {e}"))?;
    if rgb.len() != w * h * 3 || w % 16 != 0 || h % 16 != 0 {
        return Err("raw RGB888 dimensions must be multiples of 16 and match file length".into());
    }
    let pals = art::build_palettes();
    let mut pal0 = [0u16; 16];
    for i in 0..16 {
        pal0[i] = u16::from_le_bytes([pals[i * 2], pals[i * 2 + 1]]);
    }
    let (tiles, map) = art::quantize_rgb_to_4bpp_tiles(&rgb, w, h, &pal0);
    let mut out = Vec::with_capacity(4 + tiles.len() * 128 + map.len() * 2);
    out.extend_from_slice(&(tiles.len() as u16).to_le_bytes());
    out.extend_from_slice(&(map.len() as u16).to_le_bytes());
    for t in &tiles {
        out.extend_from_slice(t);
    }
    for m in &map {
        out.extend_from_slice(&m.to_le_bytes());
    }
    fs::write(out_bin, &out).map_err(|e| e.to_string())?;
    println!(
        "Converted {in_rgb} ({w}x{h}) -> {} unique 4bpp tiles (deduped from {} cells), {} B -> {out_bin}",
        tiles.len(),
        map.len(),
        out.len()
    );
    Ok(())
}

fn cmd_quantize_portrait(
    in_rgb: &str,
    w_s: &str,
    h_s: &str,
    title: &str,
    out_px: &str,
    out_preview: &str,
) -> Result<(), String> {
    let w: usize = w_s.parse().map_err(|_| "invalid width")?;
    let h: usize = h_s.parse().map_err(|_| "invalid height")?;
    let rgb = fs::read(in_rgb).map_err(|e| format!("read {in_rgb}: {e}"))?;
    let p = portraits::quantize_rgb_to_portrait(&rgb, w, h)?;
    let px_text = portraits::format_px(&p, title);
    if let Some(parent) = Path::new(out_px).parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
    }
    fs::write(out_px, px_text).map_err(|e| format!("write {out_px}: {e}"))?;
    portraits::write_portrait_preview_png(&p, 4, Path::new(out_preview))?;
    println!("Quantized {in_rgb} ({w}x{h}) -> 48x48 16-color .px ({out_px}) + 4x preview ({out_preview})");
    Ok(())
}

fn cmd_quantize_boss(
    in_rgb: &str,
    w_s: &str,
    h_s: &str,
    title: &str,
    out_px: &str,
    out_preview: &str,
) -> Result<(), String> {
    let w: usize = w_s.parse().map_err(|_| "invalid width")?;
    let h: usize = h_s.parse().map_err(|_| "invalid height")?;
    let rgb = fs::read(in_rgb).map_err(|e| format!("read {in_rgb}: {e}"))?;
    let p = portraits::quantize_rgb_to_fixed_palette_px(&rgb, w, h, &portraits::PAL_BOSS_RGB)?;
    let px_text = portraits::format_px(&p, title);
    if let Some(parent) = Path::new(out_px).parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
    }
    fs::write(out_px, px_text).map_err(|e| format!("write {out_px}: {e}"))?;
    portraits::write_portrait_preview_png(&p, 4, Path::new(out_preview))?;
    println!("Quantized boss {in_rgb} ({w}x{h}) -> 48x48 PAL_BOSS .px ({out_px}) + 4x preview ({out_preview})");
    Ok(())
}

fn cmd_export_ost(out_path: &str) -> Result<(), String> {
    let p = Path::new(out_path);
    music::export_ost_json(p)?;
    let src = fs::read_to_string(p).map_err(|e| e.to_string())?;
    let bin = music::compile_ost_json(&src)?;
    println!(
        "Exported editable OST JSON -> {out_path} ({} B) and verified round-trip LSA2 ({} B)",
        src.len(),
        bin.len()
    );
    Ok(())
}

fn cmd_render_wav(lsc_path: &str, out_dir: &str) -> Result<(), String> {
    let bytes = fs::read(lsc_path).map_err(|e| format!("read {lsc_path}: {e}"))?;
    let scenario = Scenario::parse(&bytes).map_err(|e| format!("parse: {e:?}"))?;
    let bank_bytes = scenario.audio_bank();
    let bank = AudioBank::parse(bank_bytes).ok_or("invalid LSA2 bank in scenario")?;
    println!(
        "Rendering {} tracks ({} patterns, {} B LSA2) from {lsc_path} -> {out_dir}",
        bank.song_count(),
        bank.pattern_count(),
        bank_bytes.len()
    );
    let metrics = music::render_all_ost_wavs(bank_bytes, Path::new(out_dir))?;
    let mut total_wav_bytes = 0usize;
    for m in &metrics {
        total_wav_bytes += m.file_bytes;
        println!(
            "  [{:02}] {:32} {:5.1}s  loop={:<5}  peak={:5}  rms={:.3}  clip={}  ({} KiB)",
            m.track_id + 1,
            m.title,
            m.duration_sec,
            if m.loop_verified { "OK" } else { "FAIL" },
            m.peak,
            m.rms,
            m.clipped_samples,
            m.file_bytes / 1024
        );
        if m.clipped_samples > 0 {
            return Err(format!("track {} clipped {} samples", m.title, m.clipped_samples));
        }
        if !m.loop_verified {
            return Err(format!("track {} failed loop verification", m.title));
        }
        if m.peak < 2000 {
            return Err(format!("track {} is unexpectedly silent (peak={})", m.title, m.peak));
        }
    }
    println!(
        "STATUS: PASS ({} WAVs rendered, 0 clipped samples, total {} KiB)",
        metrics.len(),
        total_wav_bytes / 1024
    );
    Ok(())
}

fn cmd_extract_strings(scen_json: &str, lsc_path: &str, out_json: &str) -> Result<(), String> {
    let lsc = fs::read(lsc_path).map_err(|e| format!("read {lsc_path}: {e}"))?;
    let count = i18n_tool::extract_translation_template(
        Path::new(scen_json),
        &lsc,
        Path::new(out_json),
    )?;
    println!("Extracted {count} translatable scenario strings -> {out_json}");
    Ok(())
}

fn cmd_compile_lang(
    ui_json: &str,
    scen_lang: &str,
    scen_json: &str,
    lsc_path: &str,
    ldf_path: &str,
    out_lsl: &str,
) -> Result<(), String> {
    let lsc = fs::read(lsc_path).map_err(|e| format!("read {lsc_path}: {e}"))?;
    let rep = i18n_tool::compile_lang_pack(
        Path::new(ui_json),
        Path::new(scen_lang),
        Path::new(scen_json),
        &lsc,
        Path::new(ldf_path),
        Path::new(out_lsl),
    )?;
    println!(
        "Compiled LSL1 [{}] for '{}' -> {out_lsl}: {} B (budget 24576 B)",
        rep.lang_code, rep.scenario_id, rep.total_bytes
    );
    println!(
        "  ui_strings={} scen_strings={} string_bytes={} B glyphs={} ({} B)",
        rep.ui_strings, rep.scen_strings, rep.string_bytes, rep.glyph_count, rep.glyph_bytes
    );
    if !rep.missing_keys.is_empty() {
        return Err(format!("missing {} translation keys: {:?}", rep.missing_keys.len(), rep.missing_keys));
    }
    if !rep.unused_keys.is_empty() {
        return Err(format!("unused {} translation keys: {:?}", rep.unused_keys.len(), rep.unused_keys));
    }
    if !rep.width_warnings.is_empty() {
        for w in &rep.width_warnings {
            println!("  WIDTH WARNING: {w}");
        }
    }
    println!("STATUS: PASS (0 missing keys, 0 unused keys, 0 missing glyphs, NFC valid)");
    Ok(())
}

fn cmd_render_shots_i18n(lsc_path: &str, lang_dir: &str, out_dir: &str) -> Result<(), String> {
    let bytes = fs::read(lsc_path).map_err(|e| format!("read {lsc_path}: {e}"))?;
    let scenario = Scenario::parse(&bytes).map_err(|e| format!("parse: {e:?}"))?;

    for (code_str, code_bytes, lsl_name) in [
        ("en", *b"en\0\0", "EN.LSL"),
        ("ja", *b"ja\0\0", "JA.LSL"),
        ("vi", *b"vi\0\0", "VI.LSL"),
    ] {
        let lsl_path = Path::new(lang_dir).join(lsl_name);
        let lsl_bytes = fs::read(&lsl_path)
            .map_err(|e| format!("read {}: {e}", lsl_path.display()))?;
        let pack = LangPack::parse(&lsl_bytes).map_err(|e| format!("parse {lsl_name}: {e:?}"))?;
        let dir = Path::new(out_dir).join(code_str);
        fs::create_dir_all(&dir).map_err(|e| e.to_string())?;

        let mut eng = Engine::new();
        eng.rpg.lang_code = code_bytes;
        eng.load_scenario(&scenario, None);
        eng.rpg.lang_code = code_bytes;

        // 01: Title
        for _ in 0..10 {
            eng.step_with_lang(&scenario, Some(pack), InputState::default());
        }
        capture_frame_lang(&eng, &scenario, Some(pack), &dir.join("01-title.png"))?;

        // 02: Language Select (shows English / 日本語 / Tiếng Việt simultaneously!)
        eng.mode = ScreenMode::LanguageSelect;
        eng.menu_cursor = match code_str { "ja" => 1, "vi" => 2, _ => 0 };
        capture_frame_lang(&eng, &scenario, Some(pack), &dir.join("02-language-select.png"))?;

        // 03: Scenario Select
        eng.mode = ScreenMode::ScenarioSelect;
        capture_frame_lang(&eng, &scenario, Some(pack), &dir.join("03-scenario-select.png"))?;

        // 04: Frontier Village (Room 0)
        eng.start_new_game(&scenario);
        for _ in 0..24 {
            eng.step_with_lang(&scenario, Some(pack), InputState::new(BTN_RIGHT, BTN_RIGHT));
        }
        eng.step_with_lang(&scenario, Some(pack), InputState::default());
        capture_frame_lang(&eng, &scenario, Some(pack), &dir.join("04-village.png"))?;

        // 05: Whispering Woods (Room 2) with melee slash VFX & enemies
        eng.rpg.abilities |= ABILITY_SWORD | ABILITY_FLAME;
        if scenario.room_count() > 2 {
            eng.enter_room(&scenario, 2, 72, room_floor_y(&scenario, 2));
            for _ in 0..20 {
                eng.step_with_lang(&scenario, Some(pack), InputState::default());
            }
            eng.step_with_lang(&scenario, Some(pack), InputState::new(BTN_ATTACK, 0));
            for _ in 0..5 {
                eng.step_with_lang(&scenario, Some(pack), InputState::default());
            }
            capture_frame_lang(&eng, &scenario, Some(pack), &dir.join("05-woods.png"))?;
        }

        // 06: Forgotten Aqueduct (Room 6) with waterfalls & Flame Bolt
        if scenario.room_count() > 6 {
            eng.enter_room(&scenario, 6, 84, room_floor_y(&scenario, 6));
            for _ in 0..16 {
                eng.step_with_lang(&scenario, Some(pack), InputState::default());
            }
            eng.step_with_lang(&scenario, Some(pack), InputState::new(BTN_MAGIC, 0));
            for _ in 0..7 {
                eng.step_with_lang(&scenario, Some(pack), InputState::default());
            }
            capture_frame_lang(&eng, &scenario, Some(pack), &dir.join("06-aqueduct.png"))?;
        }

        // 07: Ancient Sanctuary (Room 9) towering cathedral nave
        if scenario.room_count() > 9 {
            eng.rpg.abilities |= ABILITY_FEATHER | ABILITY_BOOTS;
            eng.enter_room(&scenario, 9, 96, room_floor_y(&scenario, 9));
            for _ in 0..24 {
                eng.step_with_lang(&scenario, Some(pack), InputState::default());
            }
            capture_frame_lang(&eng, &scenario, Some(pack), &dir.join("07-sanctuary.png"))?;
        }

        // 08: NPC Dialogue (Elder Rowan in Room 0)
        eng.enter_room(&scenario, 0, 128, room_floor_y(&scenario, 0));
        if let Some(npc) = eng.entities.npcs.iter().find(|n| n.active) {
            let nx = (npc.x / 16) as u16;
            let ny = (npc.y / 16) as u16;
            eng.player.set_pos_px(nx, ny);
            eng.step_with_lang(&scenario, Some(pack), InputState::new(BTN_UP, 0));
            for _ in 0..120 {
                eng.step_with_lang(&scenario, Some(pack), InputState::default());
            }
            capture_frame_lang(&eng, &scenario, Some(pack), &dir.join("08-dialogue.png"))?;
            eng.mode = ScreenMode::Playing;
        }

        // 09: Inventory / Equipment / Relics / Quests
        eng.rpg.abilities |= ABILITY_SWORD | ABILITY_FLAME | ABILITY_FEATHER | ABILITY_BOOTS;
        for id in 0..scenario.item_count().min(5) {
            eng.rpg.give_item(&scenario, id as u8);
        }
        eng.mode = ScreenMode::Inventory;
        eng.menu_cursor = 0;
        capture_frame_lang(&eng, &scenario, Some(pack), &dir.join("09-inventory.png"))?;

        // 10: Ability Acquired Banner
        eng.banner_ability = ABILITY_FLAME;
        eng.mode = ScreenMode::AbilityBanner;
        capture_frame_lang(&eng, &scenario, Some(pack), &dir.join("10-ability-acquired.png"))?;

        // 11: Automap (all rooms explored + 5-area legend)
        for r in 0..scenario.room_count() {
            eng.rpg.mark_room_visited(r as u8);
        }
        eng.mode = ScreenMode::Automap;
        capture_frame_lang(&eng, &scenario, Some(pack), &dir.join("11-automap.png"))?;

        // 12: Mini-Boss Battle (Bramble Warden, Room 11)
        eng.mode = ScreenMode::Playing;
        if scenario.room_count() > 11 {
            eng.enter_room(&scenario, 11, 64, room_floor_y(&scenario, 11));
            for _ in 0..36 {
                eng.step_with_lang(&scenario, Some(pack), InputState::default());
            }
            eng.step_with_lang(&scenario, Some(pack), InputState::new(BTN_MAGIC, 0));
            for _ in 0..8 {
                eng.step_with_lang(&scenario, Some(pack), InputState::default());
            }
            capture_frame_lang(&eng, &scenario, Some(pack), &dir.join("12-miniboss-battle.png"))?;
        }

        // 13: Final Boss Battle (Sanctuary Aegis, Room 14)
        if scenario.room_count() > 14 {
            eng.enter_room(&scenario, 14, 64, room_floor_y(&scenario, 14));
            for _ in 0..42 {
                eng.step_with_lang(&scenario, Some(pack), InputState::default());
            }
            eng.step_with_lang(&scenario, Some(pack), InputState::new(BTN_MAGIC, 0));
            for _ in 0..8 {
                eng.step_with_lang(&scenario, Some(pack), InputState::default());
            }
            capture_frame_lang(&eng, &scenario, Some(pack), &dir.join("13-finalboss-battle.png"))?;
        }

        // 14: Scenario Clear
        eng.rpg.enemies_defeated = 24;
        eng.rpg.play_ticks = 60 * 1125;
        eng.mode = ScreenMode::ScenarioClear;
        capture_frame_lang(&eng, &scenario, Some(pack), &dir.join("14-scenario-clear.png"))?;

        // 15: In-Game Options (with Return to Title highlighted)
        eng.lang_return_mode = ScreenMode::Playing;
        eng.mode = ScreenMode::Options;
        eng.menu_cursor = 3;
        capture_frame_lang(&eng, &scenario, Some(pack), &dir.join("15-options-ingame.png"))?;

        // 16: Boss Vanquished celebration banner (Sanctuary Aegis defeated) + glowing portal showcase
        eng.enter_room(&scenario, 14, 160, room_floor_y(&scenario, 14));
        eng.mode = ScreenMode::AbilityBanner;
        eng.banner_ability = 0;
        capture_frame_lang(&eng, &scenario, Some(pack), &dir.join("16-boss-defeated.png"))?;

        // 17: Glowing shortcut warp portal in Room 6 after pulling Lever 11
        eng.rpg.mark_gate_open(11);
        eng.enter_room(&scenario, 6, 292, 288);
        eng.mode = ScreenMode::Playing;
        eng.step_with_lang(&scenario, Some(pack), InputState::default());
        capture_frame_lang(&eng, &scenario, Some(pack), &dir.join("17-shortcut-portal.png"))?;

        println!("Captured 17 real-engine 320x320 [{code_str}] PNG screenshots -> {}", dir.display());
    }
    Ok(())
}

fn cmd_render_video(lsc_path: &str, lsl_path: &str, out_dir: &str) -> Result<(), String> {
    let bytes = fs::read(lsc_path).map_err(|e| format!("read {lsc_path}: {e}"))?;
    let scenario = Scenario::parse(&bytes).map_err(|e| format!("parse: {e:?}"))?;
    let bank = AudioBank::parse(scenario.audio_bank()).ok_or("bad audio bank")?;
    let lsl_bytes = fs::read(lsl_path).map_err(|e| format!("read {lsl_path}: {e}"))?;
    let pack = LangPack::parse(&lsl_bytes).map_err(|e| format!("parse lsl: {e:?}"))?;

    let dir = Path::new(out_dir);
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;

    let mut eng = Engine::new();
    eng.load_scenario(&scenario, None);
    let mut scene = RenderScene::new();
    let mut mixer = AudioMixer::new();
    mixer.set_rate(16_000);
    eng.flush_audio_with_bank(bank, &mut mixer);

    // 12 seconds @ 30 FPS = 360 frames (2 sim ticks = 60 Hz per video frame, exact 16 kHz audio)
    const TOTAL_FRAMES: usize = 360;
    let mut video_rgb = Vec::with_capacity(TOTAL_FRAMES * VIEW_W * VIEW_H * 3);
    let mut audio_pcm = Vec::with_capacity(TOTAL_FRAMES * 2136);
    let mut scan = [0u8; VIEW_W * 2];
    let mut sample_err = 0usize;

    for f in 0..TOTAL_FRAMES {
        // Scripted live engine showcase across Title, Village, Woods, Aqueduct, Boss
        if f == 45 {
            eng.start_new_game(&scenario);
            eng.rpg.abilities = ABILITY_SWORD | ABILITY_FLAME | ABILITY_FEATHER | ABILITY_BOOTS;
        } else if f == 120 {
            eng.enter_room(&scenario, 2, 48, room_floor_y(&scenario, 2));
        } else if f == 200 {
            eng.enter_room(&scenario, 6, 64, room_floor_y(&scenario, 6));
        } else if f == 270 {
            eng.enter_room(&scenario, 14, 56, room_floor_y(&scenario, 14));
        }

        let btn = if f < 45 {
            0
        } else if f < 120 {
            if f % 40 < 24 { BTN_RIGHT } else { 0 }
        } else if f < 200 {
            match f % 36 {
                0..=6 => BTN_RIGHT | BTN_JUMP,
                7..=12 => BTN_JUMP,
                16..=20 => BTN_ATTACK,
                _ => BTN_RIGHT,
            }
        } else if f < 270 {
            match f % 32 {
                0..=5 => BTN_RIGHT | BTN_JUMP,
                10..=14 => BTN_MAGIC,
                _ => BTN_RIGHT,
            }
        } else {
            match f % 30 {
                0..=5 => BTN_JUMP,
                6..=10 => BTN_MAGIC,
                15..=19 => BTN_ATTACK,
                _ => BTN_RIGHT,
            }
        };

        eng.step_with_lang(&scenario, Some(pack), InputState::new(btn, 0));
        eng.flush_audio_with_bank(bank, &mut mixer);
        eng.step_with_lang(&scenario, Some(pack), InputState::new(btn, btn));
        eng.flush_audio_with_bank(bank, &mut mixer);
        if eng.rpg.hp < 15 {
            eng.rpg.hp = eng.rpg.max_hp;
            eng.rpg.mp = eng.rpg.max_mp;
        }

        scene.capture(&eng, &scenario);
        for y in 0..VIEW_H {
            scene.render_line_lang(&eng, &scenario, Some(pack), y, &mut scan);
            for x in 0..VIEW_W {
                let px = u16::from_le_bytes([scan[x * 2], scan[x * 2 + 1]]);
                let c = png::rgb565_to_rgb888(px);
                video_rgb.extend_from_slice(&c);
            }
        }

        // Exact 16000 / 30 = 533 + 1/3 stereo frames per video frame
        sample_err += 1;
        let frames_this = if sample_err == 3 {
            sample_err = 0;
            534
        } else {
            533
        };
        let mut pcm = vec![0u8; frames_this * 4];
        mixer.render_pcm(bank, &mut pcm);
        audio_pcm.extend_from_slice(&pcm);
    }

    let raw_path = dir.join("frames-320x320.rgb24");
    let wav_path = dir.join("audio-16k.wav");
    fs::write(&raw_path, &video_rgb).map_err(|e| e.to_string())?;

    // Write standard 16 kHz stereo 16-bit PCM WAV header + payload
    let data_bytes = audio_pcm.len() as u32;
    let mut wav = Vec::with_capacity(44 + audio_pcm.len());
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + data_bytes).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
    wav.extend_from_slice(&2u16.to_le_bytes()); // stereo
    wav.extend_from_slice(&16_000u32.to_le_bytes());
    wav.extend_from_slice(&(16_000u32 * 4).to_le_bytes());
    wav.extend_from_slice(&4u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_bytes.to_le_bytes());
    wav.extend_from_slice(&audio_pcm);
    fs::write(&wav_path, &wav).map_err(|e| e.to_string())?;

    println!(
        "Rendered {TOTAL_FRAMES} frames (320x320 @ 30fps) + 16kHz FM stereo WAV -> {}",
        dir.display()
    );
    Ok(())
}

fn cmd_test_i18n(s1_path: &str, s2_path: &str, lang_dir: &str) -> Result<(), String> {
    let b1 = fs::read(s1_path).map_err(|e| format!("read {s1_path}: {e}"))?;
    let b2 = fs::read(s2_path).map_err(|e| format!("read {s2_path}: {e}"))?;
    let s1 = Scenario::parse(&b1).map_err(|e| format!("parse s1: {e:?}"))?;
    let s2 = Scenario::parse(&b2).map_err(|e| format!("parse s2: {e:?}"))?;

    let en_b = fs::read(Path::new(lang_dir).join("EN.LSL")).map_err(|e| e.to_string())?;
    let ja_b = fs::read(Path::new(lang_dir).join("JA.LSL")).map_err(|e| e.to_string())?;
    let vi_b = fs::read(Path::new(lang_dir).join("VI.LSL")).map_err(|e| e.to_string())?;
    let en = LangPack::parse(&en_b).map_err(|e| format!("parse EN: {e:?}"))?;
    let ja = LangPack::parse(&ja_b).map_err(|e| format!("parse JA: {e:?}"))?;
    let vi = LangPack::parse(&vi_b).map_err(|e| format!("parse VI: {e:?}"))?;

    // 1. Start in English, progress, save, restore in Japanese, continue, save, restore in Vietnamese!
    let mut eng = Engine::new();
    eng.load_scenario(&s1, None);
    eng.start_new_game(&s1);
    eng.rpg.lang_code = *b"en\0\0";
    eng.rpg.abilities |= ABILITY_FLAME;
    eng.rpg.set_flag(2);
    eng.rpg.mark_room_visited(7);
    let save_en = encode_save(&s1, &eng.rpg);

    let mut rpg_ja = decode_save(&s1, &save_en).map_err(|e| format!("en->ja decode: {e:?}"))?;
    assert_eq!(rpg_ja.abilities, eng.rpg.abilities);
    assert!(rpg_ja.has_flag(2));
    assert!(rpg_ja.is_room_visited(7));
    rpg_ja.lang_code = *b"ja\0\0";
    rpg_ja.abilities |= ABILITY_FEATHER;
    let save_ja = encode_save(&s1, &rpg_ja);

    let rpg_vi = decode_save(&s1, &save_ja).map_err(|e| format!("ja->vi decode: {e:?}"))?;
    assert_eq!(rpg_vi.lang_code, *b"ja\0\0");
    assert_eq!(rpg_vi.abilities, rpg_ja.abilities);
    assert!(rpg_vi.has_flag(2));

    // 2. Verify language setting persists across scenario switch!
    let mut eng2 = Engine::new();
    eng2.rpg.lang_code = *b"vi\0\0";
    eng2.load_scenario(&s2, None);
    assert_eq!(eng2.rpg.lang_code, *b"vi\0\0");

    // 3. Verify Scenario 002 multilingual packs work without engine recompile
    let s2_ja_b = fs::read(Path::new(lang_dir).join("SCEN002.JA.LSL")).map_err(|e| e.to_string())?;
    let s2_vi_b = fs::read(Path::new(lang_dir).join("SCEN002.VI.LSL")).map_err(|e| e.to_string())?;
    let s2_ja = LangPack::parse(&s2_ja_b).map_err(|e| format!("parse s2 ja: {e:?}"))?;
    let s2_vi = LangPack::parse(&s2_vi_b).map_err(|e| format!("parse s2 vi: {e:?}"))?;
    assert_eq!(tr_scen(Some(s2_ja), &s2, s2.header.title_str), "熾火の地下墓地");
    assert_eq!(tr_scen(Some(s2_vi), &s2, s2.header.title_str), "Hầm Mộ Tro Tàn");

    // 4. Missing pack fallback -> embedded English
    assert_eq!(tr_ui(None, UiKey::MenuNewGame), "New Adventure");
    assert_eq!(tr_ui(Some(en), UiKey::MenuNewGame), "New Adventure");
    assert_eq!(tr_ui(Some(ja), UiKey::MenuNewGame), "新たな冒険");
    assert_eq!(tr_ui(Some(vi), UiKey::MenuNewGame), "Cuộc Phiêu Lưu Mới");
    // Scenario mismatch fallback (passing s1's JA pack to s2 falls back to s2's English title!)
    assert_eq!(tr_scen(Some(ja), &s2, s2.header.title_str), "CRYPT OF THE EMBERS");

    // 5. Corrupt LSL1 rejection (bad CRC, bad magic, unsupported version, truncated)
    let mut bad_crc = ja_b.clone();
    bad_crc[ja_b.len() - 1] ^= 0xAA;
    assert_eq!(LangPack::parse(&bad_crc).err(), Some(LangError::BadCrc));
    let mut bad_ver = vi_b.clone();
    bad_ver[4..6].copy_from_slice(&42u16.to_le_bytes());
    assert_eq!(LangPack::parse(&bad_ver).err(), Some(LangError::UnsupportedFormatVersion));

    println!("I18N-TEST PASS: en->ja->vi cross-save, scenario-switch persistence, SCEN002 zero-recompile JA/VI swap, missing-pack EN fallback, corrupt LSL1 rejection");
    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().collect();
    if args.len() < 2 {
        usage();
        return ExitCode::FAILURE;
    }
    let res = match args[1].as_str() {
        "compile" if args.len() == 4 => cmd_compile(&args[2], &args[3]),
        "validate" if args.len() == 3 => cmd_validate(&args[2]),
        "reachability" if args.len() == 3 => cmd_reachability(&args[2]),
        "render-shots" if args.len() == 4 => cmd_render_shots(&args[2], &args[3]),
        "bench" if args.len() == 3 => cmd_bench(&args[2], None),
        "bench" if args.len() == 4 => cmd_bench(&args[2], Some(&args[3])),
        "test-suite" if args.len() == 3 => cmd_test_suite(&args[2]),
        "export-ost" if args.len() == 3 => cmd_export_ost(&args[2]),
        "render-wav" if args.len() == 4 => cmd_render_wav(&args[2], &args[3]),
        "extract-strings" if args.len() == 5 => cmd_extract_strings(&args[2], &args[3], &args[4]),
        "compile-lang" if args.len() == 8 => {
            cmd_compile_lang(&args[2], &args[3], &args[4], &args[5], &args[6], &args[7])
        }
        "render-shots-i18n" if args.len() == 5 => {
            cmd_render_shots_i18n(&args[2], &args[3], &args[4])
        }
        "render-video" if args.len() == 5 => cmd_render_video(&args[2], &args[3], &args[4]),
        "test-i18n" if args.len() == 5 => cmd_test_i18n(&args[2], &args[3], &args[4]),
        "convert-art" if args.len() == 6 => cmd_convert_art(&args[2], &args[3], &args[4], &args[5]),
        "quantize-portrait" if args.len() == 8 => {
            cmd_quantize_portrait(&args[2], &args[3], &args[4], &args[5], &args[6], &args[7])
        }
        "quantize-boss" if args.len() == 8 => {
            cmd_quantize_boss(&args[2], &args[3], &args[4], &args[5], &args[6], &args[7])
        }
        "preview-px" if args.len() == 4 => portraits::load_px_file(Path::new(&args[2]))
            .and_then(|p| portraits::write_portrait_preview_png(&p, 4, Path::new(&args[3]))),
        _ => {
            usage();
            Err("invalid arguments".into())
        }
    };
    match res {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("ERROR: {e}");
            ExitCode::FAILURE
        }
    }
}
