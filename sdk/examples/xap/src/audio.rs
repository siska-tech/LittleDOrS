// SPDX-License-Identifier: Apache-2.0
#![no_std]
#![no_main]

use samples::audio::Audio;

littledors_kit::app!(Audio, Audio::new());
