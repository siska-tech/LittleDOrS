// SPDX-License-Identifier: Apache-2.0
#![no_std]
#![no_main]

use samples::template::Game;

littledors_kit::app!(Game, Game::new());
