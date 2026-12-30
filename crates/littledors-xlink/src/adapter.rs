use crate::link::{Link, Responder, Rx, Transport};

/// Platform-facing operations that require a Core-issued UART lease. The
/// dispatcher copies into the supplied byte buffers within the call.
pub trait UartBridge {
    fn clock_us(&self) -> u64;
    fn read_uart(&mut self) -> Rx;
    fn try_uart_write(&mut self, byte: u8) -> bool;
}

struct BridgeTransport<'a, B>(&'a mut B);

impl<B: UartBridge> Transport for BridgeTransport<'_, B> {
    fn now_us(&self) -> u64 {
        self.0.clock_us()
    }

    fn receive(&mut self) -> Rx {
        self.0.read_uart()
    }

    fn try_send(&mut self, byte: u8) -> bool {
        self.0.try_uart_write(byte)
    }
}

/// Cooperative XSV lifecycle adapter. The owner keeps a single UART lease
/// across turns. On stop the owner retires in-flight hardware bytes and returns
/// all UART/GPIO resources before disposing of this adapter.
pub struct Adapter {
    link: Link,
    running: bool,
}

impl Default for Adapter {
    fn default() -> Self {
        Self::new(false)
    }
}

impl Adapter {
    pub const fn new(protected_enabled: bool) -> Self {
        Self {
            link: Link::new(protected_enabled),
            running: false,
        }
    }

    pub fn start(&mut self) {
        self.running = true;
    }

    pub fn step(&mut self, bridge: &mut impl UartBridge, responder: &mut impl Responder) {
        if self.running {
            self.link.poll(&mut BridgeTransport(bridge), responder);
        }
    }

    pub fn peer_reset(&mut self, responder: &mut impl Responder) {
        if self.running {
            self.link.peer_reset(responder);
        }
    }

    pub fn stop(&mut self) {
        self.running = false;
        self.link.reset();
    }
}
