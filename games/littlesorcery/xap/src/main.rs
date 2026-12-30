//! LittleSorcery Native XAP for LittleDOʳS (PicoCalc RP2350 GENERAL).
//!
//! Uses strictly the public LittleDOʳS ABI 1.0 / SDK 1.0-1.1 interfaces:
//! - Display 1.0 (native 320x320 full-screen RGB565 scanline streaming)
//! - Input Event 1.0 (PicoCalc native + USB HID key mapping)
//! - Audio 1.0 (16 kHz stereo signed 16-bit PCM ring)
//! - VFS 1.0 / immutable / 1.1 (scenario loading & atomic saves)
//! - Logical I/O `MONOTONIC` microsecond clock

#![cfg_attr(not(test), no_std)]
#![cfg_attr(not(test), no_main)]

mod storage;

use littledors_sdk::{
    Api, CONTINUE, DEINIT, INIT, INVALID, IO, STEP, STOP, UNSUPPORTED, audio, display, input, io,
    vfs,
};
use littlesorcery_engine::{
    Engine,
    audio::{AudioBank, AudioMixer},
    format::Scenario,
    i18n::{LangPack, UiKey},
    renderer::RenderScene,
    save::{decode_save, encode_save},
    types::{
        BTN_ATTACK, BTN_CANCEL, BTN_DASH, BTN_DOWN, BTN_ITEM, BTN_JUMP, BTN_LEFT, BTN_MAGIC,
        BTN_PAUSE, BTN_RIGHT, BTN_UP, HUD_H, InputState, PLAY_H, ScreenMode, TICK_HZ, VIEW_H,
        VIEW_W,
    },
};
use storage::{LangLoader, SaveStorage, ScenarioLoader};

const EMPTY_RECT: display::Rect = display::Rect {
    x: 0,
    y: 0,
    width: 0,
    height: 0,
};
const VIEW_RECT: display::Rect = display::Rect {
    x: 0,
    y: 0,
    width: VIEW_W as u16,
    height: VIEW_H as u16,
};
const PLAY_RECT: display::Rect = display::Rect {
    x: 0,
    y: HUD_H as u16,
    width: VIEW_W as u16,
    height: PLAY_H as u16,
};

pub struct Host<'a> {
    api: &'a Api,
    owner: u32,
}

impl Host<'_> {
    fn call(&self, op: u32, req: &[u8], resp: &mut [u8]) -> i32 {
        unsafe {
            (self.api.dispatch)(
                self.owner,
                op,
                req.as_ptr(),
                req.len() as u32,
                resp.as_mut_ptr(),
                resp.len() as u32,
            )
        }
    }

    fn now(&self) -> Result<u64, i32> {
        let mut reply = [0u8; 8];
        status(self.call(io::MONOTONIC, &io::VERSION, &mut reply))?;
        Ok(u64::from_le_bytes(reply))
    }

    fn input(&self) -> input::Client<'_> {
        unsafe { input::Client::new(self.api, self.owner) }
    }

    pub fn vfs(&self) -> vfs::Client<'_> {
        unsafe { vfs::Client::new(self.api, self.owner) }
    }

    fn display(&self, req: &[u8]) -> Result<[u8; display::RESPONSE], i32> {
        let mut reply = [0u8; display::RESPONSE];
        status(self.call(display::DISPATCH, req, &mut reply))?;
        if reply[..3] != req[..3] {
            return Err(IO);
        }
        Ok(reply)
    }

    fn audio(&self, req: &[u8]) -> Result<[u8; audio::RESPONSE], i32> {
        let mut reply = [0u8; audio::RESPONSE];
        status(self.call(audio::DISPATCH, req, &mut reply))?;
        if reply[..3] != req[..3] {
            return Err(IO);
        }
        Ok(reply)
    }

    pub fn log(&self, msg: &[u8]) {
        self.call(littledors_sdk::LOG, msg, &mut []);
    }
}

fn status(code: i32) -> Result<(), i32> {
    if code == 0 { Ok(()) } else { Err(code) }
}

fn word(bytes: &[u8], off: usize) -> u32 {
    u32::from_le_bytes(bytes[off..off + 4].try_into().unwrap())
}

#[derive(Clone, Copy)]
enum DrawPhase {
    Idle,
    Line,
    Transfer(u32),
    Present,
    Fence(u32),
}

struct App {
    engine: Engine,
    scene: RenderScene,
    mixer: AudioMixer,
    loader: ScenarioLoader,
    lang_loader: LangLoader,
    storage: SaveStorage,
    scenario: Option<Scenario<'static>>,
    audio_bank: Option<AudioBank<'static>>,
    lang_pack: Option<LangPack<'static>>,
    audio_gen: u32,
    audio_started: bool,
    next_audio: u64,
    pcm: [u8; audio::HEADER + audio::MAX_WRITE],
    pcm_start: usize,
    pcm_end: usize,
    focus: Option<input::Focus>,
    held_buttons: u16,
    prev_buttons: u16,
    tap_buttons: u16,
    display_gen: u32,
    packet: [u8; display::WORKER_BYTES],
    phase: DrawPhase,
    frame_rect: display::Rect,
    y: u16,
    last_hud_sig: u64,
    hud_valid: bool,
    opening: bool,
    quitting: bool,
    benchmark: bool,
    started_us: u64,
    last_time_us: u64,
    sim_accum: u64,
    next_draw_us: u64,
    first_present_us: u64,
    last_present_us: u64,
    worst_frame_us: u64,
    frames: u32,
    ticks: u32,
}

impl App {
    const fn new() -> Self {
        Self {
            engine: Engine::new(),
            scene: RenderScene::new(),
            mixer: AudioMixer::new(),
            loader: ScenarioLoader::new(),
            lang_loader: LangLoader::new(),
            storage: SaveStorage::new(),
            scenario: None,
            audio_bank: None,
            lang_pack: None,
            audio_gen: 0,
            audio_started: false,
            next_audio: 0,
            pcm: [0; audio::HEADER + audio::MAX_WRITE],
            pcm_start: 0,
            pcm_end: 0,
            focus: None,
            held_buttons: 0,
            prev_buttons: 0,
            tap_buttons: 0,
            display_gen: 0,
            packet: [0; display::WORKER_BYTES],
            phase: DrawPhase::Idle,
            frame_rect: VIEW_RECT,
            y: 0,
            last_hud_sig: 0,
            hud_valid: false,
            opening: true,
            quitting: false,
            benchmark: false,
            started_us: 0,
            last_time_us: 0,
            sim_accum: 0,
            next_draw_us: 0,
            first_present_us: 0,
            last_present_us: 0,
            worst_frame_us: 0,
            frames: 0,
            ticks: 0,
        }
    }

    fn start(&mut self, host: &Host<'_>) -> Result<(), i32> {
        if self.started_us == 0 {
            self.started_us = host.now()?;
        }
        let Some(raw) = self.loader.step(host)? else {
            return Ok(());
        };
        let scenario = Scenario::parse(raw).map_err(|_| {
            host.log(b"LSORCERY: rejected invalid scenario package\r\n");
            INVALID
        })?;
        self.scenario = Some(scenario);
        self.audio_bank = AudioBank::parse(scenario.audio_bank());

        let saved = self
            .storage
            .probe_and_load(host)
            .and_then(|bytes| decode_save(&scenario, &bytes).ok());
        self.engine.load_scenario(&scenario, saved);
        let init_lang = self
            .engine
            .lang_change_requested
            .take()
            .unwrap_or(self.engine.rpg.lang_code);
        self.lang_pack = self.lang_loader.load(host, init_lang);
        if let Some(bank) = self.audio_bank {
            self.engine.flush_audio_with_bank(bank, &mut self.mixer);
        }

        // Verify Display 1.0 PicoCalc RGB565 320x320 capability
        let caps = host.display(&display::header(display::QUERY, 0, 0, 0, EMPTY_RECT, 0))?;
        if caps[3] != display::Format::Rgb565 as u8
            || u16::from_le_bytes([caps[8], caps[9]]) < VIEW_W as u16
            || u16::from_le_bytes([caps[10], caps[11]]) < VIEW_H as u16
            || u16::from_le_bytes([caps[16], caps[17]]) < 640
            || caps[18] & 1 == 0
        {
            return Err(UNSUPPORTED);
        }

        self.focus = Some(host.input().acquire()?);
        let lease = host.display(&display::header(display::ACQUIRE, 0, 0, 0, EMPTY_RECT, 0))?;
        self.display_gen = word(&lease, 8);

        match self.acquire_audio(host) {
            Ok(()) => {}
            Err(UNSUPPORTED) => host.log(b"LSORCERY: audio unavailable, continuing silent\r\n"),
            Err(e) => return Err(e),
        }

        self.last_time_us = host.now()?;
        self.next_draw_us = self.last_time_us;
        self.opening = false;
        Ok(())
    }

    fn acquire_audio(&mut self, host: &Host<'_>) -> Result<(), i32> {
        let reply = host.audio(&audio::header(audio::QUERY, 0, 0, 0))?;
        let caps = audio::Caps::decode(&reply)?;
        let rate = caps.check(0, 2, audio::SOURCE_PCM)?;
        let reply = host.audio(&audio::header(audio::ACQUIRE, 0, rate, 2))?;
        self.audio_gen = word(&reply, 4);
        self.mixer.set_rate(rate);
        Ok(())
    }

    fn read_input(&mut self, host: &Host<'_>) -> Result<(), i32> {
        let client = host.input();
        let focus = self.focus.as_ref().ok_or(IO)?;
        for _ in 0..8 {
            let Some(ev) = client.poll(focus)? else {
                break;
            };
            if matches!(ev.kind, input::RESET | input::DISCONNECT) {
                self.held_buttons = 0;
                self.tap_buttons = 0;
                continue;
            }
            if ev.kind != input::KEY {
                continue;
            }
            let pressed = ev.flags & input::DOWN != 0;
            let Some(mask) = map_key(ev) else {
                continue;
            };
            if pressed {
                if self.held_buttons & mask == 0 {
                    self.tap_buttons |= mask;
                }
                self.held_buttons |= mask;
            } else {
                self.held_buttons &= !mask;
            }
        }
        Ok(())
    }

    fn advance_sim(&mut self, scenario: Scenario<'_>, now: u64) {
        self.sim_accum = self
            .sim_accum
            .saturating_add(now.saturating_sub(self.last_time_us).saturating_mul(TICK_HZ));
        self.last_time_us = now;

        for _ in 0..4 {
            if self.sim_accum < 1_000_000 {
                break;
            }
            self.sim_accum -= 1_000_000;
            self.ticks = self.ticks.wrapping_add(1);

            let input = if self.benchmark {
                self.benchmark_input()
            } else {
                let taps = core::mem::take(&mut self.tap_buttons);
                let held = self.held_buttons | taps;
                let state = InputState {
                    held,
                    pressed: (held & !self.prev_buttons) | taps,
                };
                self.prev_buttons = self.held_buttons;
                state
            };

            self.engine.step_with_lang(&scenario, self.lang_pack, input);
            if let Some(bank) = self.audio_bank {
                self.engine.flush_audio_with_bank(bank, &mut self.mixer);
            }
            if self.engine.quit_requested {
                self.quitting = true;
                break;
            }
        }

        if self.benchmark && self.ticks >= 360 {
            self.quitting = true;
        }
    }

    fn benchmark_input(&self) -> InputState {
        let btn = match self.ticks {
            2 | 3 => BTN_JUMP, // Start new adventure
            20..=110 => BTN_RIGHT,
            111..=125 => BTN_RIGHT | BTN_JUMP,
            126..=145 => BTN_ATTACK,
            150..=170 => BTN_PAUSE,
            190..=210 => BTN_PAUSE,
            230..=240 => BTN_CANCEL,
            _ => BTN_RIGHT,
        };
        let pressed = if matches!(self.ticks, 2 | 111 | 126 | 150 | 190 | 230) {
            btn
        } else {
            0
        };
        InputState { held: btn, pressed }
    }

    fn audio_turn(&mut self, host: &Host<'_>) -> Result<(), i32> {
        if self.audio_gen == 0 {
            return Ok(());
        }
        let Some(bank) = self.audio_bank else {
            return Ok(());
        };
        for _ in 0..2 {
            let ans = host.audio(&audio::header(audio::STATUS, self.audio_gen, 0, 0))?;
            let st = audio::Status::decode(&ans);
            if st.state == audio::STATE_FAULTED {
                return Err(IO);
            }
            let avail = st.free.min(512u32.saturating_sub(st.queued)) as usize;
            if self.pcm_start == self.pcm_end {
                let size = (avail.min(audio::MAX_WRITE / 4)) * 4;
                if size == 0 {
                    return Ok(());
                }
                self.pcm_start = audio::HEADER;
                self.pcm_end = audio::HEADER + size;
                self.mixer
                    .render_pcm(bank, &mut self.pcm[self.pcm_start..self.pcm_end]);
            }
            let begin = self.pcm_start - audio::HEADER;
            self.pcm[begin..self.pcm_start].copy_from_slice(&audio::header(
                audio::WRITE,
                self.audio_gen,
                0,
                0,
            ));
            let ans = host.audio(&self.pcm[begin..self.pcm_end])?;
            let accepted = word(&ans, 4) as usize * 4;
            if accepted > self.pcm_end - self.pcm_start {
                return Err(IO);
            }
            self.pcm_start += accepted;
            if !self.audio_started && accepted != 0 {
                host.audio(&audio::header(audio::START, self.audio_gen, 0, 0))?;
                self.audio_started = true;
            }
            if accepted == 0 || self.pcm_start < self.pcm_end || st.queued + (accepted as u32 / 4) >= 384 {
                break;
            }
        }
        Ok(())
    }

    fn compute_hud_sig(&self, scenario: &Scenario<'_>) -> u64 {
        let boss_hp = self
            .engine
            .entities
            .active_boss()
            .map_or(0xFFFFu16, |b| b.hp);
        let pots = u64::from(self.engine.rpg.hp_potion_count(scenario));
        let lang_u = u32::from_le_bytes(self.engine.rpg.lang_code);
        let mut h = u64::from(self.engine.rpg.hp)
            | (u64::from(self.engine.rpg.max_hp) << 12)
            | (u64::from(self.engine.rpg.mp) << 24)
            | (u64::from(self.engine.rpg.abilities) << 36)
            | (u64::from(self.engine.map.area_id) << 44)
            | (pots << 52);
        h ^= (u64::from(boss_hp) << 17) ^ (u64::from(lang_u) << 3);
        h
    }

    fn draw(&mut self, host: &Host<'_>, scenario: Scenario<'_>, now: u64) -> Result<(), i32> {
        for i in 0..24 {
            if (i & 3) == 3 {
                let t = host.now()?;
                if t >= self.next_audio {
                    self.audio_turn(host)?;
                    self.next_audio = t + 4_000;
                }
            }
            if let DrawPhase::Transfer(ticket) = self.phase {
                if !self.poll_display(host, display::Kind::Transfer, ticket)? {
                    return Ok(());
                }
                self.y += 1;
                let end = self.frame_rect.y + self.frame_rect.height;
                self.phase = if self.y < end {
                    DrawPhase::Line
                } else {
                    DrawPhase::Present
                };
            }
            match self.phase {
                DrawPhase::Idle => {
                    if now < self.next_draw_us {
                        return Ok(());
                    }
                    self.scene.capture(&self.engine, &scenario);
                    let playing_hud = matches!(
                        self.engine.mode,
                        ScreenMode::Playing
                            | ScreenMode::Dialogue
                            | ScreenMode::Inventory
                            | ScreenMode::Automap
                            | ScreenMode::AbilityBanner
                    );
                    if playing_hud {
                        let sig = self.compute_hud_sig(&scenario);
                        if self.hud_valid && sig == self.last_hud_sig {
                            // Contiguous Display 1.0 partial update: skip unchanged 24px HUD!
                            self.frame_rect = PLAY_RECT;
                        } else {
                            self.frame_rect = VIEW_RECT;
                            self.last_hud_sig = sig;
                            self.hud_valid = true;
                        }
                    } else {
                        self.frame_rect = VIEW_RECT;
                        self.hud_valid = false;
                    }
                    self.y = self.frame_rect.y;
                    self.next_draw_us = now + 1_000_000 / 30;
                    self.phase = DrawPhase::Line;
                }
                DrawPhase::Line => {
                    let rect = display::Rect {
                        x: 0,
                        y: self.y,
                        width: VIEW_W as u16,
                        height: 1,
                    };
                    let stride = VIEW_W * 2;
                    let row = &mut self.packet[display::HEADER..display::HEADER + stride];
                    self.scene.render_line_lang(
                        &self.engine,
                        &scenario,
                        self.lang_pack,
                        usize::from(self.y),
                        row.try_into().map_err(|_| INVALID)?,
                    );
                    self.packet[..display::HEADER].copy_from_slice(&display::header(
                        display::TRANSFER,
                        display::Format::Rgb565 as u8,
                        self.display_gen,
                        0,
                        rect,
                        stride as u32,
                    ));
                    let ticket = word(&host.display(&self.packet[..display::HEADER + stride])?, 4);
                    self.phase = DrawPhase::Transfer(ticket);
                }
                DrawPhase::Transfer(_) => return Err(IO),
                DrawPhase::Present => {
                    let ticket = word(
                        &host.display(&display::header(
                            display::PRESENT,
                            0,
                            self.display_gen,
                            0,
                            self.frame_rect,
                            0,
                        ))?,
                        4,
                    );
                    self.phase = DrawPhase::Fence(ticket);
                    return Ok(());
                }
                DrawPhase::Fence(ticket) => {
                    if self.poll_display(host, display::Kind::Present, ticket)? {
                        if self.frames == 0 {
                            self.first_present_us = now;
                        } else {
                            let dt = now.saturating_sub(self.last_present_us);
                            if dt < 1_000_000 {
                                self.worst_frame_us = self.worst_frame_us.max(dt);
                            }
                        }
                        self.last_present_us = now;
                        self.frames = self.frames.wrapping_add(1);
                        self.phase = DrawPhase::Idle;
                    }
                    return Ok(());
                }
            }
        }
        Ok(())
    }

    fn poll_display(&self, host: &Host<'_>, kind: display::Kind, ticket: u32) -> Result<bool, i32> {
        let reply = host.display(&display::header(
            display::POLL,
            kind as u8,
            self.display_gen,
            ticket,
            EMPTY_RECT,
            0,
        ))?;
        match reply[3] {
            0 => Ok(false),
            x if x == display::Outcome::Complete as u8 => Ok(true),
            _ => Err(IO),
        }
    }

    fn step(&mut self, host: &Host<'_>) -> Result<i32, i32> {
        if self.opening {
            self.start(host)?;
            return Ok(CONTINUE);
        }
        let scenario = self.scenario.ok_or(IO)?;

        if self.quitting {
            if self.display_gen != 0 {
                // Quiesce Display/Audio/Input before VFS 1.1 Flash save write
                self.release_io(host);
                if self.engine.save_requested {
                    let bytes = encode_save(&scenario, &self.engine.rpg);
                    self.storage.begin_write(bytes);
                    self.engine.save_requested = false;
                }
                return Ok(CONTINUE);
            }
            if self.storage.step(host) {
                return Ok(CONTINUE);
            }
            return Ok(0);
        }

        self.read_input(host)?;
        let now = host.now()?;
        self.advance_sim(scenario, now);
        if let Some(new_lang) = self.engine.lang_change_requested.take() {
            self.lang_pack = self.lang_loader.load(host, new_lang);
            self.hud_valid = false;
            if self.lang_pack.is_none() && new_lang != *b"en\0\0" {
                self.engine.set_toast_ui(UiKey::ErrMissingLang);
            }
            // Yield cooperatively after VFS language pack load + CRC32 validation
            return Ok(CONTINUE);
        }
        if self.quitting {
            return Ok(CONTINUE);
        }
        if now >= self.next_audio {
            self.audio_turn(host)?;
            self.next_audio = now + 4_000;
        }
        self.draw(host, scenario, now)?;
        Ok(CONTINUE)
    }

    fn release_io(&mut self, host: &Host<'_>) {
        let mut underruns = 0u32;
        if self.audio_gen != 0 {
            if let Ok(reply) = host.audio(&audio::header(audio::STATUS, self.audio_gen, 0, 0)) {
                underruns = audio::Status::decode(&reply).underruns;
            }
            let _ = host.audio(&audio::header(audio::RELEASE, self.audio_gen, 0, 0));
            self.audio_gen = 0;
        }
        if self.display_gen != 0 {
            self.log_metrics(host, underruns);
            let _ = host.display(&display::header(
                display::STOP,
                0,
                self.display_gen,
                0,
                EMPTY_RECT,
                0,
            ));
            self.display_gen = 0;
        }
        if let Some(focus) = self.focus.take() {
            let _ = host.input().release(focus);
        }
    }

    fn retire(&mut self, host: &Host<'_>) {
        self.release_io(host);
        self.storage.close(host);
        self.scenario = None;
        self.loader.close(host);
    }

    fn log_metrics(&self, host: &Host<'_>, underruns: u32) {
        fn push_bytes(dst: &mut [u8; 200], l: &mut usize, b: &[u8]) {
            let n = b.len().min(dst.len() - *l);
            dst[*l..*l + n].copy_from_slice(&b[..n]);
            *l += n;
        }
        fn push_u64(dst: &mut [u8; 200], l: &mut usize, mut v: u64) {
            let mut tmp = [0u8; 20];
            let mut i = 20usize;
            if v == 0 {
                i -= 1;
                tmp[i] = b'0';
            } else {
                while v > 0 && i > 0 {
                    i -= 1;
                    tmp[i] = b'0' + (v % 10) as u8;
                    v /= 10;
                }
            }
            push_bytes(dst, l, &tmp[i..]);
        }
        let mut buf = [0u8; 200];
        let mut len = 0usize;
        push_bytes(&mut buf, &mut len, b"LSORCERY frames=");
        push_u64(&mut buf, &mut len, u64::from(self.frames));
        push_bytes(&mut buf, &mut len, b" ticks=");
        push_u64(&mut buf, &mut len, u64::from(self.ticks));
        push_bytes(&mut buf, &mut len, b" startup_us=");
        push_u64(&mut buf, &mut len, self.first_present_us.saturating_sub(self.started_us));
        push_bytes(&mut buf, &mut len, b" span_us=");
        push_u64(&mut buf, &mut len, self.last_present_us.saturating_sub(self.first_present_us));
        push_bytes(&mut buf, &mut len, b" worst_us=");
        push_u64(&mut buf, &mut len, self.worst_frame_us);
        push_bytes(&mut buf, &mut len, b" underruns=");
        push_u64(&mut buf, &mut len, u64::from(underruns));
        push_bytes(&mut buf, &mut len, b"\r\n");
        host.log(&buf[..len]);
    }
}

/// Map both USB HID Usage codes and PicoCalc native codes to LittleSorcery buttons.
///
/// PicoCalc ergonomic priority 4-key action layout:
/// - `F5`   (`0x85` native / `0x3E` USB HID): Jump / Menu Confirm
/// - `F4`   (`0x84` native / `0x3D` USB HID): Iron Blade Melee Attack
/// - `Del`  (`0xD4` native / `0x4C` USB HID): Flame Bolt Magic
/// - `Back` (`8|127` native / `0x2A` USB HID): Gale Dash (in-game) / Back & Cancel (menus)
/// Plus `F1`/`F3`/`Tab`/`Enter` = Pause/Inventory/Automap, `F2`/`Q` = Quick Potion,
/// `Esc` = Cancel/Exit, and desktop `Arrows`/`WASD` + `Z/X/C/V` + `K/J/L/U` aliases.
fn map_key(ev: input::Event) -> Option<u16> {
    let usage = ev.flags & input::USAGE != 0;
    let code = if !usage && (65..=90).contains(&ev.code) {
        ev.code + 32
    } else {
        ev.code
    };
    if usage {
        match code {
            0x50 | 0x04 => Some(BTN_LEFT),              // Left / A
            0x4F | 0x07 => Some(BTN_RIGHT),             // Right / D
            0x52 | 0x1A => Some(BTN_UP),                // Up / W
            0x51 | 0x16 => Some(BTN_DOWN),              // Down / S
            0x3E | 0x1D | 0x2C | 0x0E => Some(BTN_JUMP),// F5 / Z / Space / K
            0x3D | 0x1B | 0x0D => Some(BTN_ATTACK),     // F4 / X / J
            0x4C | 0x06 | 0x0F => Some(BTN_MAGIC),      // Del / C / L
            0x2A => Some(BTN_DASH | BTN_CANCEL),        // Back (Dash in-game / Back in menus)
            0x19 | 0x18 | 0xE1 => Some(BTN_DASH),       // V / U / LShift
            0x3B | 0x14 | 0x0C => Some(BTN_ITEM),       // F2 / Q / I
            0x3A | 0x3C | 0x2B | 0x28 | 0x10 => Some(BTN_PAUSE), // F1 / F3 / Tab / Enter / M
            0x29 => Some(BTN_CANCEL),                   // Esc
            _ => None,
        }
    } else {
        match code {
            0xB4 | 97 => Some(BTN_LEFT),                   // PicoCalc Left / 'a'
            0xB7 | 100 => Some(BTN_RIGHT),                 // PicoCalc Right / 'd'
            0xB5 | 119 => Some(BTN_UP),                    // PicoCalc Up / 'w'
            0xB6 | 115 => Some(BTN_DOWN),                  // PicoCalc Down / 's'
            0x85 | 122 | 32 | 107 => Some(BTN_JUMP),       // PicoCalc F5 / 'z' / Space / 'k'
            0x84 | 120 | 106 => Some(BTN_ATTACK),          // PicoCalc F4 / 'x' / 'j'
            0xD4 | 99 | 108 => Some(BTN_MAGIC),            // PicoCalc Del / 'c' / 'l'
            8 | 127 => Some(BTN_DASH | BTN_CANCEL),        // PicoCalc Back (Dash / Menu Back)
            118 | 117 => Some(BTN_DASH),                   // 'v' / 'u'
            0x82 | 113 | 105 => Some(BTN_ITEM),            // PicoCalc F2 / 'q' / 'i'
            0x81 | 0x83 | 9 | 13 | 10 | 109 => Some(BTN_PAUSE), // F1 / F3 / Tab / Enter / 'm'
            27 | 0xB1 => Some(BTN_CANCEL),                 // Esc / PicoCalc Esc
            _ => None,
        }
    }
}

static mut APP: App = App::new();

/// # Safety
/// LittleDOʳS Core launches one foreground instance and serializes entry calls.
#[unsafe(no_mangle)]
#[unsafe(link_section = ".text.module_entry")]
pub unsafe extern "C" fn module_entry(api: *const Api, owner: u32, op: u32, argument: u32) -> i32 {
    let Some(api) = (unsafe { api.as_ref() }).filter(|a| a.compatible(0)) else {
        return INVALID;
    };
    let host = Host { api, owner };
    let app = unsafe { &mut *core::ptr::addr_of_mut!(APP) };
    match op {
        INIT => 0,
        STEP => {
            if app.opening {
                app.benchmark = argument == 16;
            }
            app.step(&host).unwrap_or_else(|err| {
                host.log(b"LSORCERY: foreground I/O error\r\n");
                err
            })
        }
        STOP | DEINIT => {
            app.retire(&host);
            0
        }
        _ => INVALID,
    }
}

#[cfg(not(test))]
#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    unsafe { core::arch::asm!("udf #0", options(noreturn)) }
}
