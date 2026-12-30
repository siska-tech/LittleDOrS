//! Deterministic bounded loopback transport.
use super::{Direction, PORTS, Router};
use littledors_sdk::terminal::{CAPACITY, RESPONSE_BYTES};

struct Port {
    mailbox: [u8; CAPACITY],
    length: usize,
    delay: u8,
    chunk: usize,
    fail_stop: bool,
}

impl Port {
    const fn new() -> Self {
        Self {
            mailbox: [0; CAPACITY],
            length: 0,
            delay: 0,
            chunk: 4,
            fail_stop: false,
        }
    }
}

pub struct VirtualConsole {
    router: Router,
    ports: [Port; PORTS],
}

impl VirtualConsole {
    pub const fn new() -> Self {
        Self {
            router: Router::new(),
            ports: [const { Port::new() }; PORTS],
        }
    }

    pub fn dispatch(&mut self, owner: u32, input: &[u8]) -> Result<[u8; RESPONSE_BYTES], i32> {
        self.router.dispatch(owner, input)
    }

    pub fn configure(
        &mut self,
        id: u32,
        delay: u8,
        chunk: usize,
        fail_stop: bool,
    ) -> Result<(), i32> {
        let port = &mut self.ports[Router::index(id)?];
        port.delay = delay;
        port.chunk = chunk.clamp(1, CAPACITY);
        port.fail_stop = fail_stop;
        Ok(())
    }

    pub fn set_online(&mut self, id: u32, online: bool) -> Result<(), i32> {
        self.router.set_online(id, online)
    }

    pub fn retire(&mut self, owner: u32) {
        self.router.retire(owner);
        self.turn();
    }

    pub fn turn(&mut self) {
        for (index, port) in self.ports.iter_mut().enumerate() {
            let id = index as u32 + 1;
            if let Some(session) = self.router.stopping(id) {
                if !port.fail_stop {
                    *port = Port::new();
                }
                self.router.acknowledge_stop(id, session, !port.fail_stop);
                continue;
            }
            if port.delay != 0 {
                port.delay -= 1;
                continue;
            }
            let Some(request) = self.router.ports[index].request.as_ref() else {
                continue;
            };
            let available = match request.direction {
                Direction::Read => port.length,
                Direction::Write => CAPACITY - port.length,
            };
            if available == 0 {
                continue;
            }
            let Some((transfer, direction, limit, bytes)) = self.router.start(id) else {
                continue;
            };
            let count = limit.min(port.chunk).min(available);
            match direction {
                Direction::Read => {
                    if self
                        .router
                        .complete(transfer, count, &port.mailbox[..count])
                    {
                        port.mailbox.copy_within(count..port.length, 0);
                        port.length -= count;
                    }
                }
                Direction::Write => {
                    if self.router.complete(transfer, count, &[]) {
                        port.mailbox[port.length..port.length + count]
                            .copy_from_slice(&bytes[..count]);
                        port.length += count;
                    }
                }
            }
        }
    }
}

impl Default for VirtualConsole {
    fn default() -> Self {
        Self::new()
    }
}
