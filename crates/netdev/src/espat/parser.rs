//! Fixed-capacity ESP-AT response parser (ESP-AT v4.2.0.0, passive receive).
//!
//! Nothing from the modem is trusted: lines are bounded, numeric fields are
//! range checked, and binary payload is accepted only after the driver has
//! granted a receive credit for exactly one `AT+CIPRECVDATA`.

pub const LINE: usize = 96;
pub const MAX_LINKS: u8 = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event<'a> {
    Ok,
    Error,
    SendOk,
    SendFail,
    /// `>` after `AT+CIPSEND`, recognised only while armed.
    Prompt,
    /// Boot banner. The only boundary that separates two modem sessions.
    Ready,
    /// `busy p...`: a command arrived while the modem was processing.
    Busy,
    Connect(u8),
    Closed(u8),
    WifiConnected,
    WifiGotIp,
    WifiDisconnect,
    /// Passive mode notice `+IPD,<link>,<total buffered>`.
    Ipd { link: u8, len: u32 },
    RecvBegin { len: u32 },
    Data(&'a [u8]),
    RecvEnd,
    Line(&'a [u8]),
    /// A line longer than `LINE` was discarded through its LF.
    Overflow,
    /// Recognised prefix with invalid fields, a length beyond the granted
    /// credit, or active-mode binary. The byte stream is no longer trusted.
    Malformed,
}

pub struct Parser {
    buf: [u8; LINE],
    len: usize,
    binary: u32,
    discarding: bool,
    prompt_armed: bool,
    recv_limit: u32,
    pub overflows: u32,
    pub malformed: u32,
}

fn number(bytes: &[u8]) -> Option<u32> {
    if bytes.is_empty() || bytes.len() > 10 {
        return None;
    }
    let mut value = 0u32;
    for &b in bytes {
        if !b.is_ascii_digit() {
            return None;
        }
        value = value.checked_mul(10)?.checked_add(u32::from(b - b'0'))?;
    }
    Some(value)
}

fn link(bytes: &[u8]) -> Option<u8> {
    number(bytes)
        .filter(|&id| id < u32::from(MAX_LINKS))
        .map(|id| id as u8)
}

impl Parser {
    pub const fn new() -> Self {
        Self {
            buf: [0; LINE],
            len: 0,
            binary: 0,
            discarding: false,
            prompt_armed: false,
            recv_limit: 0,
            overflows: 0,
            malformed: 0,
        }
    }

    /// Drop any partial line or payload (modem reset fence).
    pub fn reset(&mut self) {
        self.buf.fill(0);
        self.len = 0;
        self.binary = 0;
        self.discarding = false;
        self.prompt_armed = false;
        self.recv_limit = 0;
    }

    pub fn arm_prompt(&mut self, armed: bool) {
        self.prompt_armed = armed;
    }

    /// Largest `+CIPRECVDATA` length accepted for the one outstanding read.
    pub fn grant(&mut self, limit: u32) {
        self.recv_limit = limit;
    }

    pub fn in_payload(&self) -> bool {
        self.binary != 0
    }

    pub fn feed(&mut self, input: &[u8], sink: &mut impl FnMut(Event<'_>)) {
        let mut i = 0;
        while i < input.len() {
            if self.binary != 0 {
                let n = (self.binary as usize).min(input.len() - i);
                sink(Event::Data(&input[i..i + n]));
                self.binary -= n as u32;
                i += n;
                if self.binary == 0 {
                    sink(Event::RecvEnd);
                }
                continue;
            }
            let byte = input[i];
            i += 1;
            if self.discarding {
                if byte == b'\n' {
                    self.discarding = false;
                }
                continue;
            }
            match byte {
                b'\r' => continue,
                b'\n' => {
                    if self.len != 0 {
                        self.line(sink);
                        self.len = 0;
                    }
                    continue;
                }
                b'>' if self.len == 0 && self.prompt_armed => {
                    self.prompt_armed = false;
                    sink(Event::Prompt);
                    continue;
                }
                _ => {}
            }
            if self.len == LINE {
                self.len = 0;
                self.discarding = true;
                self.overflows += 1;
                sink(Event::Overflow);
                continue;
            }
            self.buf[self.len] = byte;
            self.len += 1;
            if byte == b',' && self.buf[..self.len].starts_with(b"+CIPRECVDATA:") {
                let field = &self.buf[13..self.len - 1];
                match number(field) {
                    Some(n) if n <= self.recv_limit => {
                        self.len = 0;
                        self.recv_limit = 0;
                        sink(Event::RecvBegin { len: n });
                        if n == 0 {
                            sink(Event::RecvEnd);
                        } else {
                            self.binary = n;
                        }
                    }
                    Some(_) => self.reject(sink),
                    // Digits still arriving cannot contain ','.
                    None => self.reject(sink),
                }
            } else if byte == b':' && self.buf[..self.len].starts_with(b"+IPD,") {
                // Active-mode data would follow; the session was configured passive.
                self.reject(sink);
            }
        }
    }

    fn reject(&mut self, sink: &mut impl FnMut(Event<'_>)) {
        self.len = 0;
        self.discarding = true;
        self.malformed += 1;
        sink(Event::Malformed);
    }

    fn line(&mut self, sink: &mut impl FnMut(Event<'_>)) {
        let line = &self.buf[..self.len];
        let event = match line {
            b"OK" => Event::Ok,
            b"ERROR" | b"FAIL" => Event::Error,
            b"SEND OK" => Event::SendOk,
            b"SEND FAIL" => Event::SendFail,
            b"ready" => Event::Ready,
            b"WIFI CONNECTED" => Event::WifiConnected,
            b"WIFI GOT IP" => Event::WifiGotIp,
            b"WIFI DISCONNECT" => Event::WifiDisconnect,
            _ if line.starts_with(b"busy p") => Event::Busy,
            _ if line.starts_with(b"+IPD,") => {
                let rest = &line[5..];
                let Some(comma) = rest.iter().position(|&b| b == b',') else {
                    self.malformed += 1;
                    sink(Event::Malformed);
                    return;
                };
                match (link(&rest[..comma]), number(&rest[comma + 1..])) {
                    (Some(link), Some(len)) => Event::Ipd { link, len },
                    _ => {
                        self.malformed += 1;
                        Event::Malformed
                    }
                }
            }
            _ => {
                if let Some(comma) = line.iter().position(|&b| b == b',')
                    && let Some(id) = link(&line[..comma])
                {
                    match &line[comma + 1..] {
                        b"CONNECT" => Event::Connect(id),
                        b"CLOSED" | b"CONNECT FAIL" => Event::Closed(id),
                        _ => Event::Line(line),
                    }
                } else {
                    Event::Line(line)
                }
            }
        };
        sink(event);
    }
}

impl Default for Parser {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    extern crate std;
    use std::vec::Vec;

    fn run(parser: &mut Parser, chunks: &[&[u8]]) -> Vec<std::string::String> {
        let mut out = Vec::new();
        for chunk in chunks {
            parser.feed(chunk, &mut |event| out.push(std::format!("{event:?}")));
        }
        out
    }

    #[test]
    fn split_lines_urcs_and_binary_payload() {
        let mut p = Parser::new();
        p.grant(12);
        let events = run(
            &mut p,
            &[b"\r\nO", b"K\r\n+IPD,1,", b"12\r\n+CIPRECV", b"DATA:12,\r\nOK\r\n+IPD", b"X\r\n", b"\r\nOK\r\n"],
        );
        assert_eq!(events[0], "Ok");
        assert_eq!(events[1], "Ipd { link: 1, len: 12 }");
        assert_eq!(events[2], "RecvBegin { len: 12 }");
        // Payload containing "\r\nOK\r\n+IPD" is data, not responses.
        let data: Vec<_> = events.iter().filter(|e| e.starts_with("Data")).collect();
        assert_eq!(data.len(), 2);
        assert!(events.contains(&"RecvEnd".into()));
        assert_eq!(events.last().unwrap(), "Ok");
    }

    #[test]
    fn credit_overflow_and_active_mode_are_rejected() {
        let mut p = Parser::new();
        p.grant(4);
        assert_eq!(run(&mut p, &[b"+CIPRECVDATA:5,abcde\r\n"])[0], "Malformed");
        let mut p = Parser::new();
        assert_eq!(run(&mut p, &[b"+IPD,0,3:abc\r\n"])[0], "Malformed");
        let mut p = Parser::new();
        let long = [b'x'; 200];
        let events = run(&mut p, &[&long, b"\r\nOK\r\n"]);
        assert_eq!(events, ["Overflow", "Ok"]);
        assert_eq!(run(&mut p, &[b"+IPD,7,1\r\n"])[0], "Malformed");
        assert_eq!(run(&mut p, &[b"9,CONNECT\r\n2,CLOSED\r\n"]), ["Line([57, 44, 67, 79, 78, 78, 69, 67, 84])", "Closed(2)"]);
        p.arm_prompt(true);
        assert_eq!(run(&mut p, &[b">"]), ["Prompt"]);
        assert_eq!(run(&mut p, &[b">\r\n"]), ["Line([62])"]);
    }
}
