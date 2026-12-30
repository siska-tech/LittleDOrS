// SPDX-License-Identifier: Apache-2.0
//! One module for each sample. They know nothing about the device, so the
//! same code runs in the simulator (`../sim`) and as an application file
//! (`../xap`).
#![no_std]

pub mod audio;
pub mod drawing;
pub mod input;
pub mod stars;
pub mod storage;
pub mod template;
