//! Exact 128 BPM sample-based master timeline for Project OVERDRIVE.
//!
//! At 16,000 Hz and 128 BPM:
//! - 1 sixteenth-note tracker row = 1,875 stereo frames (117.1875 ms)
//! - 1 beat (quarter note)        = 7,500 stereo frames (468.75 ms)
//! - 1 bar (4 beats = 16 rows)    = 30,000 stereo frames (1.875 s)
//! - 1 pattern (4 bars = 64 rows) = 120,000 stereo frames (7.500 s)

pub const AUDIO_RATE: u32 = 16_000;
pub const BPM: u32 = 128;
pub const SAMPLES_PER_ROW: u32 = 1_875;
pub const SAMPLES_PER_BEAT: u32 = 7_500;
pub const SAMPLES_PER_BAR: u32 = 30_000;
pub const SAMPLES_PER_PATTERN: u32 = 120_000;

pub const SCENE_COUNT: usize = 8;

#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SceneId {
    Awakening = 0,
    Chromatic = 1,
    Dimension = 2,
    Hyperspace = 3,
    Boing = 4,
    Terraform = 5,
    Overdrive = 6,
    Greetings = 7,
}

impl SceneId {
    pub const ALL: [SceneId; SCENE_COUNT] = [
        Self::Awakening,
        Self::Chromatic,
        Self::Dimension,
        Self::Hyperspace,
        Self::Boing,
        Self::Terraform,
        Self::Overdrive,
        Self::Greetings,
    ];

    pub const fn from_index(idx: usize) -> Self {
        Self::ALL[idx % SCENE_COUNT]
    }

    pub const fn index(self) -> usize {
        self as usize
    }

    pub fn name(self) -> &'static str {
        let bytes = self.name_bytes();
        // SAFETY: all scene names are pure ASCII.
        unsafe { core::str::from_utf8_unchecked(bytes) }
    }

    pub fn name_bytes(self) -> &'static [u8] {
        match self {
            Self::Awakening => crate::a4!(b"AWAKENING"),
            Self::Chromatic => crate::a4!(b"CHROMATIC"),
            Self::Dimension => crate::a4!(b"DIMENSION"),
            Self::Hyperspace => crate::a4!(b"HYPERSPACE"),
            Self::Boing => crate::a4!(b"BOING"),
            Self::Terraform => crate::a4!(b"TERRAFORM"),
            Self::Overdrive => crate::a4!(b"OVERDRIVE"),
            Self::Greetings => crate::a4!(b"GREETINGS"),
        }
    }

    /// Number of 4-bar patterns (each 7.5 s) for this scene.
    pub const fn patterns(self) -> u32 {
        match self {
            Self::Awakening => 3,  // 22.5 s
            Self::Chromatic => 3,  // 22.5 s
            Self::Dimension => 4,  // 30.0 s
            Self::Hyperspace => 4, // 30.0 s
            Self::Boing => 3,      // 22.5 s
            Self::Terraform => 4,  // 30.0 s
            Self::Overdrive => 4,  // 30.0 s
            Self::Greetings => 4,  // 30.0 s
        }
    }

    pub const fn duration_samples(self) -> u32 {
        self.patterns() * SAMPLES_PER_PATTERN
    }

    /// Active viewport `(y_start, height)` inside the 320x320 LCD.
    /// Contiguous band enables non-fragmented DMA streaming while framing scenes cinematically.
    pub const fn viewport(self) -> (u16, u16) {
        match self {
            Self::Awakening => (0, 320),
            Self::Chromatic => (48, 224),
            Self::Dimension => (40, 240),
            Self::Hyperspace => (60, 200),
            Self::Boing => (48, 224),
            Self::Terraform => (60, 200),
            Self::Overdrive => (60, 200),
            Self::Greetings => (0, 320),
        }
    }

    /// Target frame interval in microseconds for SAFE / PERFORMANCE profiles.
    pub const fn target_frame_us(self, performance: bool) -> u64 {
        if performance {
            match self {
                Self::Boing | Self::Greetings | Self::Awakening => 16_667, // 60 fps target
                _ => 22_222,                                               // ~45 fps / 30+ fps
            }
        } else {
            33_333 // 30 fps SAFE cap
        }
    }
}

/// Start sample of each scene in the full 217.5 s (3,480,000 samples) demo.
pub const SCENE_START_SAMPLES: [u32; SCENE_COUNT + 1] = {
    let mut s = [0u32; SCENE_COUNT + 1];
    let mut i = 0;
    while i < SCENE_COUNT {
        s[i + 1] = s[i] + SceneId::ALL[i].duration_samples();
        i += 1;
    }
    s
};

pub const TOTAL_SAMPLES: u32 = SCENE_START_SAMPLES[SCENE_COUNT]; // 3,480,000 = 217.5 s
pub const TOTAL_MS: u32 = (TOTAL_SAMPLES as u64 * 1000 / AUDIO_RATE as u64) as u32;

/// Musical and visual timing snapshot for a single rendered frame.
#[derive(Clone, Copy, Debug)]
pub struct FrameTime {
    /// Global sample position in the demo (0..TOTAL_SAMPLES).
    pub global_sample: u32,
    /// Active scene.
    pub scene: SceneId,
    /// Sample offset within the active scene.
    pub scene_sample: u32,
    /// Scene time in milliseconds.
    pub scene_ms: u32,
    /// Scene progress in 0..=65535.
    pub scene_progress: u16,
    /// Global 16th-note row (0..1856).
    pub row: u32,
    /// Local 16th-note row within current scene.
    pub scene_row: u32,
    /// Fractional progress within current 16th-note row (0..=255).
    pub row_frac: u8,
    /// Global beat index (quarter notes).
    pub beat: u32,
    /// Fractional progress within current beat (0..=255).
    pub beat_frac: u8,
    /// Local bar index within current scene.
    pub scene_bar: u32,
    /// Transition fade brightness (0..=255) for smooth intro/outro transitions.
    pub fade: u8,
    /// Real-time audio-reactive kick envelope (0..=255).
    pub kick_env: u8,
    /// Real-time audio-reactive snare envelope (0..=255).
    pub snare_env: u8,
    /// Real-time audio-reactive lead/melody energy (0..=255).
    pub lead_env: u8,
}

impl FrameTime {
    pub fn from_sample(
        global_sample: u32,
        kick_env: u8,
        snare_env: u8,
        lead_env: u8,
    ) -> Self {
        let clamped = global_sample % TOTAL_SAMPLES;
        let mut idx = 0usize;
        while idx + 1 < SCENE_COUNT && clamped >= SCENE_START_SAMPLES[idx + 1] {
            idx += 1;
        }
        let scene = SceneId::from_index(idx);
        let start = SCENE_START_SAMPLES[idx];
        let dur = scene.duration_samples();
        let scene_sample = clamped - start;
        let scene_ms = ((scene_sample as u64 * 1000) / AUDIO_RATE as u64) as u32;
        let scene_progress = ((scene_sample as u64 * 65535) / dur as u64) as u16;
        let row = clamped / SAMPLES_PER_ROW;
        let scene_row = scene_sample / SAMPLES_PER_ROW;
        let row_frac = (((scene_sample % SAMPLES_PER_ROW) * 256) / SAMPLES_PER_ROW) as u8;
        let beat = clamped / SAMPLES_PER_BEAT;
        let beat_frac = (((clamped % SAMPLES_PER_BEAT) * 256) / SAMPLES_PER_BEAT) as u8;
        let scene_bar = scene_sample / SAMPLES_PER_BAR;

        // Smooth 0.5 s (8,000 samples) fade-in and fade-out at scene boundaries
        const FADE_SAMPLES: u32 = 8_000;
        let fade_in = if scene_sample < FADE_SAMPLES {
            ((scene_sample * 255) / FADE_SAMPLES) as u8
        } else {
            255
        };
        let rem = dur.saturating_sub(scene_sample);
        let fade_out = if rem < FADE_SAMPLES {
            ((rem * 255) / FADE_SAMPLES) as u8
        } else {
            255
        };
        let fade = fade_in.min(fade_out);

        Self {
            global_sample: clamped,
            scene,
            scene_sample,
            scene_ms,
            scene_progress,
            row,
            scene_row,
            row_frac,
            beat,
            beat_frac,
            scene_bar,
            fade,
            kick_env,
            snare_env,
            lead_env,
        }
    }
}
