//! Littwren Narrow GUI Host Binding Contract.
//!
//! Security & safety invariants:
//! - Zero raw pointers exposed to the VM.
//! - Generational 32-bit `GuiHandle` (`index: u16`, `generation: u16`) rejects
//!   stale handles after widget destruction, GC sweep, or `STOP`.
//! - Power requests are routed strictly through `GuiPowerCoordinator` -> `POWER.XSV`.
//! - Safe across XIP Extent Lease revocation.

use crate::capability::HmiCapabilities;
use crate::font::FontProvider;
use crate::input::{EventKind, GuiEvent};
use crate::power::GuiPowerCoordinator;
use crate::render::{DirtyList, PixelBuffer, Rect};
use crate::widget::{WIDGET_NONE, WidgetKind, WidgetTemplate, WidgetTree};
use littledors_sdk::text;
use littledors_sdk::{BUSY, INVALID, NO_RESOURCE, UNSUPPORTED};
use m5_power_svc::PowerState;

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GuiHandle {
    pub index: u16,
    pub generation: u16,
}

impl GuiHandle {
    pub const INVALID: Self = Self {
        index: u16::MAX,
        generation: 0,
    };

    pub const fn to_u32(self) -> u32 {
        ((self.generation as u32) << 16) | (self.index as u32)
    }

    pub const fn from_u32(raw: u32) -> Self {
        Self {
            index: (raw & 0xFFFF) as u16,
            generation: (raw >> 16) as u16,
        }
    }
}

/// Identity supplied by the adapter that owns the foreground session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GuiOwner {
    pub slot: u32,
    pub generation: u32,
}

pub const EVENT_CAPACITY: usize = 16;
pub const EVENT_TEXT_BYTES: usize = text::TEXT_BYTES;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HostEvent {
    pub owner: GuiOwner,
    pub widget: Option<GuiHandle>,
    pub event: GuiEvent,
    text: [u8; EVENT_TEXT_BYTES],
    text_len: u8,
}

impl HostEvent {
    pub fn new(
        owner: GuiOwner,
        widget: Option<GuiHandle>,
        event: GuiEvent,
        text: &str,
    ) -> Result<Self, i32> {
        if text.len() > EVENT_TEXT_BYTES
            || !text.is_empty()
                && !matches!(
                    event.kind,
                    EventKind::TextInput | EventKind::ImePreedit | EventKind::ImeCommit
                )
        {
            return Err(INVALID);
        }
        let mut bytes = [0; EVENT_TEXT_BYTES];
        bytes[..text.len()].copy_from_slice(text.as_bytes());
        Ok(Self {
            owner,
            widget,
            event,
            text: bytes,
            text_len: text.len() as u8,
        })
    }

    pub fn text(&self) -> &str {
        core::str::from_utf8(&self.text[..usize::from(self.text_len)]).unwrap_or_default()
    }
}

/// A Phase 10-A Text ABI receiver bound to the widget that opened the FEP.
/// The authenticated producer owns the actual input/IME service session.
pub struct GuiIme {
    owner: GuiOwner,
    widget: GuiHandle,
    focus_epoch: u32,
    session: text::Session,
    receiver: text::Receiver,
}

impl GuiIme {
    pub fn new<const N: usize>(
        host: &LittwrenGuiHost<N>,
        owner: GuiOwner,
        session: text::Session,
    ) -> Result<Self, i32> {
        host.check_owner(owner)?;
        if host.caps.ime_engines == 0 {
            return Err(UNSUPPORTED);
        }
        let widget = host.focused().ok_or(INVALID)?;
        if host.focus_epoch == u32::MAX
            || session.focus == 0
            || session.id == 0
            || session.generation == 0
        {
            return Err(INVALID);
        }
        Ok(Self {
            owner,
            widget,
            focus_epoch: host.focus_epoch,
            session,
            receiver: text::Receiver::new(session),
        })
    }

    /// Delivery and ACK are atomic with respect to queue capacity. A caller can
    /// retry the final fragment after draining; a retired focus returns Stale.
    pub fn push<const N: usize>(
        &mut self,
        host: &mut LittwrenGuiHost<N>,
        session: text::Session,
        frame: &[u8],
    ) -> Result<text::Receive, text::Error> {
        if host.check_owner(self.owner).is_err()
            || host.focus_epoch != self.focus_epoch
            || host.focused() != Some(self.widget)
            || session != self.session
        {
            return Err(text::Error::Stale);
        }
        self.receiver
            .push_with(session, frame, |kind, value, caret| {
                let kind = match kind {
                    text::Kind::Commit => EventKind::ImeCommit,
                    text::Kind::Preedit => EventKind::ImePreedit,
                    text::Kind::Cancel => EventKind::ImeCancel,
                };
                let event = HostEvent::new(
                    self.owner,
                    Some(self.widget),
                    GuiEvent {
                        kind,
                        code: caret as u16,
                        ..GuiEvent::NONE
                    },
                    value,
                )
                .map_err(|_| text::Error::Invalid)?;
                host.enqueue(event).map_err(|err| {
                    if err == BUSY {
                        text::Error::Capacity
                    } else {
                        text::Error::Invalid
                    }
                })
            })
    }
}

/// Read-only network summary exposed to Littwren scripts (respects PLAINTEXT test-only flag).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NetStatusSummary {
    pub wifi_up: bool,
    pub ble_connected: bool,
    pub mqtt_connected: bool,
    pub mqtt_plaintext_test_only: bool,
    pub ipv4: [u8; 4],
}

#[derive(Clone, Copy, Debug)]
struct HandleSlot {
    generation: u16,
    in_use: bool,
    widget_idx: u8,
}

impl HandleSlot {
    const EMPTY: Self = Self {
        generation: 1,
        in_use: false,
        widget_idx: 0,
    };

    fn release(&mut self) {
        self.in_use = false;
        self.generation = self.generation.checked_add(1).unwrap_or(0);
    }
}

/// Narrow, capability-gated GUI Host for Littwren scripts.
pub struct LittwrenGuiHost<const MAX_WIDGETS: usize> {
    slots: [HandleSlot; MAX_WIDGETS],
    tree: WidgetTree<MAX_WIDGETS>,
    dirty: DirtyList<8>,
    caps: HmiCapabilities,
    power: GuiPowerCoordinator,
    xip_extent_leased: bool,
    present_requests: u32,
    owner: GuiOwner,
    events: [Option<HostEvent>; EVENT_CAPACITY],
    event_count: usize,
    focus_epoch: u32,
}

impl<const MAX_WIDGETS: usize> LittwrenGuiHost<MAX_WIDGETS> {
    pub const fn new(caps: HmiCapabilities) -> Self {
        Self::for_owner(
            caps,
            GuiOwner {
                slot: 0,
                generation: 1,
            },
        )
    }

    pub const fn for_owner(caps: HmiCapabilities, owner: GuiOwner) -> Self {
        let epaper = caps.is_epaper_policy();
        Self {
            slots: [HandleSlot::EMPTY; MAX_WIDGETS],
            tree: WidgetTree::new(epaper, !epaper),
            dirty: DirtyList::new(caps.width, caps.height, caps.x_align),
            caps,
            power: GuiPowerCoordinator::new(None, 30_000),
            xip_extent_leased: owner.generation != 0,
            present_requests: 0,
            owner,
            events: [None; EVENT_CAPACITY],
            event_count: 0,
            focus_epoch: 0,
        }
    }

    /// Opens the next foreground generation on an already retired host.
    pub fn begin_owner(&mut self, owner: GuiOwner) -> Result<(), i32> {
        if self.xip_extent_leased
            || owner.slot != self.owner.slot
            || owner.generation <= self.owner.generation
        {
            return Err(INVALID);
        }
        self.owner = owner;
        self.xip_extent_leased = true;
        self.present_requests = 0;
        Ok(())
    }

    /// Gate a binding call using the authenticated OS owner, before decoding
    /// the owner-local 32-bit handle. This borrow is scoped to one call.
    pub fn access(&mut self, caller: GuiOwner) -> Result<&mut Self, i32> {
        self.check_owner(caller)?;
        if self.caps.width == 0 || self.caps.height == 0 {
            return Err(UNSUPPORTED);
        }
        Ok(self)
    }

    fn check_owner(&self, caller: GuiOwner) -> Result<(), i32> {
        if !self.xip_extent_leased || caller != self.owner {
            return Err(INVALID);
        }
        Ok(())
    }

    pub const fn query_capabilities(&self) -> HmiCapabilities {
        self.caps
    }

    pub const fn present_requests(&self) -> u32 {
        self.present_requests
    }

    pub const fn power_state(&self) -> PowerState {
        self.power.recommended_power_state()
    }

    pub fn widget_create(
        &mut self,
        kind: WidgetKind,
        rect: Rect,
        text_id: u16,
    ) -> Result<GuiHandle, i32> {
        if !self.xip_extent_leased {
            return Err(INVALID);
        }
        let slot_idx = self
            .slots
            .iter()
            .take(usize::from(WIDGET_NONE))
            .position(|s| !s.in_use && s.generation != 0)
            .ok_or(NO_RESOURCE)?;
        let tpl = WidgetTemplate::new(slot_idx as u8, kind, rect, text_id);
        let previous_focus = self.tree.focused();
        let widx = self.tree.add(tpl)?;
        self.record_focus(previous_focus);
        let slot = &mut self.slots[slot_idx];
        slot.in_use = true;
        slot.widget_idx = widx as u8;
        self.dirty.push(rect);
        Ok(GuiHandle {
            index: slot_idx as u16,
            generation: slot.generation,
        })
    }

    pub fn validate(&self, handle: GuiHandle) -> Result<usize, i32> {
        let idx = handle.index as usize;
        let slot = self.slots.get(idx).ok_or(INVALID)?;
        if !self.xip_extent_leased
            || !slot.in_use
            || slot.generation != handle.generation
            || handle.generation == 0
        {
            return Err(INVALID);
        }
        Ok(slot.widget_idx as usize)
    }

    pub fn widget_destroy(&mut self, handle: GuiHandle) -> Result<(), i32> {
        let idx = self.validate(handle)?;
        let previous_focus = self.tree.focused();
        self.tree.remove(idx, &mut self.dirty)?;
        self.record_focus(previous_focus);
        self.slots[handle.index as usize].release();
        self.retain_events(|event| event.widget != Some(handle));
        Ok(())
    }

    pub fn set_value(&mut self, handle: GuiHandle, value: u16) -> Result<(), i32> {
        let widx = self.validate(handle)?;
        self.tree.set_value(widx, value, &mut self.dirty)
    }

    pub fn set_focus(&mut self, handle: GuiHandle) -> Result<(), i32> {
        let idx = self.validate(handle)?;
        let previous_focus = self.tree.focused();
        self.tree.set_focus(idx, &mut self.dirty)?;
        self.record_focus(previous_focus);
        Ok(())
    }

    pub fn clear_focus(&mut self) {
        let previous_focus = self.tree.focused();
        self.tree.clear_focus(&mut self.dirty);
        self.record_focus(previous_focus);
    }

    pub fn move_focus(&mut self, forward: bool) -> Option<GuiHandle> {
        let previous_focus = self.tree.focused();
        if forward {
            self.tree.focus_next(&mut self.dirty);
        } else {
            self.tree.focus_prev(&mut self.dirty);
        }
        self.record_focus(previous_focus);
        self.focused()
    }

    fn record_focus(&mut self, previous: u8) {
        if previous != self.tree.focused() {
            self.focus_epoch = self.focus_epoch.saturating_add(1);
            self.retain_events(|event| {
                event.event.kind != EventKind::ImePreedit
                    || event
                        .widget
                        .is_none_or(|widget| widget.index != u16::from(previous))
            });
        }
    }

    fn retain_events(&mut self, mut keep: impl FnMut(HostEvent) -> bool) {
        let mut retained = 0;
        for index in 0..self.event_count {
            let event = self.events[index].take();
            if event.is_some_and(&mut keep) {
                self.events[retained] = event;
                retained += 1;
            }
        }
        self.event_count = retained;
    }

    pub fn focused(&self) -> Option<GuiHandle> {
        let index = self.tree.focused();
        let slot = self.slots.get(usize::from(index))?;
        slot.in_use.then_some(GuiHandle {
            index: u16::from(index),
            generation: slot.generation,
        })
    }

    /// Backpressure leaves the queued prefix intact. The producer retains an
    /// unaccepted edge or commit and retries it after the consumer drains.
    pub fn enqueue(&mut self, event: HostEvent) -> Result<(), i32> {
        self.check_owner(event.owner)?;
        match event.event.kind {
            EventKind::PointerMove | EventKind::PointerDown | EventKind::PointerUp
                if !self.caps.pointer =>
            {
                return Err(UNSUPPORTED);
            }
            EventKind::TouchDown | EventKind::TouchUp if !self.caps.touch => {
                return Err(UNSUPPORTED);
            }
            _ => {}
        }
        if let Some(handle) = event.widget {
            self.validate(handle)?;
        }
        if let Some(last) = self
            .event_count
            .checked_sub(1)
            .and_then(|idx| self.events[idx].as_mut())
            && event.event.kind == EventKind::PointerMove
            && last.event.kind == EventKind::PointerMove
            && event.widget == last.widget
            && event.event.modifiers == last.event.modifiers
            && event.event.code == last.event.code
        {
            *last = event;
            return Ok(());
        }
        let slot = self.events.get_mut(self.event_count).ok_or(BUSY)?;
        *slot = Some(event);
        self.event_count += 1;
        Ok(())
    }

    pub fn poll_event(&mut self, caller: GuiOwner) -> Result<Option<HostEvent>, i32> {
        self.check_owner(caller)?;
        if self.event_count == 0 {
            return Ok(None);
        }
        let event = self.events[0].take();
        self.events.copy_within(1..self.event_count, 0);
        self.event_count -= 1;
        self.events[self.event_count] = None;
        Ok(event)
    }

    pub fn push_event(&mut self, ev: GuiEvent) -> Option<u8> {
        if !self.xip_extent_leased {
            return None;
        }
        let previous_focus = self.tree.focused();
        let activated = self.tree.handle_event(ev, &mut self.dirty);
        self.record_focus(previous_focus);
        activated
    }

    pub fn dirty_rects(&self) -> &[Rect] {
        self.dirty.as_slice()
    }

    /// Render the live tree into a caller-owned display band. Asset resolution
    /// stays in the adapter, and the VM never receives a framebuffer pointer.
    pub fn render_band<'a>(
        &self,
        pixels: &mut PixelBuffer<'_>,
        band: Rect,
        font: &impl FontProvider,
        text_for: impl FnMut(u16) -> &'a str,
        graph_samples: &[u8],
    ) -> Result<(), i32> {
        if !self.xip_extent_leased {
            return Err(INVALID);
        }
        self.tree
            .render_band(pixels, band, font, text_for, graph_samples);
        Ok(())
    }

    pub fn present(&mut self, now_us: u64) -> Result<usize, i32> {
        if !self.xip_extent_leased {
            return Err(INVALID);
        }
        let count = self.dirty.len();
        if self.power.should_redraw(count > 0, now_us) {
            self.dirty.clear();
            self.present_requests = self.present_requests.saturating_add(1);
            self.power.complete_update_enter_idle(now_us);
        }
        Ok(count)
    }

    pub fn power_request_idle(&mut self, now_us: u64) -> PowerState {
        self.power.complete_update_enter_idle(now_us);
        self.power.recommended_power_state()
    }

    /// Invoked on `STOP`, VM termination, or XIP Extent Lease revocation.
    /// Invalidates every outstanding handle so stale references always fail cleanly.
    pub fn on_stop_or_lease_revoke(&mut self) {
        for slot in &mut self.slots {
            if slot.in_use {
                slot.release();
            }
        }
        self.tree.clear();
        self.dirty.clear();
        self.events.fill(None);
        self.event_count = 0;
        self.xip_extent_leased = false;
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use crate::capability::{DisplayTech, KeyboardClass};

    fn host<const N: usize>() -> LittwrenGuiHost<N> {
        let mut caps = HmiCapabilities::from_display_caps(
            littledors_sdk::display::Caps {
                width: 128,
                height: 64,
                format: littledors_sdk::display::Format::Rgb565,
                cell_pixels: None,
                max_bytes: 128,
                partial: true,
            },
            DisplayTech::ColorLcd,
        );
        caps.keyboard = KeyboardClass::Qwerty;
        caps.pointer = true;
        LittwrenGuiHost::for_owner(
            caps,
            GuiOwner {
                slot: 7,
                generation: 1,
            },
        )
    }

    #[test]
    fn focus_destroy_reuse_and_retirement() {
        let mut host = host::<3>();
        let bounds = Rect::new(0, 0, 30, 15);
        let first = host.widget_create(WidgetKind::Button, bounds, 0).unwrap();
        let second = host.widget_create(WidgetKind::Button, bounds, 0).unwrap();
        let label = host.widget_create(WidgetKind::Label, bounds, 0).unwrap();
        host.set_focus(second).unwrap();
        assert_eq!(host.focused(), Some(second));
        assert_eq!(host.set_focus(label), Err(INVALID));
        assert_eq!(host.move_focus(true), Some(first));
        assert_eq!(host.move_focus(false), Some(second));
        host.clear_focus();
        assert_eq!(host.focused(), None);
        assert_eq!(host.move_focus(true), Some(first));
        host.widget_destroy(first).unwrap();
        assert_eq!(host.focused(), None);
        assert_eq!(
            host.push_event(GuiEvent::pointer_down(1, 1, 1)),
            Some(second.index as u8)
        );
        let mut stale = first;
        for _ in 0..128 {
            let next = host.widget_create(WidgetKind::Button, bounds, 0).unwrap();
            assert_eq!(next.index, stale.index);
            assert_eq!(host.set_focus(stale), Err(INVALID));
            host.set_focus(next).unwrap();
            host.widget_destroy(next).unwrap();
            stale = next;
        }
        host.slots[first.index as usize].generation = u16::MAX;
        let last = host.widget_create(WidgetKind::Button, bounds, 0).unwrap();
        host.widget_destroy(last).unwrap();
        assert_eq!(
            host.widget_create(WidgetKind::Button, bounds, 0),
            Err(NO_RESOURCE)
        );
        assert_eq!(host.validate(last), Err(INVALID));
        host.on_stop_or_lease_revoke();
        assert!(host.tree.is_empty());
        let old_owner = host.owner;
        let next_owner = GuiOwner {
            generation: 2,
            ..old_owner
        };
        host.begin_owner(next_owner).unwrap();
        assert!(host.access(old_owner).is_err());
        assert_eq!(host.validate(second), Err(INVALID));
        assert!(host.access(next_owner).is_ok());
    }

    #[test]
    fn event_backpressure_order_and_owner() {
        let mut host = host::<2>();
        let owner = host.owner;
        let foreign = GuiOwner { slot: 2, ..owner };
        let handle = host
            .widget_create(WidgetKind::TextField, Rect::new(0, 0, 20, 12), 0)
            .unwrap();
        let event = |owner, widget, kind, code, text| {
            HostEvent::new(
                owner,
                widget,
                GuiEvent {
                    kind,
                    code,
                    ..GuiEvent::NONE
                },
                text,
            )
            .unwrap()
        };
        assert_eq!(
            host.enqueue(event(foreign, Some(handle), EventKind::Close, 0, "")),
            Err(INVALID)
        );
        for code in 0..EVENT_CAPACITY as u16 {
            host.enqueue(event(owner, None, EventKind::Timer, code, ""))
                .unwrap();
        }
        let commit = event(
            owner,
            Some(handle),
            EventKind::ImeCommit,
            0,
            "日本語 Tiếng Việt",
        );
        assert_eq!(host.enqueue(commit), Err(BUSY));
        assert_eq!(host.poll_event(owner).unwrap().unwrap().event.code, 0);
        host.enqueue(commit).unwrap();
        for code in 1..EVENT_CAPACITY as u16 {
            assert_eq!(host.poll_event(owner).unwrap().unwrap().event.code, code);
        }
        assert_eq!(
            host.poll_event(owner).unwrap().unwrap().text(),
            "日本語 Tiếng Việt"
        );
        let movement = event(owner, Some(handle), EventKind::PointerMove, 0, "");
        host.enqueue(movement).unwrap();
        host.enqueue(HostEvent {
            event: GuiEvent {
                x: 3,
                ..movement.event
            },
            ..movement
        })
        .unwrap();
        assert_eq!(host.poll_event(owner).unwrap().unwrap().event.x, 3);
        assert_eq!(host.poll_event(owner), Ok(None));
        host.enqueue(commit).unwrap();
        host.widget_destroy(handle).unwrap();
        assert_eq!(host.poll_event(owner), Ok(None));
        assert_eq!(host.enqueue(commit), Err(INVALID));
    }

    #[test]
    fn removing_parent_keeps_children_consistent() {
        use crate::widget::wflags;

        let mut tree = WidgetTree::<4>::new(false, false);
        let mut dirty = DirtyList::<4>::new(64, 64, 1);
        let bounds = Rect::new(0, 0, 12, 12);
        let root = WidgetTemplate::new(0, WidgetKind::Button, bounds, 0);
        let mut parent = WidgetTemplate::new(1, WidgetKind::Button, bounds, 0);
        let mut child = WidgetTemplate::new(2, WidgetKind::Button, bounds, 9);
        parent.parent = root.id;
        parent.flags &= !wflags::VISIBLE;
        child.parent = parent.id;
        let root_slot = tree.add(root).unwrap();
        let parent_slot = tree.add(parent).unwrap();
        let child_slot = tree.add(child).unwrap();
        assert_eq!(tree.set_focus(parent_slot, &mut dirty), Err(INVALID));
        assert_eq!(tree.focused(), root.id);
        tree.remove(parent_slot, &mut dirty).unwrap();
        assert!(tree.state(parent_slot).is_none());
        let removed = tree.remove(child_slot, &mut dirty).unwrap();
        assert_eq!(removed.parent, root.id);
        assert_eq!(removed.text_id, 9);
        assert!(tree.state(root_slot).is_some());
    }

    #[test]
    fn ime_commit_retries_final_fragment_without_duplication_and_drops_old_focus() {
        let mut host = host::<2>();
        let owner = host.owner;
        let bounds = Rect::new(0, 0, 20, 12);
        let field = host
            .widget_create(WidgetKind::TextField, bounds, 0)
            .unwrap();
        let other = host
            .widget_create(WidgetKind::TextField, bounds, 0)
            .unwrap();
        let session = text::Session {
            focus: 1,
            generation: 2,
            id: 3,
        };
        let mut ime = GuiIme::new(&host, owner, session).unwrap();
        let message = "日本語の入力と English, Tiếng Việt, 確定した長い文字列です。";
        let mut frame = [0; text::FRAME_BYTES];
        let mut offset = 0;
        loop {
            let n =
                text::encode_at_end(text::Kind::Commit, 1, 1, message, offset, &mut frame).unwrap();
            let fragment = text::Fragment::decode(&frame[..n]).unwrap();
            offset += fragment.payload.len() as u16;
            if usize::from(offset) == message.len() {
                let timer = HostEvent::new(
                    owner,
                    None,
                    GuiEvent {
                        kind: EventKind::Timer,
                        ..GuiEvent::NONE
                    },
                    "",
                )
                .unwrap();
                for _ in 0..EVENT_CAPACITY {
                    host.enqueue(timer).unwrap();
                }
                assert_eq!(
                    ime.push(&mut host, session, &frame[..n]),
                    Err(text::Error::Capacity)
                );
                assert_eq!(host.poll_event(owner), Ok(Some(timer)));
                assert_eq!(
                    ime.push(&mut host, session, &frame[..n]),
                    Ok(text::Receive::Ack(1))
                );
                assert_eq!(
                    ime.push(&mut host, session, &frame[..n]),
                    Ok(text::Receive::Ack(1))
                );
                break;
            }
            assert_eq!(
                ime.push(&mut host, session, &frame[..n]),
                Ok(text::Receive::More)
            );
        }
        for _ in 1..EVENT_CAPACITY {
            assert_eq!(
                host.poll_event(owner).unwrap().unwrap().event.kind,
                EventKind::Timer
            );
        }
        let commit = host.poll_event(owner).unwrap().unwrap();
        assert_eq!(commit.widget, Some(field));
        assert_eq!(commit.text(), message);
        assert_eq!(host.poll_event(owner), Ok(None));

        let len = text::encode_at_end(text::Kind::Preedit, 1, 2, "か", 0, &mut frame).unwrap();
        assert_eq!(
            ime.push(&mut host, session, &frame[..len]),
            Ok(text::Receive::Ack(2))
        );
        host.set_focus(other).unwrap();
        host.set_focus(field).unwrap();
        assert_eq!(host.poll_event(owner), Ok(None));
        assert_eq!(
            ime.push(&mut host, session, &frame[..len]),
            Err(text::Error::Stale)
        );
    }

    #[test]
    fn destroyed_widget_is_absent_from_the_next_render() {
        use crate::font::BuiltinFont;
        use littledors_sdk::display::Format;

        let mut host = host::<1>();
        let band = Rect::new(0, 0, 20, 12);
        let widget = host.widget_create(WidgetKind::Button, band, 0).unwrap();
        let mut buffer = [0; 480];
        let mut pixels = PixelBuffer::new(&mut buffer, Format::Rgb565, 20, 12).unwrap();
        host.render_band(&mut pixels, band, &BuiltinFont::H1_COMPACT_8, |_| "Go", &[])
            .unwrap();
        assert!(pixels.as_bytes().iter().any(|&byte| byte != 0));
        host.widget_destroy(widget).unwrap();
        assert_eq!(host.dirty_rects(), &[band]);
        host.render_band(
            &mut pixels,
            band,
            &BuiltinFont::H1_COMPACT_8,
            |_| panic!(),
            &[],
        )
        .unwrap();
        assert!(pixels.as_bytes().iter().all(|&byte| byte == 0));
    }

    #[test]
    fn report_fixed_storage() {
        std::eprintln!(
            "widget tree (16): {} B, host queue: {} B, host total: {} B",
            core::mem::size_of::<WidgetTree<16>>(),
            core::mem::size_of::<[Option<HostEvent>; EVENT_CAPACITY]>(),
            core::mem::size_of::<LittwrenGuiHost<16>>(),
        );
    }
}
