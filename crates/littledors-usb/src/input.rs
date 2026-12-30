//! Bounded input stream for one keyboard and one pointer.
use crate::hid::{Event as Report, Keyboard, Mouse, Protocol};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Event {
    Connected {
        generation: u32,
        device: Protocol,
    },
    Disconnected {
        generation: u32,
        device: Protocol,
    },
    Key {
        generation: u32,
        usage: u8,
        down: bool,
    },
    Modifiers {
        generation: u32,
        state: u8,
    },
    Pointer {
        generation: u32,
        sample: Mouse,
    },
    Overflow,
}

#[derive(Default)]
pub struct Queue {
    keyboard: Option<u32>,
    pointer: Option<u32>,
    generation: u32,
    held: Keyboard,
    buffer: [Option<Event>; 16],
    head: usize,
    size: usize,
    overflow: bool,
}

impl Queue {
    pub fn attach(&mut self, device: Protocol) -> Option<u32> {
        let slot = match device {
            Protocol::Keyboard => &mut self.keyboard,
            Protocol::Mouse => &mut self.pointer,
        };
        if slot.is_some() {
            return None;
        }
        self.generation = self.generation.checked_add(1)?;
        let generation = self.generation;
        *slot = Some(generation);
        self.push(Event::Connected { generation, device });
        Some(generation)
    }

    pub fn keyboard_connected(&self) -> bool {
        self.keyboard.is_some()
    }

    pub fn keyboard_snapshot(&self) -> Option<Keyboard> {
        self.keyboard.map(|_| self.held)
    }

    pub fn keyboard_generation(&self) -> Option<u32> {
        self.keyboard
    }

    pub fn disconnect_all(&mut self) {
        self.held = Keyboard::default();
        self.head = 0;
        self.size = 0;
        for (device, generation) in [
            (Protocol::Keyboard, self.keyboard.take()),
            (Protocol::Mouse, self.pointer.take()),
        ] {
            if let Some(generation) = generation {
                self.push(Event::Disconnected { generation, device });
            }
        }
    }

    /// Drops pending transitions. The consumer must clear held state and wait
    /// for new press edges, including for keys still physically held.
    pub fn reset_stream(&mut self) {
        self.clear_transitions();
        self.overflow = true;
    }

    /// Discard queued transitions after an authoritative snapshot was taken.
    pub fn clear_transitions(&mut self) {
        self.head = 0;
        self.size = 0;
        self.overflow = false;
    }

    pub fn report(&mut self, generation: u32, report: Report) {
        match report {
            Report::Keyboard(next) if self.keyboard == Some(generation) => {
                let previous = self.held;
                self.held = next;
                if previous.modifiers != next.modifiers {
                    self.push(Event::Modifiers {
                        generation,
                        state: next.modifiers,
                    });
                }
                for (source, others, down) in [
                    (previous.keys, next.keys, false),
                    (next.keys, previous.keys, true),
                ] {
                    for (index, usage) in source.into_iter().enumerate() {
                        if usage >= 4
                            && !source[..index].contains(&usage)
                            && !others.contains(&usage)
                        {
                            self.push(Event::Key {
                                generation,
                                usage,
                                down,
                            });
                        }
                    }
                }
            }
            Report::Mouse(sample) if self.pointer == Some(generation) => {
                self.push(Event::Pointer { generation, sample });
            }
            _ => {}
        }
    }

    fn push(&mut self, event: Event) {
        if self.size == self.buffer.len() {
            self.reset_stream();
        }
        if !self.overflow {
            self.buffer[(self.head + self.size) % self.buffer.len()] = Some(event);
            self.size += 1;
        }
    }

    pub fn pop(&mut self) -> Option<Event> {
        self.pop_event(false)
    }

    /// A snapshot consumer can recover the current modifier state after loss.
    pub fn pop_preserving_keyboard(&mut self) -> Option<Event> {
        self.pop_event(true)
    }

    fn pop_event(&mut self, preserve_keyboard: bool) -> Option<Event> {
        if core::mem::take(&mut self.overflow) {
            if !preserve_keyboard {
                self.held.modifiers = 0;
            }
            return Some(Event::Overflow);
        }
        if self.size == 0 {
            return None;
        }
        let result = self.buffer[self.head].take();
        self.head = (self.head + 1) % self.buffer.len();
        self.size -= 1;
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hid::{Address, Host};

    #[test]
    fn boot_reports_generate_edges_and_detach_discards_stale_presses() {
        let address = Address {
            device: 1,
            interface: 0,
        };
        let mut queue = Queue::default();
        let mut host = Host::default();
        host.attach(address, Protocol::Keyboard).unwrap();
        let generation = queue.attach(Protocol::Keyboard).unwrap();
        assert_eq!(
            queue.pop(),
            Some(Event::Connected {
                generation,
                device: Protocol::Keyboard
            })
        );
        let press = host.report(address, &[2, 0, 4, 4, 0, 0, 0, 0]).unwrap();
        queue.report(generation, press);
        queue.report(generation, press);
        assert_eq!(
            queue.pop(),
            Some(Event::Modifiers {
                generation,
                state: 2
            })
        );
        assert_eq!(
            queue.pop(),
            Some(Event::Key {
                generation,
                usage: 4,
                down: true
            })
        );
        assert_eq!(queue.pop(), None);
        queue.report(generation, host.report(address, &[0; 8]).unwrap());
        assert_eq!(
            queue.pop(),
            Some(Event::Modifiers {
                generation,
                state: 0
            })
        );
        assert_eq!(
            queue.pop(),
            Some(Event::Key {
                generation,
                usage: 4,
                down: false
            })
        );
        queue.report(generation, press);
        queue.disconnect_all();
        assert_eq!(
            queue.pop(),
            Some(Event::Disconnected {
                generation,
                device: Protocol::Keyboard
            })
        );
        let new_generation = queue.attach(Protocol::Keyboard).unwrap();
        assert_ne!(new_generation, generation);
        assert_eq!(
            queue.pop(),
            Some(Event::Connected {
                generation: new_generation,
                device: Protocol::Keyboard
            })
        );
        queue.report(generation, press);
        assert_eq!(queue.pop(), None);
    }

    #[test]
    fn pointer_queue_overflow_and_route_restart_discard_pending_events() {
        let mut queue = Queue::default();
        let generation = queue.attach(Protocol::Mouse).unwrap();
        let sample = Mouse {
            buttons: 1,
            x: -1,
            y: 3,
            wheel: 0,
        };
        queue.pop();
        queue.report(generation, Report::Mouse(sample));
        assert_eq!(queue.pop(), Some(Event::Pointer { generation, sample }));
        for _ in 0..17 {
            queue.report(generation, Report::Mouse(sample));
        }
        assert_eq!(queue.pop(), Some(Event::Overflow));
        assert_eq!(queue.pop(), None);
        queue.report(generation, Report::Mouse(sample));
        queue.reset_stream();
        assert_eq!(queue.pop(), Some(Event::Overflow));
        assert_eq!(queue.pop(), None);
    }
}
