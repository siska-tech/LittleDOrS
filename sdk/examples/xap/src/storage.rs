// SPDX-License-Identifier: Apache-2.0
#![no_std]
#![no_main]

use samples::storage::Storage;

littledors_kit::app!(Storage, Storage::new());
