use littledors_usb::{
    hid::Protocol,
    input::{Event, Queue},
};
use littledors_xlink::{Direction, hd, hd_session as session, native::Decoder};

pub(super) struct Bridge {
    decoder: Decoder,
    last_rx: u64,
    status_at: u64,
    frame: [u8; session::FRAME_BYTES],
    peer: session::Peer,
    control: Option<(u8, session::Agreement)>,
    strict_only: bool,
    keys: [u8; 32],
    resnapshot: bool,
    disconnect_pending: bool,
    invalid_frame: bool,
    cursor: usize,
    length: usize,
    generation: Option<u32>,
    modifiers: u8,
    caps: bool,
    enabled: bool,
    delay: u16,
    period: u16,
    repeat: Option<(u8, u64)>,
}

impl Bridge {
    pub(super) const fn new() -> Self {
        Self {
            decoder: Decoder::new(Direction::ToXiao),
            last_rx: 0,
            status_at: 0,
            frame: [0; session::FRAME_BYTES],
            peer: session::Peer::new(),
            control: None,
            strict_only: false,
            keys: [0; 32],
            resnapshot: false,
            disconnect_pending: false,
            invalid_frame: false,
            cursor: 0,
            length: 0,
            generation: None,
            modifiers: 0,
            caps: false,
            enabled: true,
            delay: 500,
            period: 33,
            repeat: None,
        }
    }

    pub(super) fn step(
        &mut self,
        now: u64,
        queue: Option<&mut Queue>,
        read: impl FnMut(&mut u8) -> i32,
        write: impl FnMut(u8) -> bool,
    ) {
        // Strict sessions require a qualified source before target enablement.
        self.step_with_nonce(now, queue, read, write, || None);
    }

    pub(super) fn step_with_nonce(
        &mut self,
        now: u64,
        mut queue: Option<&mut Queue>,
        mut read: impl FnMut(&mut u8) -> i32,
        mut write: impl FnMut(u8) -> bool,
        mut fresh: impl FnMut() -> Option<session::Nonce>,
    ) {
        for _ in 0..32 {
            let mut byte = 0;
            match read(&mut byte) {
                1 => {}
                0 => break,
                _ => {
                    self.decoder.reset();
                    if self.peer.is_active() {
                        self.invalidate_data_frame();
                    }
                    self.peer = session::Peer::new();
                    self.control = None;
                    self.clear_keys();
                    if let Some(queue) = queue.as_deref_mut() {
                        queue.reset_stream();
                    }
                    if self.cursor == 0 {
                        self.length = 0;
                    }
                    break;
                }
            }
            if now - self.last_rx > 100 {
                self.decoder.reset();
            }
            self.last_rx = now;
            if let Ok(Some(record)) = self.decoder.feed(byte) {
                match (record.kind, record.payload()) {
                    (session::PROBE, payload) if self.control.is_none() => {
                        if let Some(offer) = self.peer.probe(payload, &mut fresh) {
                            self.control = Some((session::OFFER, offer));
                        }
                    }
                    (session::COMMIT, payload) if self.control.is_none() => {
                        if let Some((ready, changed)) = self.peer.commit(payload) {
                            if changed {
                                self.strict_only = true;
                                self.resnapshot = true;
                                self.disconnect_pending = false;
                                self.clear_keys();
                                self.status_at = 0;
                                if let Some(queue) = queue.as_deref_mut() {
                                    self.generation = queue.keyboard_generation();
                                    queue.clear_transitions();
                                }
                                if self.cursor == 0 {
                                    self.length = 0;
                                }
                            }
                            self.control = Some((session::READY, ready));
                        }
                    }
                    (session::RESYNC, payload) if self.peer.accepts_resync(payload) => {
                        self.clear_keys();
                        self.resnapshot = true;
                        self.status_at = 0;
                    }
                    (hd::HELLO, b"KHD1") if !self.strict_only => {
                        self.status_at = 0;
                        self.clear_keys();
                        if let Some(queue) = queue.as_deref_mut() {
                            queue.reset_stream();
                        }
                        if self.cursor == 0 {
                            self.length = 0;
                        }
                    }
                    (hd::CONFIG, payload) if !self.strict_only => {
                        if let Some((enabled, delay, period)) = hd::config(payload) {
                            (self.enabled, self.delay, self.period) = (enabled, delay, period);
                            self.repeat = None;
                            self.status_at = 0;
                        }
                    }
                    _ => {}
                }
            }
        }
        if self.peer.is_active() {
            let generation = queue.as_deref().and_then(Queue::keyboard_generation);
            if self.generation != generation {
                self.generation = generation;
                self.clear_keys();
                self.disconnect_pending = true;
                self.resnapshot = true;
                self.status_at = 0;
                self.invalidate_data_frame();
            }
        }
        while self.cursor < self.length {
            if !write(self.frame[self.cursor]) {
                return;
            }
            self.cursor += 1;
        }

        self.cursor = 0;
        self.length = 0;
        self.invalid_frame = false;
        if self.control.is_none() && self.strict_only && !self.peer.is_active() {
            return;
        }
        if let Some((kind, agreement)) = self.control.take() {
            self.length = agreement.encode(kind, &mut self.frame).unwrap_or(0);
        } else if core::mem::take(&mut self.disconnect_pending) {
            self.length = self
                .peer
                .state(session::Snapshot::EMPTY, &mut self.frame)
                .unwrap_or(0);
        } else if now >= self.status_at {
            let connected = queue.as_deref().is_some_and(Queue::keyboard_connected);
            self.length = if self.peer.is_active() {
                if self.resnapshot {
                    self.keys = [0; 32];
                    self.resnapshot = false;
                    if let Some(queue) = queue.as_deref_mut() {
                        self.generation = queue.keyboard_generation();
                        if let Some(report) = queue.keyboard_snapshot() {
                            self.modifiers = report.modifiers;
                            for usage in report.keys.into_iter().filter(|&usage| usage >= 4) {
                                self.set_key(usage, true);
                            }
                        }
                        queue.clear_transitions();
                    }
                }
                self.peer
                    .state(
                        session::Snapshot {
                            connected,
                            modifiers: self.modifiers,
                            keys: self.keys,
                        },
                        &mut self.frame,
                    )
                    .unwrap_or(0)
            } else {
                hd::status(
                    connected,
                    (&mut self.frame[..hd::FRAME_BYTES]).try_into().unwrap(),
                )
            };
            self.status_at = now + 1000;
        } else if let Some(queue) = queue
            && let Some(event) = if self.peer.is_active() {
                queue.pop_preserving_keyboard()
            } else {
                queue.pop()
            }
        {
            self.event(now, event, queue.keyboard_generation());
        } else if let Some((usage, due)) = self.repeat
            && now >= due
        {
            self.send_key(usage, true, true);
            self.repeat = Some((usage, now + u64::from(self.period)));
        }
    }

    fn invalidate_data_frame(&mut self) {
        if self.cursor >= self.length || !matches!(self.frame[1], session::EVENT | session::STATE) {
            return;
        }
        if self.cursor == 0 {
            self.length = 0;
        } else if !self.invalid_frame {
            // Finish framing without publishing data from the retired stream.
            self.frame[self.length - 1] ^= 1;
            self.invalid_frame = true;
        }
    }

    fn send_key(&mut self, usage: u8, down: bool, repeat: bool) {
        let mut legacy = [0; hd::FRAME_BYTES];
        let length = hd::key(usage, self.modifiers, down, repeat, self.caps, &mut legacy);
        self.length = if self.peer.is_active() {
            self.peer
                .key(legacy[3..7].try_into().unwrap(), &mut self.frame)
                .unwrap_or(0)
        } else {
            self.frame[..length].copy_from_slice(&legacy[..length]);
            length
        };
    }

    fn set_key(&mut self, usage: u8, down: bool) {
        let byte = &mut self.keys[usize::from(usage / 8)];
        let bit = 1 << (usage % 8);
        if down {
            *byte |= bit;
        } else {
            *byte &= !bit;
        }
    }

    fn clear_keys(&mut self) {
        self.keys = [0; 32];
        self.modifiers = 0;
        self.repeat = None;
    }

    fn event(&mut self, now: u64, event: Event, keyboard_generation: Option<u32>) {
        match event {
            Event::Connected {
                generation,
                device: Protocol::Keyboard,
            } => {
                self.generation = Some(generation);
                self.clear_keys();
                self.status_at = 0;
                self.resnapshot = true;
            }
            Event::Disconnected {
                device: Protocol::Keyboard,
                ..
            } => {
                self.generation = None;
                self.clear_keys();
                self.status_at = 0;
                self.resnapshot = true;
            }
            Event::Overflow => {
                self.clear_keys();
                self.generation = keyboard_generation;
                if self.peer.is_active() {
                    self.status_at = 0;
                    self.resnapshot = true;
                }
            }
            Event::Modifiers { generation, state } if self.generation == Some(generation) => {
                self.modifiers = state;
                if self.peer.is_active() {
                    // Usage zero is a session-only modifier notification.
                    self.send_key(0, false, false);
                }
            }
            Event::Key {
                generation,
                usage,
                down,
            } if self.generation == Some(generation) => {
                self.set_key(usage, down);
                if down && usage == 0x39 {
                    self.caps = !self.caps;
                }
                if self.enabled {
                    self.send_key(usage, down, false);
                    if down && (4..0x65).contains(&usage) && usage != 0x39 {
                        self.repeat = Some((usage, now + u64::from(self.delay)));
                    } else if !down && self.repeat.is_some_and(|(held, _)| usage == held) {
                        self.repeat = None;
                    }
                }
            }
            _ => {}
        }
    }
}
