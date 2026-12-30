// SPDX-License-Identifier: Apache-2.0
#![no_std]
#![no_main]

use samples::drawing::Drawing;

littledors_kit::app!(Drawing, Drawing::new());
