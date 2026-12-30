#![no_std]

#[cfg(test)]
extern crate std;

pub mod audio;
pub mod backdrop;
mod backdrop_data;
mod boss;
mod game;
pub mod particle;
mod player;
pub mod render;
mod save;
mod sprite;
pub mod stage;
mod typography;
pub mod water;

pub use game::{DOWN, ESC, FIRE, Game, Input, LEFT, PAUSE, RIGHT, SPECIAL, SWITCH, Screen, UP};
pub use save::Save;

pub const WIDTH: usize = 320;
pub const FIELD: usize = 176;
pub const HEIGHT: usize = FIELD + 24;
pub const HZ: u32 = 30;

pub const PANEL_HEIGHT: usize = 320;
pub const PANEL_TOP: usize = (PANEL_HEIGHT - HEIGHT) / 2;
