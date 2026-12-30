//! A0 — Capability-Aware HMI Profile & Runtime Capability Negotiation.

use littledors_sdk::display::{Caps, Format};
use m5_power_svc::PowerState;

/// Convenience HMI classification derived from queried capabilities.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum HmiProfile {
    /// Headless / UART / USB CDC text console (80x25 or 40x16).
    H0Headless = 0,
    /// Small monochrome OLED (128x64 MONO1).
    H1Oled128x64 = 1,
    /// Reflective E-Paper logical profile (400-480 x 240-300 GRAY2/MONO1).
    H2Epaper = 2,
    /// Color LCD (PicoCalc 320x320 RGB565).
    H3aColorLcd = 3,
    /// FPGA Graphics (KAGURA-HD 640x360 INDEX4).
    H3bFpga = 4,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum DisplayTech {
    Headless = 0,
    Oled = 1,
    Epaper = 2,
    /// Reflective Memory LCD (e.g., Sharp LS027B7DH01) — distinct from E-Paper.
    MemoryLcd = 3,
    ColorLcd = 4,
    Fpga = 5,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum KeyboardClass {
    None = 0,
    /// 5-way D-pad + BACK + MENU (K1).
    Keypad5Way = 1,
    /// Full QWERTY + Fn + Arrows + F1-F10 + SYS (K2).
    Qwerty = 2,
    /// VT100/ANSI serial terminal (KT).
    Terminal = 3,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum AppForm {
    /// Runs across H0-H3b using adaptive 3-band layout.
    Universal = 0,
    /// Targets device-specific hardware capabilities (MEGADEMO, games, etc.).
    DeviceSpecialized = 1,
    /// Ships multiple layout/render variants chosen at runtime.
    MultiVariant = 2,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum FallbackPolicy {
    DegradeToText = 0,
    DegradeToMono1 = 1,
    StaticNoAnim = 2,
    Refuse = 3,
}

/// Bitflags for granular capability requirements.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CapFlags(pub u32);

impl CapFlags {
    pub const NONE: Self = Self(0);
    pub const DISPLAY: u32 = 1 << 0;
    pub const PARTIAL_REFRESH: u32 = 1 << 1;
    pub const COLOR: u32 = 1 << 2;
    pub const PALETTE: u32 = 1 << 3;
    pub const ANIMATION: u32 = 1 << 4;
    pub const KEYBOARD: u32 = 1 << 5;
    pub const POINTER: u32 = 1 << 6;
    pub const TOUCH: u32 = 1 << 7;
    pub const IME_JP: u32 = 1 << 8;
    pub const IME_VI: u32 = 1 << 9;
    pub const AUDIO_PCM: u32 = 1 << 10;
    pub const AUDIO_FM: u32 = 1 << 11;
    pub const PSRAM: u32 = 1 << 12;
    pub const NETWORK_WIFI: u32 = 1 << 13;
    pub const NETWORK_BLE: u32 = 1 << 14;
    pub const EPAPER_RETENTION: u32 = 1 << 15;

    pub const fn with(self, bit: u32) -> Self {
        Self(self.0 | bit)
    }

    pub const fn contains(self, bit: u32) -> bool {
        (self.0 & bit) != 0
    }

    pub const fn missing_from(self, available: Self) -> Self {
        Self(self.0 & !available.0)
    }
}

pub const IME_FLAG_DIRECT: u8 = 1 << 0;
pub const IME_FLAG_JP_SKK: u8 = 1 << 1;
pub const IME_FLAG_VI_TELEX: u8 = 1 << 2;

/// Full runtime HMI capability snapshot queried by GUI applications.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HmiCapabilities {
    pub width: u16,
    pub height: u16,
    pub cell_pixels: Option<(u16, u16)>,
    pub x_align: u8,
    pub format: Format,
    pub palette_entries: u16,
    pub tech: DisplayTech,
    pub partial_refresh: bool,
    pub supports_gray2_static: bool,
    pub supports_mono1_partial: bool,
    pub refresh_latency_ms: u16,
    pub retains_without_power: bool,
    pub animation_capable: bool,
    pub keyboard: KeyboardClass,
    pub pointer: bool,
    pub touch: bool,
    pub ime_engines: u8,
    pub audio_pcm: bool,
    pub audio_fm: bool,
    pub available_ram_bytes: u32,
    pub xap_slot_bytes: u32,
    pub psram_bytes: u32,
    pub network_wifi: bool,
    pub network_ble: bool,
    pub power_state: PowerState,
    pub battery_powered: bool,
}

impl HmiCapabilities {
    /// Construct capabilities from Display ABI `Caps` with conservative defaults.
    pub const fn from_display_caps(caps: Caps, tech: DisplayTech) -> Self {
        let palette_entries = match caps.format {
            Format::Index4 => 16,
            Format::Gray2 => 4,
            Format::Gray4 => 16,
            Format::Mono1 => 2,
            Format::AsciiCell | Format::Rgb565 => 0,
        };
        let is_epd = matches!(tech, DisplayTech::Epaper);
        Self {
            width: caps.width,
            height: caps.height,
            cell_pixels: caps.cell_pixels,
            x_align: if is_epd { 8 } else { 1 },
            format: caps.format,
            palette_entries,
            tech,
            partial_refresh: caps.partial,
            supports_gray2_static: is_epd && matches!(caps.format, Format::Gray2),
            supports_mono1_partial: is_epd && caps.partial,
            refresh_latency_ms: match tech {
                DisplayTech::Headless => 5,
                DisplayTech::Oled => 16,
                DisplayTech::Epaper => 300,
                DisplayTech::MemoryLcd => 16,
                DisplayTech::ColorLcd => 33,
                DisplayTech::Fpga => 16,
            },
            retains_without_power: is_epd,
            animation_capable: matches!(
                tech,
                DisplayTech::Oled | DisplayTech::MemoryLcd | DisplayTech::ColorLcd | DisplayTech::Fpga
            ),
            keyboard: match tech {
                DisplayTech::Headless => KeyboardClass::Terminal,
                DisplayTech::Oled => KeyboardClass::Keypad5Way,
                _ => KeyboardClass::Qwerty,
            },
            pointer: false,
            touch: false,
            ime_engines: IME_FLAG_DIRECT | IME_FLAG_JP_SKK | IME_FLAG_VI_TELEX,
            audio_pcm: false,
            audio_fm: false,
            available_ram_bytes: 24_576,
            xap_slot_bytes: 32_768,
            psram_bytes: 0,
            network_wifi: true,
            network_ble: true,
            power_state: PowerState::Active,
            battery_powered: is_epd,
        }
    }

    pub const fn h0_headless() -> Self {
        Self::from_display_caps(
            Caps {
                format: Format::AsciiCell,
                width: 80,
                height: 25,
                cell_pixels: Some((8, 16)),
                max_bytes: 640,
                partial: true,
            },
            DisplayTech::Headless,
        )
    }

    pub const fn h1_oled_128x64() -> Self {
        Self::from_display_caps(
            Caps {
                format: Format::Mono1,
                width: 128,
                height: 64,
                cell_pixels: None,
                max_bytes: 640,
                partial: true,
            },
            DisplayTech::Oled,
        )
    }

    pub const fn h2_epaper_480x240() -> Self {
        Self::from_display_caps(
            Caps {
                format: Format::Gray2,
                width: 480,
                height: 240,
                cell_pixels: None,
                max_bytes: 640,
                partial: true,
            },
            DisplayTech::Epaper,
        )
    }

    pub const fn h2_epaper_480x280_ssd1677() -> Self {
        Self::from_display_caps(
            Caps {
                format: Format::Gray2,
                width: 480,
                height: 280,
                cell_pixels: None,
                max_bytes: 640,
                partial: true,
            },
            DisplayTech::Epaper,
        )
    }

    pub const fn h2_epaper_400x300_ssd1683() -> Self {
        Self::from_display_caps(
            Caps {
                format: Format::Gray2,
                width: 400,
                height: 300,
                cell_pixels: None,
                max_bytes: 640,
                partial: true,
            },
            DisplayTech::Epaper,
        )
    }

    pub const fn h2_memory_lcd_400x240() -> Self {
        Self::from_display_caps(
            Caps {
                format: Format::Mono1,
                width: 400,
                height: 240,
                cell_pixels: None,
                max_bytes: 640,
                partial: true,
            },
            DisplayTech::MemoryLcd,
        )
    }

    pub const fn h3a_picocalc_320x320() -> Self {
        let mut c = Self::from_display_caps(
            Caps {
                format: Format::Rgb565,
                width: 320,
                height: 320,
                cell_pixels: None,
                max_bytes: 640,
                partial: true,
            },
            DisplayTech::ColorLcd,
        );
        c.audio_pcm = true;
        c
    }

    pub const fn h3b_kagura_hd_640x360() -> Self {
        let mut c = Self::from_display_caps(
            Caps {
                format: Format::Index4,
                width: 640,
                height: 360,
                cell_pixels: None,
                max_bytes: 640,
                partial: true,
            },
            DisplayTech::Fpga,
        );
        c.audio_pcm = true;
        c.audio_fm = true;
        c.available_ram_bytes = 65_536;
        c
    }

    /// Derive the primary HMI profile classification.
    pub const fn classify_profile(&self) -> HmiProfile {
        match self.tech {
            DisplayTech::Headless => HmiProfile::H0Headless,
            DisplayTech::Oled => HmiProfile::H1Oled128x64,
            DisplayTech::Epaper | DisplayTech::MemoryLcd => HmiProfile::H2Epaper,
            DisplayTech::ColorLcd => HmiProfile::H3aColorLcd,
            DisplayTech::Fpga => HmiProfile::H3bFpga,
        }
    }

    /// Export granular capability bitflags for requirement matching.
    pub const fn flags(&self) -> CapFlags {
        let mut f = CapFlags::NONE;
        if self.width > 0 && self.height > 0 {
            f = f.with(CapFlags::DISPLAY);
        }
        if self.partial_refresh {
            f = f.with(CapFlags::PARTIAL_REFRESH);
        }
        if matches!(self.format, Format::Rgb565 | Format::Index4) {
            f = f.with(CapFlags::COLOR);
        }
        if self.palette_entries > 0 {
            f = f.with(CapFlags::PALETTE);
        }
        if self.animation_capable {
            f = f.with(CapFlags::ANIMATION);
        }
        if !matches!(self.keyboard, KeyboardClass::None) {
            f = f.with(CapFlags::KEYBOARD);
        }
        if self.pointer {
            f = f.with(CapFlags::POINTER);
        }
        if self.touch {
            f = f.with(CapFlags::TOUCH);
        }
        if (self.ime_engines & IME_FLAG_JP_SKK) != 0 {
            f = f.with(CapFlags::IME_JP);
        }
        if (self.ime_engines & IME_FLAG_VI_TELEX) != 0 {
            f = f.with(CapFlags::IME_VI);
        }
        if self.audio_pcm {
            f = f.with(CapFlags::AUDIO_PCM);
        }
        if self.audio_fm {
            f = f.with(CapFlags::AUDIO_FM);
        }
        if self.psram_bytes > 0 {
            f = f.with(CapFlags::PSRAM);
        }
        if self.network_wifi {
            f = f.with(CapFlags::NETWORK_WIFI);
        }
        if self.network_ble {
            f = f.with(CapFlags::NETWORK_BLE);
        }
        if self.retains_without_power {
            f = f.with(CapFlags::EPAPER_RETENTION);
        }
        f
    }

    /// True if E-Paper static-hold / low-refresh UX constraints apply.
    pub const fn is_epaper_policy(&self) -> bool {
        matches!(self.tech, DisplayTech::Epaper)
    }
}

/// Application capability manifest (Universal, DeviceSpecialized, or MultiVariant).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AppRequirements {
    pub form: AppForm,
    pub min_width: u16,
    pub min_height: u16,
    pub min_ram_bytes: u32,
    pub required: CapFlags,
    pub optional: CapFlags,
    pub fallback: FallbackPolicy,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NegotiationResult {
    /// All required capabilities satisfied.
    Accepted {
        profile: HmiProfile,
        granted_optional: CapFlags,
    },
    /// Required capability missing, but fallback policy allows degraded execution.
    Degraded {
        profile: HmiProfile,
        policy: FallbackPolicy,
        missing: CapFlags,
    },
    /// Application cannot run on this target.
    Unsupported {
        missing: CapFlags,
        geometry_short: bool,
        ram_short: bool,
    },
}

impl AppRequirements {
    pub const fn universal_default() -> Self {
        Self {
            form: AppForm::Universal,
            min_width: 40,
            min_height: 16,
            min_ram_bytes: 4_096,
            required: CapFlags(CapFlags::DISPLAY | CapFlags::KEYBOARD),
            optional: CapFlags(
                CapFlags::COLOR
                    | CapFlags::PARTIAL_REFRESH
                    | CapFlags::IME_JP
                    | CapFlags::IME_VI
                    | CapFlags::NETWORK_WIFI
                    | CapFlags::NETWORK_BLE,
            ),
            fallback: FallbackPolicy::DegradeToText,
        }
    }

    pub const fn evaluate(&self, caps: &HmiCapabilities) -> NegotiationResult {
        let avail = caps.flags();
        let missing = self.required.missing_from(avail);
        let geometry_short = caps.width < self.min_width || caps.height < self.min_height;
        let ram_short = caps.available_ram_bytes < self.min_ram_bytes;
        let profile = caps.classify_profile();

        if missing.0 == 0 && !geometry_short && !ram_short {
            return NegotiationResult::Accepted {
                profile,
                granted_optional: CapFlags(self.optional.0 & avail.0),
            };
        }

        if ram_short || matches!(self.fallback, FallbackPolicy::Refuse) {
            return NegotiationResult::Unsupported {
                missing,
                geometry_short,
                ram_short,
            };
        }

        NegotiationResult::Degraded {
            profile,
            policy: self.fallback,
            missing,
        }
    }
}
