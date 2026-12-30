//! Per-scene performance telemetry with fixed-capacity frame-time histograms.
//! Computes avg FPS, min FPS, 1% low FPS, p50 / p95 / p99 / max frame time,
//! deadline misses, and audio sync error with zero heap allocation.

use crate::timeline::SCENE_COUNT;

/// 32 histogram buckets covering 0..128 ms in 4 ms steps (last bucket = >= 124 ms).
pub const HIST_BUCKETS: usize = 32;
pub const BUCKET_US: u32 = 4_000;

#[derive(Clone, Copy, Debug)]
pub struct SceneStats {
    pub frames: u32,
    pub total_us: u64,
    pub min_us: u32,
    pub max_us: u32,
    pub deadlines_missed: u32,
    pub max_sync_err_us: u32,
    pub lines_sent: u64,
    pub lines_skipped: u64,
    pub hist: [u32; HIST_BUCKETS],
}

impl SceneStats {
    pub const fn new() -> Self {
        Self {
            frames: 0,
            total_us: 0,
            min_us: 0,
            max_us: 0,
            deadlines_missed: 0,
            max_sync_err_us: 0,
            lines_sent: 0,
            lines_skipped: 0,
            hist: [0; HIST_BUCKETS],
        }
    }

    pub fn record(
        &mut self,
        frame_us: u32,
        target_us: u32,
        sync_err_us: u32,
        sent: u32,
        skipped: u32,
    ) {
        self.frames = self.frames.saturating_add(1);
        self.total_us = self.total_us.saturating_add(frame_us as u64);
        if self.frames == 1 || frame_us < self.min_us {
            self.min_us = frame_us;
        }
        if frame_us > self.max_us {
            self.max_us = frame_us;
        }
        if frame_us > target_us {
            self.deadlines_missed = self.deadlines_missed.saturating_add(1);
        }
        if sync_err_us > self.max_sync_err_us {
            self.max_sync_err_us = sync_err_us;
        }
        self.lines_sent = self.lines_sent.saturating_add(sent as u64);
        self.lines_skipped = self.lines_skipped.saturating_add(skipped as u64);
        let bucket = ((frame_us / BUCKET_US) as usize).min(HIST_BUCKETS - 1);
        self.hist[bucket] = self.hist[bucket].saturating_add(1);
    }

    /// Estimate percentile frame time in microseconds (e.g., pct = 50, 95, 99).
    pub fn percentile_us(&self, pct: u32) -> u32 {
        if self.frames == 0 {
            return 0;
        }
        let target = ((self.frames as u64 * pct as u64).div_ceil(100)).max(1) as u32;
        let mut acc = 0u32;
        for (i, &count) in self.hist.iter().enumerate() {
            acc += count;
            if acc >= target {
                let upper = ((i as u32 + 1) * BUCKET_US).min(self.max_us);
                return upper;
            }
        }
        self.max_us
    }

    /// Average FPS * 100 (fixed-point centi-FPS for no_std logging).
    pub fn avg_fps_x100(&self) -> u32 {
        if self.frames == 0 || self.total_us == 0 {
            return 0;
        }
        ((self.frames as u64 * 100_000_000) / self.total_us) as u32
    }

    /// Minimum FPS * 100 derived from max frame time.
    pub fn min_fps_x100(&self) -> u32 {
        if self.max_us == 0 {
            return 0;
        }
        (100_000_000u64 / self.max_us as u64) as u32
    }

    /// 1% Low FPS * 100 derived from p99 frame time.
    pub fn low1_fps_x100(&self) -> u32 {
        let p99 = self.percentile_us(99);
        if p99 == 0 {
            return 0;
        }
        (100_000_000u64 / p99 as u64) as u32
    }
}

pub struct Telemetry {
    pub scenes: [SceneStats; SCENE_COUNT],
    pub startup_us: u64,
    pub audio_underruns: u32,
}

impl Telemetry {
    pub const fn new() -> Self {
        Self {
            scenes: [SceneStats::new(); SCENE_COUNT],
            startup_us: 0,
            audio_underruns: 0,
        }
    }
}
