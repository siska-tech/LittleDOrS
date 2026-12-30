use crate::{Api, INVALID};

fn call(api: &Api, context: u32, op: u32, input: &[u8], output: &mut [u8]) -> Result<i32, i32> {
    let status = unsafe {
        (api.dispatch)(
            context,
            op,
            input.as_ptr(),
            input.len() as u32,
            output.as_mut_ptr(),
            output.len() as u32,
        )
    };
    if status < 0 { Err(status) } else { Ok(status) }
}

pub const POLL_BYTE: u32 = 0x0013_0000;
pub const DISCOVER: u32 = POLL_BYTE + 1;
pub const ACQUIRE: u32 = POLL_BYTE + 2;
pub const POLL: u32 = POLL_BYTE + 3;
pub const RELEASE: u32 = POLL_BYTE + 4;
pub const USB: u8 = 1;
pub const PICOCALC: u8 = 2;
pub const KHD1: u8 = 3;
pub const CONNECT: u8 = 1;
pub const DISCONNECT: u8 = 2;
pub const KEY: u8 = 3;
pub const MODIFIERS: u8 = 4;
pub const RESET: u8 = 5;
pub const DOWN: u8 = 1;
pub const REPEAT: u8 = 2;
pub const USAGE: u8 = 4;
pub const NATIVE: u8 = 8;
pub const TRANSLATED: u8 = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Event {
    pub kind: u8,
    pub source: u8,
    pub source_generation: u32,
    pub focus_generation: u32,
    pub code: u16,
    pub modifiers: u8,
    pub flags: u8,
}

impl Event {
    pub fn decode(bytes: [u8; 16], focus: u32) -> Option<Self> {
        let event = Self {
            kind: bytes[2],
            source: bytes[3],
            source_generation: u32::from_le_bytes(bytes[4..8].try_into().ok()?),
            focus_generation: u32::from_le_bytes(bytes[8..12].try_into().ok()?),
            code: u16::from_le_bytes([bytes[12], bytes[13]]),
            modifiers: bytes[14],
            flags: bytes[15],
        };
        if bytes[..2] != [1, 0]
            || focus == 0
            || event.focus_generation != focus
            || !((1..=3).contains(&event.source) && event.source_generation != 0
                || event.kind == RESET && event.source == 0 && event.source_generation == 0)
        {
            return None;
        }
        match event.kind {
            KEY if event.code != 0
                && matches!(event.flags & !3, USAGE | NATIVE | TRANSLATED)
                && (event.flags & REPEAT == 0 || event.flags & DOWN != 0)
                && (event.flags & TRANSLATED == 0 || event.flags == DOWN | TRANSLATED) =>
            {
                Some(event)
            }
            CONNECT | DISCONNECT | MODIFIERS | RESET if event.code == 0 && event.flags == 0 => {
                Some(event)
            }
            _ => None,
        }
    }
}

/// A focus token is valid only for the invoking foreground application.
pub struct Focus(u32);

impl Focus {
    pub fn generation(&self) -> u32 {
        self.0
    }
}

pub struct Client<'a> {
    api: &'a Api,
    context: u32,
}

impl<'a> Client<'a> {
    /// # Safety
    /// The table and context must belong to this invocation of the XAP, and
    /// the dispatch callback must implement the SDK buffer contract.
    pub const unsafe fn new(api: &'a Api, context: u32) -> Self {
        Self { api, context }
    }

    pub fn discover(&self) -> Result<[u8; 8], i32> {
        let mut bytes = [0; 8];
        let count = call(self.api, self.context, DISCOVER, &[], &mut bytes)?;
        if count == 8 && bytes[..3] == [1, 0, 16] && bytes[7] == 0 {
            Ok(bytes)
        } else {
            Err(INVALID)
        }
    }

    pub fn acquire(&self) -> Result<Focus, i32> {
        let mut bytes = [0; 4];
        let count = call(self.api, self.context, ACQUIRE, &[], &mut bytes)?;
        let token = u32::from_le_bytes(bytes);
        if count == 4 && token != 0 {
            Ok(Focus(token))
        } else {
            Err(INVALID)
        }
    }

    pub fn poll(&self, focus: &Focus) -> Result<Option<Event>, i32> {
        let mut bytes = [0; 16];
        match call(
            self.api,
            self.context,
            POLL,
            &focus.0.to_le_bytes(),
            &mut bytes,
        )? {
            0 => Ok(None),
            16 => Event::decode(bytes, focus.0).map(Some).ok_or(INVALID),
            _ => Err(INVALID),
        }
    }

    pub fn release(&self, focus: Focus) -> Result<(), i32> {
        call(
            self.api,
            self.context,
            RELEASE,
            &focus.0.to_le_bytes(),
            &mut [],
        )?;
        Ok(())
    }
}

mod keymap;
pub use keymap::{Action, Keymap, Layout};
