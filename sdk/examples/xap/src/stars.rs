// SPDX-License-Identifier: Apache-2.0
#![no_std]
#![no_main]

use samples::stars::Stars;

littledors_kit::app!(Stars, Stars::new());
