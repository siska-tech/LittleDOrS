//! OVERDRIVE.XAP — Native LittleDOʳS Megademo Entrypoint.
//!
//! Uses only documented LittleDOʳS ABI 1.0 contracts:
//! - Display 1.0 (RGB565 320x320, 16-row batching, non-fragmented partial update,
//!   contiguous direct-stream fast path)
//! - Audio 1.0 (16 kHz stereo signed 16-bit PCM, 2 ms pump, audio-clock sync)
//! - Input 1.0 (ESC quit, SPACE/ENTER/N next scene, P prev, 1-8 jump, L loop, B benchmark)
//! - Monotonic microsecond clock & LOG
//!
//! Run arguments (`RUN /bin/overdrive.xap [arg]`):
//! - `0` (default): SAFE profile (30 fps cap, full 8 scenes)
//! - `1`: SAFE profile + loop
//! - `2`: PERFORMANCE profile (60 fps partial / 45 fps full)
//! - `3`: PERFORMANCE profile + loop
//! - `4`: BENCHMARK profile (uncapped FPS)
//! - `16..=23`: Automated single-scene benchmark for Scene 1..8 (8 seconds, logs stats, exits)

#![cfg_attr(not(test), no_std)]
#![cfg_attr(not(test), no_main)]

use littledors_sdk::{
    Api, CONTINUE, DEINIT, INIT, INVALID, IO, STEP, STOP, UNSUPPORTED, audio, display, input, io,
};
use overdrive::{
    DemoEngine,
    math::hash_row,
    scenes::{HEIGHT, WIDTH},
    timeline::{AUDIO_RATE, SCENE_COUNT, SCENE_START_SAMPLES, SceneId, TOTAL_SAMPLES},
};

const EMPTY_RECT: display::Rect = display::Rect {
    x: 0,
    y: 0,
    width: 0,
    height: 0,
};
const PANEL: display::Rect = display::Rect {
    x: 0,
    y: 0,
    width: WIDTH as u16,
    height: HEIGHT as u16,
};

struct Host<'a> {
    api: &'a Api,
    owner: u32,
}

impl Host<'_> {
    fn call(&self, op: u32, request: &[u8], response: &mut [u8]) -> i32 {
        unsafe {
            (self.api.dispatch)(
                self.owner,
                op,
                request.as_ptr(),
                request.len() as u32,
                response.as_mut_ptr(),
                response.len() as u32,
            )
        }
    }
    fn now(&self) -> Result<u64, i32> {
        let mut reply = [0; 8];
        status(self.call(io::MONOTONIC, &io::VERSION, &mut reply))?;
        Ok(u64::from_le_bytes(reply))
    }
    fn input(&self) -> input::Client<'_> {
        unsafe { input::Client::new(self.api, self.owner) }
    }
    fn display(&self, request: &[u8]) -> Result<[u8; display::RESPONSE], i32> {
        let mut reply = [0; display::RESPONSE];
        status(self.call(display::DISPATCH, request, &mut reply))?;
        if reply[..3] != request[..3] {
            return Err(IO);
        }
        Ok(reply)
    }
    fn audio(&self, request: &[u8]) -> Result<[u8; audio::RESPONSE], i32> {
        let mut reply = [0; audio::RESPONSE];
        status(self.call(audio::DISPATCH, request, &mut reply))?;
        if reply[..3] != request[..3] {
            return Err(IO);
        }
        Ok(reply)
    }
    fn log(&self, message: &[u8]) {
        self.call(littledors_sdk::LOG, message, &mut []);
    }
}

fn status(code: i32) -> Result<(), i32> {
    if code == 0 { Ok(()) } else { Err(code) }
}
fn word(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}

#[derive(Clone, Copy)]
enum Draw {
    Idle,
    Line,
    Transfer(u32),
    Present,
    Fence(u32),
}

struct App {
    engine: DemoEngine,
    started: bool,
    quitting: bool,
    performance: bool,
    benchmark: bool,
    auto_bench_scene: Option<SceneId>,
    auto_bench_end_sample: u32,
    focus: Option<input::Focus>,
    display: u32,
    audio: u32,
    audio_started: bool,
    audio_latency: u32,
    audio_origin_played: u32,
    timeline_origin_sample: u32,
    timeline_origin_us: u64,
    next_audio_us: u64,
    pcm: [u8; audio::HEADER + audio::MAX_WRITE],
    pcm_start: usize,
    pcm_end: usize,
    packet: [u8; display::WORKER_BYTES],
    row_hash: [u64; HEIGHT],
    row_valid: bool,
    panel_cleared: bool,
    phase: Draw,
    y: u16,
    frame_y_start: u16,
    frame_y_end: u16,
    frame_sent_any: bool,
    frame_lines_sent: u32,
    frame_lines_skipped: u32,
    frame_start_us: u64,
    last_present_us: u64,
    next_draw_us: u64,
    started_us: u64,
    first_present_done: bool,
    last_audio_played: u32,
}

impl App {
    const fn new() -> Self {
        Self {
            engine: DemoEngine::new(),
            started: false,
            quitting: false,
            performance: false,
            benchmark: false,
            auto_bench_scene: None,
            auto_bench_end_sample: 0,
            focus: None,
            display: 0,
            audio: 0,
            audio_started: false,
            audio_latency: 0,
            audio_origin_played: 0,
            timeline_origin_sample: 0,
            timeline_origin_us: 0,
            next_audio_us: 0,
            pcm: [0; audio::HEADER + audio::MAX_WRITE],
            pcm_start: 0,
            pcm_end: 0,
            packet: [0; display::WORKER_BYTES],
            row_hash: [0; HEIGHT],
            row_valid: false,
            panel_cleared: false,
            phase: Draw::Idle,
            y: 0,
            frame_y_start: 0,
            frame_y_end: 0,
            frame_sent_any: false,
            frame_lines_sent: 0,
            frame_lines_skipped: 0,
            frame_start_us: 0,
            last_present_us: 0,
            next_draw_us: 0,
            started_us: 0,
            first_present_done: false,
            last_audio_played: 0,
        }
    }

    fn parse_arg(&mut self, arg: u32) -> Result<(), i32> {
        if (16..24).contains(&arg) {
            let sc = SceneId::from_index((arg - 16) as usize);
            self.auto_bench_scene = Some(sc);
            self.engine.single_scene = Some(sc);
            self.benchmark = true;
            self.performance = true;
            let start = SCENE_START_SAMPLES[sc.index()];
            self.timeline_origin_sample = start;
            self.auto_bench_end_sample = start + AUDIO_RATE * 8; // 8-second automated benchmark
            self.engine.seek_scene(sc);
            return Ok(());
        }
        if arg > 7 {
            return Err(INVALID);
        }
        self.engine.loop_enabled = arg & 1 != 0;
        self.performance = arg & 2 != 0;
        self.benchmark = arg & 4 != 0;
        Ok(())
    }

    fn start(&mut self, host: &Host<'_>) -> Result<(), i32> {
        self.started_us = host.now()?;
        let caps = host.display(&display::header(display::QUERY, 0, 0, 0, EMPTY_RECT, 0))?;
        if caps[3] != display::Format::Rgb565 as u8
            || word(&caps, 8) != 0x0140_0140
            || u16::from_le_bytes([caps[16], caps[17]]) < 640
            || caps[18] & 1 == 0
        {
            return Err(UNSUPPORTED);
        }
        self.focus = Some(host.input().acquire()?);
        let lease = host.display(&display::header(display::ACQUIRE, 0, 0, 0, EMPTY_RECT, 0))?;
        self.display = word(&lease, 8);
        match self.acquire_audio(host) {
            Ok(()) => {}
            Err(UNSUPPORTED) => host.log(overdrive::a4!(b"OVERDRIVE: audio unavailable\r\n")),
            Err(e) => return Err(e),
        }
        let now = host.now()?;
        self.timeline_origin_us = now;
        self.next_audio_us = now;
        self.next_draw_us = now;
        self.started = true;
        Ok(())
    }

    fn acquire_audio(&mut self, host: &Host<'_>) -> Result<(), i32> {
        let reply = host.audio(&audio::header(audio::QUERY, 0, 0, 0))?;
        let caps = audio::Caps::decode(&reply)?;
        let rate = caps.check(AUDIO_RATE, 2, audio::SOURCE_PCM)?;
        let reply = host.audio(&audio::header(audio::ACQUIRE, 0, rate, 2))?;
        self.audio = word(&reply, 4);
        self.audio_latency = caps.latency_frames;
        Ok(())
    }

    fn jump_to_scene(&mut self, host: &Host<'_>, scene: SceneId, now: u64) -> Result<(), i32> {
        let start = SCENE_START_SAMPLES[scene.index()];
        self.timeline_origin_sample = start;
        self.timeline_origin_us = now;
        self.audio_origin_played = self.last_audio_played;
        self.engine.seek_scene(scene);
        self.pcm_start = 0;
        self.pcm_end = 0;
        self.panel_cleared = false;
        self.row_valid = false;
        if self.audio != 0 && self.audio_started {
            let _ = host.audio(&audio::header(audio::STOP, self.audio, 0, 0));
            self.audio_started = false;
        }
        Ok(())
    }

    fn read_input(&mut self, host: &Host<'_>, now: u64) -> Result<(), i32> {
        let client = host.input();
        let mut jump_target: Option<SceneId> = None;
        for _ in 0..8 {
            let focus = self.focus.as_ref().ok_or(IO)?;
            let Some(event) = client.poll(focus)? else {
                break;
            };
            if event.kind != input::KEY || event.flags & input::DOWN == 0 {
                continue;
            }
            let usage = event.flags & input::USAGE != 0;
            let code = event.code;
            // ESC -> exit cleanly to Native Shell
            if (usage && code == 0x29) || (!usage && matches!(code, 27 | 0xb1)) {
                self.quitting = true;
                break;
            }
            if self.auto_bench_scene.is_some() {
                continue;
            }
            let cur = self.engine.current_ft.scene.index();
            // SPACE / ENTER / N -> next scene
            if (usage && matches!(code, 0x2c | 0x28 | 0x11))
                || (!usage && matches!(code, 32 | 13 | 10 | 110 | 78))
            {
                jump_target = Some(SceneId::from_index((cur + 1) % SCENE_COUNT));
            } else if (usage && matches!(code, 0x13 | 0x2a))
                || (!usage && matches!(code, 8 | 112 | 80))
            {
                jump_target = Some(SceneId::from_index((cur + SCENE_COUNT - 1) % SCENE_COUNT));
            } else if (!usage && (49..=56).contains(&code))
                || (usage && (0x1e..=0x25).contains(&code))
            {
                let idx = if usage {
                    (code - 0x1e) as usize
                } else {
                    (code - 49) as usize
                };
                jump_target = Some(SceneId::from_index(idx));
            } else if (usage && code == 0x0f) || (!usage && matches!(code, 108 | 76)) {
                self.engine.loop_enabled = !self.engine.loop_enabled;
            } else if (usage && code == 0x05) || (!usage && matches!(code, 98 | 66)) {
                self.benchmark = !self.benchmark;
            }
        }
        if let Some(target) = jump_target {
            self.jump_to_scene(host, target, now)?;
        }
        Ok(())
    }

    fn audio_turn(&mut self, host: &Host<'_>) -> Result<(), i32> {
        if self.audio == 0 {
            return Ok(());
        }
        let answer = host.audio(&audio::header(audio::STATUS, self.audio, 0, 0))?;
        let st = audio::Status::decode(&answer);
        if st.state == audio::STATE_FAULTED {
            return Err(IO);
        }
        self.last_audio_played = st.played;
        self.engine.telemetry.audio_underruns = st.underruns;

        // Keep 512..768 frames queued (~32..48 ms) in the Core ring for 0 underruns
        let target_queue = 768u32;
        let available = st.free.min(target_queue.saturating_sub(st.queued)) as usize;
        if self.pcm_start == self.pcm_end {
            let size = available.min(audio::MAX_WRITE / 4) * 4;
            if size == 0 {
                return Ok(());
            }
            self.pcm_start = audio::HEADER;
            self.pcm_end = audio::HEADER + size;
            self.engine
                .synth
                .render_pcm_bytes(&mut self.pcm[self.pcm_start..self.pcm_end]);
        }
        let begin = self.pcm_start - audio::HEADER;
        self.pcm[begin..self.pcm_start].copy_from_slice(&audio::header(
            audio::WRITE,
            self.audio,
            0,
            0,
        ));
        let answer = host.audio(&self.pcm[begin..self.pcm_end])?;
        let accepted = word(&answer, 4) as usize * 4;
        if accepted > self.pcm_end - self.pcm_start {
            return Err(IO);
        }
        self.pcm_start += accepted;
        if !self.audio_started && accepted != 0 {
            host.audio(&audio::header(audio::START, self.audio, 0, 0))?;
            self.audio_origin_played = st.played;
            self.audio_started = true;
        }
        Ok(())
    }

    /// Compute exact current sample position from Audio `played` clock (or monotonic fallback).
    fn current_sample(&self, now: u64) -> (u32, u32) {
        let mono_elapsed = ((now.saturating_sub(self.timeline_origin_us) * AUDIO_RATE as u64)
            / 1_000_000) as u32;
        let mono_sample = self.timeline_origin_sample.wrapping_add(mono_elapsed);
        if self.audio != 0 && self.audio_started {
            let played_delta = self
                .last_audio_played
                .wrapping_sub(self.audio_origin_played)
                .saturating_sub(self.audio_latency);
            let audio_sample = self.timeline_origin_sample.wrapping_add(played_delta);
            let diff_samples = audio_sample.abs_diff(mono_sample);
            let sync_err_us = ((diff_samples as u64 * 1_000_000) / AUDIO_RATE as u64) as u32;
            (audio_sample, sync_err_us)
        } else {
            (mono_sample, 0)
        }
    }

    fn draw(&mut self, host: &Host<'_>, now: u64) -> Result<(), i32> {
        for _ in 0..16 {
            if let Draw::Transfer(ticket) = self.phase {
                if !self.poll_display(host, display::Kind::Transfer, ticket)? {
                    return Ok(());
                }
                self.y += 1;
                self.phase = if self.y < self.frame_y_end {
                    Draw::Line
                } else {
                    Draw::Present
                };
            }
            match self.phase {
                Draw::Idle => {
                    if !self.benchmark && now < self.next_draw_us {
                        return Ok(());
                    }
                    let (sample, _sync_err) = self.current_sample(now);
                    if let Some(_sc) = self.auto_bench_scene {
                        if sample >= self.auto_bench_end_sample {
                            self.quitting = true;
                            return Ok(());
                        }
                    } else if !self.engine.loop_enabled && sample >= TOTAL_SAMPLES {
                        self.quitting = true;
                        return Ok(());
                    }

                    let prev_scene = self.engine.ctx.active_scene;
                    self.engine.prepare_at_sample(sample);
                    if prev_scene != Some(self.engine.current_ft.scene) {
                        self.panel_cleared = false;
                        self.row_valid = false;
                    }

                    let (vy, vh) = self.engine.current_ft.scene.viewport();
                    if !self.panel_cleared {
                        self.frame_y_start = 0;
                        self.frame_y_end = HEIGHT as u16;
                    } else {
                        self.frame_y_start = vy;
                        self.frame_y_end = vy + vh;
                    }
                    self.y = self.frame_y_start;
                    self.frame_sent_any = false;
                    self.frame_lines_sent = 0;
                    self.frame_lines_skipped = 0;
                    self.frame_start_us = now;
                    let target = self
                        .engine
                        .current_ft
                        .scene
                        .target_frame_us(self.performance);
                    self.next_draw_us = now + target;
                    self.phase = Draw::Line;
                }
                Draw::Line => {
                    let stride = WIDTH * 2;
                    let row = &mut self.packet[display::HEADER..display::HEADER + stride];
                    let row_arr: &mut [u8; WIDTH * 2] = row.try_into().map_err(|_| INVALID)?;
                    self.engine.render_scanline(self.y, row_arr);

                    // Non-fragmented partial update (Border Guard 4B rule):
                    // Only hash & skip unchanged contiguous leading rows before the first sent row,
                    // avoiding wasted hashing on the remaining active scanlines!
                    if !self.frame_sent_any {
                        let h = hash_row(row_arr);
                        if self.panel_cleared && self.row_valid && self.row_hash[self.y as usize] == h {
                            self.frame_lines_skipped += 1;
                            self.y += 1;
                            if self.y >= self.frame_y_end {
                                self.phase = Draw::Present;
                            }
                            continue;
                        }
                        self.row_hash[self.y as usize] = h;
                    }

                    self.frame_sent_any = true;
                    self.frame_lines_sent += 1;
                    let rect = display::Rect {
                        x: 0,
                        y: self.y,
                        width: WIDTH as u16,
                        height: 1,
                    };
                    self.packet[..display::HEADER].copy_from_slice(&display::header(
                        display::TRANSFER,
                        display::Format::Rgb565 as u8,
                        self.display,
                        0,
                        rect,
                        stride as u32,
                    ));
                    let ticket = word(&host.display(&self.packet[..display::HEADER + stride])?, 4);
                    self.phase = Draw::Transfer(ticket);
                }
                Draw::Transfer(_) => return Err(IO),
                Draw::Present => {
                    let bounds = if !self.panel_cleared {
                        PANEL
                    } else {
                        display::Rect {
                            x: 0,
                            y: self.frame_y_start,
                            width: WIDTH as u16,
                            height: self.frame_y_end.saturating_sub(self.frame_y_start).max(1),
                        }
                    };
                    let ticket = word(
                        &host.display(&display::header(
                            display::PRESENT,
                            0,
                            self.display,
                            0,
                            bounds,
                            0,
                        ))?,
                        4,
                    );
                    self.phase = Draw::Fence(ticket);
                    return Ok(());
                }
                Draw::Fence(ticket) => {
                    if self.poll_display(host, display::Kind::Present, ticket)? {
                        if !self.first_present_done {
                            self.engine.telemetry.startup_us = now.saturating_sub(self.started_us);
                            self.first_present_done = true;
                        } else {
                            let elapsed = now.saturating_sub(self.last_present_us) as u32;
                            let target = self
                                .engine
                                .current_ft
                                .scene
                                .target_frame_us(self.performance)
                                as u32;
                            let (_, sync_err) = self.current_sample(now);
                            let idx = self.engine.current_ft.scene.index();
                            self.engine.telemetry.scenes[idx].record(
                                elapsed,
                                target,
                                sync_err,
                                self.frame_lines_sent,
                                self.frame_lines_skipped,
                            );
                        }
                        self.last_present_us = now;
                        self.row_valid = true;
                        self.panel_cleared = true;
                        self.phase = Draw::Idle;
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
            self.display,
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
        if !self.started {
            self.start(host)?;
            return Ok(CONTINUE);
        }
        if self.quitting {
            if self.display != 0 {
                self.release_io(host);
                return Ok(CONTINUE);
            }
            return Ok(0);
        }
        let now = host.now()?;
        self.read_input(host, now)?;
        if self.quitting {
            self.release_io(host);
            return Ok(CONTINUE);
        }
        if now >= self.next_audio_us {
            self.audio_turn(host)?;
            self.next_audio_us = now + 2_000;
        }
        self.draw(host, now)?;
        Ok(CONTINUE)
    }

    fn release_io(&mut self, host: &Host<'_>) {
        if self.audio != 0 {
            if let Ok(reply) = host.audio(&audio::header(audio::STATUS, self.audio, 0, 0)) {
                self.engine.telemetry.audio_underruns = audio::Status::decode(&reply).underruns;
            }
            let _ = host.audio(&audio::header(audio::RELEASE, self.audio, 0, 0));
            self.audio = 0;
        }
        self.log_telemetry(host);
        if self.display != 0 {
            let _ = host.display(&display::header(
                display::STOP,
                0,
                self.display,
                0,
                EMPTY_RECT,
                0,
            ));
            self.display = 0;
        }
        if let Some(focus) = self.focus.take() {
            let _ = host.input().release(focus);
        }
    }

    fn log_telemetry(&self, host: &Host<'_>) {
        let mut line = LogBuf::new();
        line.push(overdrive::a4!(b"OVERDRIVE startup_us="));
        line.push_u64(self.engine.telemetry.startup_us);
        line.push(overdrive::a4!(b" audio_underruns="));
        line.push_u32(self.engine.telemetry.audio_underruns);
        line.push(overdrive::a4!(b"\r\n"));
        host.log(line.as_bytes());
        for sc in SceneId::ALL {
            let st = &self.engine.telemetry.scenes[sc.index()];
            if st.frames == 0 {
                continue;
            }
            line.len = 0;
            let avg = st.avg_fps_x100();
            let low1 = st.low1_fps_x100();
            line.push(overdrive::a4!(b"SCENE "));
            line.push(sc.name_bytes());
            line.push(overdrive::a4!(b" frames="));
            line.push_u32(st.frames);
            line.push(overdrive::a4!(b" avg="));
            line.push_u32(avg / 100);
            line.push_byte(b'.');
            line.push_u32_pad2(avg % 100);
            line.push(overdrive::a4!(b" low1="));
            line.push_u32(low1 / 100);
            line.push_byte(b'.');
            line.push_u32_pad2(low1 % 100);
            line.push(overdrive::a4!(b" p50="));
            line.push_u32(st.percentile_us(50));
            line.push(overdrive::a4!(b" p95="));
            line.push_u32(st.percentile_us(95));
            line.push(overdrive::a4!(b" p99="));
            line.push_u32(st.percentile_us(99));
            line.push(overdrive::a4!(b" max="));
            line.push_u32(st.max_us);
            line.push(overdrive::a4!(b" miss="));
            line.push_u32(st.deadlines_missed);
            line.push(overdrive::a4!(b" sync="));
            line.push_u32(st.max_sync_err_us);
            line.push(overdrive::a4!(b" sent="));
            line.push_u64(st.lines_sent);
            line.push(overdrive::a4!(b"\r\n"));
            host.log(line.as_bytes());
        }
    }
}

struct LogBuf {
    bytes: [u8; 240],
    len: usize,
}
impl LogBuf {
    const fn new() -> Self {
        Self {
            bytes: [0; 240],
            len: 0,
        }
    }
    fn as_bytes(&self) -> &[u8] {
        &self.bytes[..self.len]
    }
    fn push_byte(&mut self, b: u8) {
        if self.len < self.bytes.len() {
            self.bytes[self.len] = b;
            self.len += 1;
        }
    }
    fn push(&mut self, s: &[u8]) {
        for &b in s {
            self.push_byte(b);
        }
    }
    fn push_u32_pad2(&mut self, v: u32) {
        self.push_byte(b'0' + ((v / 10) % 10) as u8);
        self.push_byte(b'0' + (v % 10) as u8);
    }
    fn push_u32(&mut self, v: u32) {
        self.push_u64(v as u64);
    }
    fn push_u64(&mut self, mut v: u64) {
        let mut tmp = [0u8; 20];
        let mut n = 0usize;
        if v == 0 {
            self.push_byte(b'0');
            return;
        }
        while v > 0 && n < tmp.len() {
            tmp[n] = b'0' + (v % 10) as u8;
            v /= 10;
            n += 1;
        }
        while n > 0 {
            n -= 1;
            self.push_byte(tmp[n]);
        }
    }
}

static mut APP: App = App::new();

#[unsafe(no_mangle)]
#[unsafe(link_section = ".text.module_entry")]
pub unsafe extern "C" fn module_entry(api: *const Api, owner: u32, op: u32, argument: u32) -> i32 {
    let Some(api) = (unsafe { api.as_ref() }).filter(|api| api.compatible(0)) else {
        return INVALID;
    };
    let host = Host { api, owner };
    let app = unsafe { &mut *core::ptr::addr_of_mut!(APP) };
    match op {
        INIT => 0,
        STEP => {
            if !app.started {
                if let Err(e) = app.parse_arg(argument) {
                    return e;
                }
            }
            app.step(&host).unwrap_or_else(|err| {
                host.log(overdrive::a4!(b"OVERDRIVE: foreground I/O failed\r\n"));
                err
            })
        }
        STOP | DEINIT => {
            app.release_io(&host);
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
