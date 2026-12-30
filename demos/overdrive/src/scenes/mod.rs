//! Scene dispatcher and shared rendering context.
//! Each scene renders directly into a 320-pixel RGB565 scanline buffer using
//! fixed-point math and a shared 32 KiB scratch buffer (zero full framebuffer).

pub mod s01_awakening;
pub mod s02_chromatic;
pub mod s03_dimension;
pub mod s04_hyperspace;
pub mod s05_boing;
pub mod s06_terraform;
pub mod s07_overdrive;
pub mod s08_greetings;

use crate::math::scale_rgb565;
use crate::timeline::{FrameTime, SceneId};

pub const WIDTH: usize = 320;
pub const HEIGHT: usize = 320;
pub const SCRATCH_BYTES: usize = 32_768;

/// Shared state borrowed by whichever scene is currently active.
pub struct SceneCtx {
    pub active_scene: Option<SceneId>,
    pub palette: [u16; 256],
    /// Reused exclusively by the active scene (3D Z/frame strips, fire buffer,
    /// voxel heightmap, 64x64 procedural textures, starfield/particle tables).
    pub scratch: [u8; SCRATCH_BYTES],
}

impl SceneCtx {
    pub const fn new() -> Self {
        Self {
            active_scene: None,
            palette: [0; 256],
            scratch: [0; SCRATCH_BYTES],
        }
    }

    /// Prepare per-frame state (and initialize scene scratch on scene change).
    pub fn prepare_frame(&mut self, ft: &FrameTime) {
        let changed = self.active_scene != Some(ft.scene);
        if changed {
            self.active_scene = Some(ft.scene);
            self.scratch.fill(0);
            match ft.scene {
                SceneId::Awakening => s01_awakening::init(self),
                SceneId::Chromatic => s02_chromatic::init(self),
                SceneId::Dimension => s03_dimension::init(self),
                SceneId::Hyperspace => s04_hyperspace::init(self),
                SceneId::Boing => s05_boing::init(self),
                SceneId::Terraform => s06_terraform::init(self),
                SceneId::Overdrive => s07_overdrive::init(self),
                SceneId::Greetings => s08_greetings::init(self),
            }
        }
        match ft.scene {
            SceneId::Awakening => s01_awakening::prepare(self, ft),
            SceneId::Chromatic => s02_chromatic::prepare(self, ft),
            SceneId::Dimension => s03_dimension::prepare(self, ft),
            SceneId::Hyperspace => s04_hyperspace::prepare(self, ft),
            SceneId::Boing => s05_boing::prepare(self, ft),
            SceneId::Terraform => s06_terraform::prepare(self, ft),
            SceneId::Overdrive => s07_overdrive::prepare(self, ft),
            SceneId::Greetings => s08_greetings::prepare(self, ft),
        }
    }

    /// Render a single LCD scanline `y` (0..320) into `out_bytes` (little-endian RGB565).
    /// Writes directly via u16 chunks without redundant zero-fill when scene fills the full row.
    pub fn render_scanline(&self, ft: &FrameTime, y: u16, out_bytes: &mut [u8; WIDTH * 2]) {
        let (vy, vh) = ft.scene.viewport();
        if y < vy || y >= vy + vh {
            out_bytes.fill(0);
            return;
        }
        let mut pixels = [0u16; WIDTH];
        let ly = y - vy;
        if vh < 320 && (ly == 0 || ly + 1 == vh) {
            let border = scale_rgb565(0x3186, ft.fade);
            pixels.fill(border);
        } else {
            match ft.scene {
                SceneId::Awakening => s01_awakening::scanline(self, ft, ly, vh, &mut pixels),
                SceneId::Chromatic => s02_chromatic::scanline(self, ft, ly, vh, &mut pixels),
                SceneId::Dimension => s03_dimension::scanline(self, ft, ly, vh, &mut pixels),
                SceneId::Hyperspace => s04_hyperspace::scanline(self, ft, ly, vh, &mut pixels),
                SceneId::Boing => s05_boing::scanline(self, ft, ly, vh, &mut pixels),
                SceneId::Terraform => s06_terraform::scanline(self, ft, ly, vh, &mut pixels),
                SceneId::Overdrive => s07_overdrive::scanline(self, ft, ly, vh, &mut pixels),
                SceneId::Greetings => s08_greetings::scanline(self, ft, ly, vh, &mut pixels),
            }
            if ft.fade < 255 {
                let f = ft.fade;
                for p in pixels.iter_mut() {
                    *p = scale_rgb565(*p, f);
                }
            }
        }
        // Fast word-copy on little-endian ARM & x86_64
        let src = unsafe {
            core::slice::from_raw_parts(pixels.as_ptr() as *const u8, WIDTH * 2)
        };
        out_bytes.copy_from_slice(src);
    }
}
