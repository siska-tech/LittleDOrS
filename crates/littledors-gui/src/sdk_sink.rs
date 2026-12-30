//! APP-1 additive extension: [`DisplaySink`] over the real SDK Display client.
//!
//! Phase 10-A's `gui-xap` used a stub sink (loader qualification only), and
//! Littwren builds its packets inline. This adapter lets any native XAP drive
//! the existing widget renderer and [`BandPresenter`](crate::render::BandPresenter)
//! through Display ABI 1.0 without touching the ABI: it only prefixes the
//! 24 B TRANSFER header that `display::header` already defines.
use crate::render::DisplaySink;
use littledors_sdk::display::{self, Caps, Fence, HEADER, Handle, MAX_TRANSFER, Outcome, Rect};
use littledors_sdk::font::render::Display;
use littledors_sdk::INVALID;

pub struct SdkDisplaySink<'a> {
    display: Display<'a>,
    caps: Caps,
    handle: Handle,
}

impl<'a> SdkDisplaySink<'a> {
    /// `caps` and `handle` come from an earlier QUERY/ACQUIRE by this owner.
    pub const fn new(display: Display<'a>, caps: Caps, handle: Handle) -> Self {
        Self { display, caps, handle }
    }
}

impl DisplaySink for SdkDisplaySink<'_> {
    fn caps(&self) -> Caps {
        self.caps
    }

    fn handle(&self) -> Handle {
        self.handle
    }

    fn transfer(&mut self, rect: Rect, stride: u32, payload: &[u8]) -> Result<Fence, i32> {
        if payload.len() > MAX_TRANSFER {
            return Err(INVALID);
        }
        let mut packet = [0u8; HEADER + MAX_TRANSFER];
        packet[..HEADER].copy_from_slice(&display::header(
            display::TRANSFER,
            self.caps.format as u8,
            self.handle.generation,
            0,
            rect,
            stride,
        ));
        let end = HEADER + payload.len();
        packet[HEADER..end].copy_from_slice(payload);
        self.display.transfer(self.handle, &packet[..end])
    }

    fn present(&mut self, rect: Rect) -> Result<Fence, i32> {
        self.display.present(self.handle, rect)
    }

    fn header_room(&self) -> usize {
        HEADER
    }

    /// The same request bytes as `transfer`, built around a band the
    /// presenter rendered at `packet[HEADER..]`: no stack packet, no copy.
    fn transfer_in_place(&mut self, rect: Rect, stride: u32, packet: &mut [u8]) -> Result<Fence, i32> {
        if packet.len() < HEADER || packet.len() - HEADER > MAX_TRANSFER {
            return Err(INVALID);
        }
        packet[..HEADER].copy_from_slice(&display::header(
            display::TRANSFER,
            self.caps.format as u8,
            self.handle.generation,
            0,
            rect,
            stride,
        ));
        self.display.transfer(self.handle, packet)
    }

    fn poll(&mut self, fence: Fence) -> Result<Option<Outcome>, i32> {
        self.display.poll(fence)
    }

    fn cancel(&mut self, fence: Fence) -> Result<(), i32> {
        self.display.cancel(fence)
    }

    fn stop(&mut self) -> Result<(), i32> {
        self.display.stop(self.handle)
    }
}
