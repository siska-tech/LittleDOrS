//! Project OVERDRIVE — LittleDOʳS Megademo Core Library (`no_std`, `no_alloc`).
//!
//! Shared identically between `OVERDRIVE.XAP` (PicoCalc RP2350) and the Windows
//! Host Runner so host verification matches hardware pixel-for-pixel.

#![no_std]

pub mod font;
pub mod math;
pub mod music;
pub mod palette;
pub mod scenes;
pub mod telemetry;
pub mod timeline;

use music::Synth;
use scenes::{SceneCtx, WIDTH};
use telemetry::Telemetry;
use timeline::{FrameTime, SCENE_START_SAMPLES, SceneId, TOTAL_SAMPLES};

/// Top-level demo engine holding scene context, audio synthesizer, and telemetry.
pub struct DemoEngine {
    pub ctx: SceneCtx,
    pub synth: Synth,
    pub telemetry: Telemetry,
    pub current_ft: FrameTime,
    pub loop_enabled: bool,
    pub single_scene: Option<SceneId>,
}

impl DemoEngine {
    pub const fn new() -> Self {
        Self {
            ctx: SceneCtx::new(),
            synth: Synth::new(),
            telemetry: Telemetry::new(),
            current_ft: FrameTime {
                global_sample: 0,
                scene: SceneId::Awakening,
                scene_sample: 0,
                scene_ms: 0,
                scene_progress: 0,
                row: 0,
                scene_row: 0,
                row_frac: 0,
                beat: 0,
                beat_frac: 0,
                scene_bar: 0,
                fade: 0,
                kick_env: 0,
                snare_env: 0,
                lead_env: 0,
            },
            loop_enabled: false,
            single_scene: None,
        }
    }

    pub fn seek_scene(&mut self, scene: SceneId) {
        let start = SCENE_START_SAMPLES[scene.index()];
        self.synth.seek_sample(start);
        self.prepare_at_sample(start);
    }

    pub fn seek_ms(&mut self, ms: u32) {
        let sample = ((ms as u64 * timeline::AUDIO_RATE as u64) / 1000) as u32 % TOTAL_SAMPLES;
        self.synth.seek_sample(sample);
        self.prepare_at_sample(sample);
    }

    pub fn prepare_at_sample(&mut self, global_sample: u32) {
        let s = if let Some(sc) = self.single_scene {
            let start = SCENE_START_SAMPLES[sc.index()];
            let dur = sc.duration_samples();
            start + (global_sample.saturating_sub(start) % dur)
        } else {
            global_sample % TOTAL_SAMPLES
        };
        let ft = FrameTime::from_sample(
            s,
            self.synth.kick_env,
            self.synth.snare_env,
            self.synth.lead_env,
        );
        self.current_ft = ft;
        self.ctx.prepare_frame(&ft);
    }

    #[inline]
    pub fn render_scanline(&self, y: u16, out_bytes: &mut [u8; WIDTH * 2]) {
        self.ctx.render_scanline(&self.current_ft, y, out_bytes);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timeline_totals_217_5_seconds() {
        assert_eq!(TOTAL_SAMPLES, 3_480_000);
        assert_eq!(timeline::TOTAL_MS, 217_500);
    }

    #[test]
    fn sin_cos_lut_bounds() {
        assert_eq!(math::sin256(0), 0);
        assert_eq!(math::sin256(64), 16384);
        assert_eq!(math::sin256(128), 0);
        assert_eq!(math::sin256(192), -16384);
        assert_eq!(math::cos256(0), 16384);
    }

    #[test]
    fn synth_renders_nonzero_pcm() {
        let mut s = Synth::new();
        let mut buf = [0u8; 512];
        s.render_pcm_bytes(&mut buf);
        assert!(buf.iter().any(|&b| b != 0));
    }
}
