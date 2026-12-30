// SPDX-License-Identifier: Apache-2.0
#![no_std]
#![no_main]

use samples::input::Input;

littledors_kit::app!(Input, Input::new());
