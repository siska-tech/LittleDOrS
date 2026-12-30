//! Independent fixed-point 1D shallow-water dynamics for Stage 1 (Ocean Front).
//!
//! Model: Coupled discrete wave equation (Q8.8 fixed-point, 256 units = 1 px)
//! with 3-swell background interference, buoyancy/tilt sampling, ship wakes,
//! projectile/explosion impulse excitation, and foam decay.
//!
//! Provenance: 100% original OSS implementation from standard wave-equation
//! physics (semi-implicit Euler with CFL-safe Laplacian coupling and
//! deadzone-free rounding). Zero code copied from non-OSS projects.

use crate::WIDTH;
use crate::stage::triangle;

pub const COLS: usize = WIDTH / 4; // 80 columns (4 px per column)
pub const BASE_SURFACE: i16 = 151;
const SCALE: i32 = 256; // Q8.8 fixed-point (256 = 1 logical pixel)
const MAX_DISP: i32 = 16 * SCALE; // +/- 16 px physical displacement clamp
const MAX_VEL: i32 = 6 * SCALE;

/// Signed divide by `1 << shift` with round-to-nearest (avoids truncation bias).
#[inline]
const fn rshift_round(value: i32, shift: u32) -> i32 {
    let half = 1 << (shift - 1);
    if value >= 0 {
        (value + half) >> shift
    } else {
        -((-value + half) >> shift)
    }
}

#[derive(Clone, Copy)]
pub struct Water {
    /// Dynamic wave height perturbation in Q8.8 fixed-point (positive = downward).
    pub h: [i16; COLS],
    /// Vertical wave velocity in Q8.8 per tick.
    pub v: [i16; COLS],
    /// Surface whitecap/wake foam intensity (0..=255).
    pub foam: [u8; COLS],
    /// World-scroll accumulator for advecting dynamic waves with the camera.
    scroll_rem: i16,
}

impl Water {
    pub const fn new() -> Self {
        Self {
            h: [0; COLS],
            v: [0; COLS],
            foam: [0; COLS],
            scroll_rem: 0,
        }
    }

    pub fn reset(&mut self) {
        self.h = [0; COLS];
        self.v = [0; COLS];
        self.foam = [0; COLS];
        self.scroll_rem = 0;
    }

    /// Advect dynamic waves left as the camera scrolls right by `dx_px` pixels.
    pub fn advect(&mut self, dx_px: i16) {
        self.scroll_rem += dx_px;
        let shift = (self.scroll_rem / 4) as usize;
        if shift == 0 {
            return;
        }
        self.scroll_rem -= (shift as i16) * 4;
        if shift >= COLS {
            self.reset();
            return;
        }
        for i in 0..(COLS - shift) {
            self.h[i] = self.h[i + shift];
            self.v[i] = self.v[i + shift];
            self.foam[i] = self.foam[i + shift];
        }
        for i in (COLS - shift)..COLS {
            self.h[i] = 0;
            self.v[i] = 0;
            self.foam[i] = 0;
        }
    }

    /// Inject a localized vertical impulse (e.g. shot splash, ship sink, boss surge).
    /// Blasts (`|impulse_px| >= 3`) use a crater-and-rim kernel plus asymptotic soft
    /// saturation so continuous
    /// rapid explosions never saturate into a flat slab or diverge.
    pub fn excite(&mut self, x_px: i16, radius_px: i16, impulse_px: i16, foam_add: u8) {
        let center = (x_px / 4).clamp(6, (COLS - 7) as i16) as i32;
        let r_cols = (radius_px / 4).clamp(1, 7) as i32;
        let is_blast = impulse_px.abs() >= 3;
        let reach = if is_blast { r_cols + 2 } else { r_cols };
        for i in (center - reach).max(6)..=(center + reach).min((COLS - 7) as i32) {
            let dist = (i - center).abs();
            let raw_dv = if is_blast && dist > r_cols {
                // Outward-rising annular rim around central blast crater
                let rim_w = reach + 1 - dist;
                -((i32::from(impulse_px) * SCALE * rim_w) >> 3)
            } else {
                let weight = r_cols + 1 - dist;
                (i32::from(impulse_px) * SCALE * weight) / (r_cols + 1)
            };
            let idx = i as usize;
            let cur = i32::from(self.v[idx]);
            // Asymptotic soft saturation when pushing in the same direction
            let dv = if cur * raw_dv > 0 {
                (raw_dv * (MAX_VEL - cur.abs()).max(0)) / MAX_VEL
            } else {
                raw_dv
            };
            self.v[idx] = (cur + dv).clamp(-MAX_VEL, MAX_VEL) as i16;
            if dist <= r_cols {
                let weight = r_cols + 1 - dist;
                let f_add = ((u32::from(foam_add) * weight as u32) / (r_cols + 1) as u32) as u8;
                self.foam[idx] = self.foam[idx].saturating_add(f_add);
            }
        }
    }

    /// Carve a trailing ship wake and subtle bow crest at screen `x_px`.
    pub fn wake(&mut self, x_px: i16, half_len_px: i16, strength: u8) {
        let stern = ((x_px + half_len_px) / 4).clamp(0, (COLS - 1) as i16) as usize;
        let bow = ((x_px - half_len_px) / 4).clamp(0, (COLS - 1) as i16) as usize;
        // Bow gently pushes crest up; stern churns foam & slight trough
        self.v[bow] = (i32::from(self.v[bow]) - i32::from(strength) * 2).clamp(-MAX_VEL, MAX_VEL) as i16;
        self.v[stern] = (i32::from(self.v[stern]) + i32::from(strength) * 2).clamp(-MAX_VEL, MAX_VEL) as i16;
        self.foam[bow] = self.foam[bow].saturating_add(strength.saturating_mul(2));
        self.foam[stern] = self.foam[stern].saturating_add(strength.saturating_mul(3));
        if stern + 1 < COLS {
            self.foam[stern + 1] = self.foam[stern + 1].saturating_add(strength.saturating_mul(2));
        }
    }

    /// Advance the 1D wave equation by one 30 Hz tick (2 CFL-safe substeps)
    /// with 6-column open-ocean absorbing sponge margins (zero edge reflection).
    pub fn step(&mut self) {
        self.h[0] = 0;
        self.v[0] = 0;
        self.h[COLS - 1] = 0;
        self.v[COLS - 1] = 0;

        for _ in 0..2 {
            let mut next_v = self.v;
            for i in 1..(COLS - 1) {
                let c = i32::from(self.h[i]);
                let left = i32::from(self.h[i - 1]);
                let right = i32::from(self.h[i + 1]);

                let laplacian = left + right - 2 * c;
                let tension = rshift_round(laplacian, 2); // c^2 = 0.25

                let mut restore = -rshift_round(c, 5);
                if c != 0 && restore == 0 {
                    restore = -c.signum();
                }

                let cur_v = i32::from(self.v[i]);
                let mut damp = -rshift_round(cur_v, 5);
                if cur_v != 0 && damp == 0 {
                    damp = -cur_v.signum();
                }

                let mut nv = cur_v + tension + restore + damp;
                // 6-column absorbing sponge boundaries
                if i < 6 || i >= COLS - 6 {
                    nv -= nv >> 3;
                }
                next_v[i] = nv.clamp(-MAX_VEL, MAX_VEL) as i16;
            }
            self.v = next_v;
            for i in 1..(COLS - 1) {
                let mut nh = i32::from(self.h[i]) + rshift_round(i32::from(self.v[i]), 1);
                if i < 6 || i >= COLS - 6 {
                    nh -= nh >> 4;
                }
                if nh.abs() <= 1 && self.v[i].abs() <= 1 {
                    nh = 0;
                    self.v[i] = 0;
                }
                self.h[i] = nh.clamp(-MAX_DISP, MAX_DISP) as i16;
            }
        }

        // Decay surface foam and generate natural whitecaps on steep wave crests
        for i in 0..COLS {
            let slope = if i > 0 && i + 1 < COLS {
                (i32::from(self.h[i + 1]) - i32::from(self.h[i - 1])).abs()
            } else {
                0
            };
            let decayed = self.foam[i].saturating_sub(6);
            let crest_foam = if slope > 280 { ((slope - 280) >> 3).min(90) as u8 } else { 0 };
            self.foam[i] = decayed.max(crest_foam);
        }
    }

    /// Multi-swell interfering ocean base profile (3 incommensurate waves).
    #[inline]
    pub fn swell_offset(world_x: i32, tick: u32) -> i16 {
        let t = tick as i32;
        let primary = triangle(world_x + t * 2, 96) / 14;
        let counter = triangle(world_x - t, 53) / 22;
        let chop = triangle(world_x * 2 + t * 3, 67) / 36;
        primary + counter + chop
    }

    /// Total water surface Y coordinate (logical pixels) at screen column `col`.
    #[inline]
    pub fn surface_at_col(&self, col: usize, world_x: i32, tick: u32) -> i16 {
        let idx = col.min(COLS - 1);
        let dyn_px = rshift_round(i32::from(self.h[idx]), 8) as i16;
        (BASE_SURFACE + Self::swell_offset(world_x, tick) + dyn_px).clamp(136, 168)
    }

    /// 3-point weighted `[1, 2, 1] / 4` hull buoyancy & tilt sampling
    /// (filters short chop while tracking swells & blast waves smoothly).
    pub fn buoyancy_and_tilt(&self, screen_x: i16, half_span: i16, scroll: i32, tick: u32) -> (i16, i16) {
        let lx = (screen_x - half_span).clamp(0, WIDTH as i16 - 1);
        let mx = screen_x.clamp(0, WIDTH as i16 - 1);
        let rx = (screen_x + half_span).clamp(0, WIDTH as i16 - 1);
        let y_l = self.surface_at_col((lx / 4) as usize, scroll + i32::from(lx), tick);
        let y_m = self.surface_at_col((mx / 4) as usize, scroll + i32::from(mx), tick);
        let y_r = self.surface_at_col((rx / 4) as usize, scroll + i32::from(rx), tick);
        let mid_y = (y_l + 2 * y_m + y_r) / 4;
        // Freeboard wash floor: hull never sinks more than 2 px below midship surface
        let safe_y = mid_y.min(y_m + 2);
        let tilt = (y_r - y_l).clamp(-4, 4);
        (safe_y, tilt)
    }

    /// Surface slope at column `col` (used for specular reflection & crest shading).
    #[inline]
    pub fn slope_at_col(&self, col: usize) -> i16 {
        let l = if col > 0 { self.h[col - 1] } else { self.h[0] };
        let r = if col + 1 < COLS { self.h[col + 1] } else { self.h[COLS - 1] };
        (r - l) / 32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restores_to_equilibrium_without_deadzone() {
        let mut w = Water::new();
        w.excite(160, 12, 4, 80);
        // Must displace noticeably right after excitation
        for _ in 0..4 {
            w.step();
        }
        let peak = w.h.iter().map(|&v| v.abs()).max().unwrap();
        assert!(peak >= 400, "wave should displace > 1.5 px, got {peak}");

        // Must settle smoothly back to still water (no stuck truncation deadzone)
        for _ in 0..260 {
            w.step();
        }
        let residual = w.h.iter().map(|&v| v.abs()).max().unwrap();
        assert!(residual <= 8, "residual hump too large (deadzone): {residual}");
    }

    #[test]
    fn wave_propagates_briskly_not_jelly() {
        let mut w = Water::new();
        w.excite(160, 6, 5, 100); // center col 40
        for _ in 0..14 {
            w.step();
        }
        // Wavefront should have propagated at least 8 columns (32 px) both left and right
        let left_energy: i32 = w.h[24..34].iter().map(|&v| i32::from(v).abs()).sum();
        let right_energy: i32 = w.h[46..56].iter().map(|&v| i32::from(v).abs()).sum();
        assert!(left_energy > 200, "left wavefront failed to propagate: {left_energy}");
        assert!(right_energy > 200, "right wavefront failed to propagate: {right_energy}");
    }

    #[test]
    fn multiple_waves_interfere_constructively() {
        let mut single = Water::new();
        single.excite(120, 8, 4, 0);
        let mut dual = Water::new();
        dual.excite(120, 8, 4, 0);
        dual.excite(200, 8, 4, 0);

        let mut max_single_center = 0i16;
        let mut max_dual_center = 0i16;
        for _ in 0..35 {
            single.step();
            dual.step();
            max_single_center = max_single_center.max(single.h[40].abs());
            max_dual_center = max_dual_center.max(dual.h[40].abs());
        }
        assert!(
            max_dual_center > max_single_center,
            "dual interference {max_dual_center} should exceed single {max_single_center}"
        );
    }

    #[test]
    fn buoyancy_and_tilt_respond_to_wave_slope() {
        let mut w = Water::new();
        // Depress right side of ship -> positive tilt (bow higher than stern)
        w.excite(180, 12, 5, 60);
        for _ in 0..3 {
            w.step();
        }
        let (_, tilt) = w.buoyancy_and_tilt(160, 20, 0, 0);
        assert!(tilt > 0, "expected positive tilt when right side depressed, got {tilt}");
    }

    #[test]
    fn boss_sinking_produces_large_surface_response() {
        let mut w = Water::new();
        for t in 0..12 {
            w.excite(245 + (t % 3 - 1) * 18, 22, 6, 180);
            w.step();
        }
        let peak = w.h.iter().map(|&v| v.abs()).max().unwrap();
        let max_foam = *w.foam.iter().max().unwrap();
        assert!(peak >= 1200, "boss sink wave too weak: {peak}");
        assert!(max_foam >= 120, "boss sink foam too weak: {max_foam}");
    }

    #[test]
    fn absorbing_boundaries_prevent_reflection() {
        let mut w = Water::new();
        // Excite near right edge (x = 280, col 70); sponge margin should absorb outward wave
        w.excite(280, 10, 5, 80);
        for _ in 0..35 {
            w.step();
        }
        assert_eq!(w.h[0], 0);
        assert_eq!(w.h[COLS - 1], 0);
        // Right sponge zone should be strongly attenuated (< 1.5 px)
        assert!(w.h[COLS - 2].abs() < 384, "sponge failed to absorb right edge: {}", w.h[COLS - 2]);
    }

    #[test]
    fn continuous_explosions_stay_bounded_and_settle() {
        let mut w = Water::new();
        for t in 0..180 {
            if t % 4 == 0 {
                w.excite(160 + ((t % 3) as i16 - 1) * 16, 18, 6, 180);
            }
            w.step();
            let max_h = w.h.iter().map(|&v| i32::from(v).abs()).max().unwrap();
            assert!(max_h <= MAX_DISP, "wave diverged: {max_h}");
        }
        for _ in 0..240 {
            w.step();
        }
        let residual = w.h.iter().map(|&v| v.abs()).max().unwrap();
        assert!(residual <= 8, "did not settle after continuous blasts: {residual}");
    }
}
