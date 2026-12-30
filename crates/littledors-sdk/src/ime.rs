//! Common IME actions and service-side bounded exchange operations.
#[cfg(feature = "text")]
pub use crate::text::Session;

pub const JP_ID: u32 = u32::from_le_bytes(*b"IMJP");
pub const VI_ID: u32 = u32::from_le_bytes(*b"IMVI");
pub const PULL: u32 = 0x0015_0000;
pub const REPLY: u32 = PULL + 1;
/// Stage 4B qualification worker. Empty request returns size:u32, mount:u64.
pub const SD_MEDIA: u32 = PULL + 2;
/// Stage 4B positional READ (mount:u64, offset:u32, length:u32). A repeat of
/// the exact request collects its completion; queued requests return BUSY.
pub const SD_READ: u32 = PULL + 3;
/// Stage 4B cancels the sole outstanding positional READ for this engine.
pub const SD_CANCEL: u32 = PULL + 4;
/// Verification record of the dictionary the engine reads. 16 bytes in: the
/// engine has fully verified it, all of it since it was opened; NOT_FOUND if
/// it may have changed meanwhile. 16 bytes out: what was recorded, if the card
/// was never away and nothing wrote to the file since; else NOT_FOUND. No
/// buffers: drop the record. An older Core answers INVALID or UNSUPPORTED.
pub const SD_VERIFIED: u32 = PULL + 5;
/// Stage 4B positional read deadline elapsed.
pub const SD_TIMED_OUT: i32 = -0x1501;
/// Reference foreground exchange operation base. Product support is optional.
pub const FOREGROUND: u32 = PULL + 16;
pub const DISCOVER: u32 = 0;
pub const ENUM: u32 = 1;
pub const SELECT: u32 = 2;
pub const JP_SERVICE: u32 = service_id(b"imejp.xsv");
pub const VI_SERVICE: u32 = service_id(b"imevi.xsv");
pub const STATUS: u32 = 3;
pub const ENGINE_CAPS: u32 = 4;
pub const OPEN: u32 = 5;
pub const SUBMIT: u32 = 6;
pub const POLL: u32 = 7;
pub const ACK: u32 = 8;
pub const CANCEL: u32 = 9;
pub const CLOSE: u32 = 10;
/// Optional read-only model metadata. Returns zero or [selected, count, 0, 0].
pub const CANDIDATE_POSITION: u32 = 11;

pub const EXTENSION_CAPS: u32 = 0x20;
pub const EXTENSION_ACTION: u32 = 0x21;
pub const EXTENSION_RANGE: u32 = 0x22;

/// Match the allocated foreground IME operations, including the IMXP extension.
pub fn foreground_operation(operation: u32) -> bool {
    operation.checked_sub(FOREGROUND).is_some_and(
        |op| matches!(op, DISCOVER..=CANDIDATE_POSITION | EXTENSION_CAPS..=EXTENSION_RANGE),
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EngineExtensions {
    flags: u32,
    range_limit: u8,
}

impl EngineExtensions {
    pub const CANDIDATE_RANGE: u32 = 1 << 4;
    /// Qualification engine supports recovery of an SD-backed composition.
    pub const SD_BACKED: u32 = 1 << 5;
    /// The dictionary is not usable yet: a conversion answers BUSY until it is.
    /// Asking for the extensions again moves the verification on.
    pub const VERIFYING: u32 = 1 << 6;
    /// The dictionary is in use while the rest of it is still being verified.
    pub const AUDITING: u32 = 1 << 7;

    /// A legacy supervisor/engine may report UNSUPPORTED or an empty reply.
    pub fn probe(result: Result<usize, i32>, response: &[u8]) -> Result<Option<Self>, i32> {
        match result {
            Ok(0) | Err(crate::UNSUPPORTED) => Ok(None),
            Ok(16) => match response.get(..16) {
                Some(
                    [
                        b'I',
                        b'M',
                        b'X',
                        b'P',
                        1,
                        0,
                        12,
                        20,
                        a,
                        b,
                        c,
                        d,
                        limit @ 1..=12,
                        0,
                        0,
                        0,
                    ],
                ) => Ok(Some(Self {
                    flags: u32::from_le_bytes([*a, *b, *c, *d]),
                    range_limit: *limit,
                })),
                _ => Err(crate::INVALID),
            },
            Ok(_) => Err(crate::INVALID),
            Err(error) => Err(error),
        }
    }

    pub fn supports(self, flag: u32) -> bool {
        self.flags & flag == flag
    }

    pub fn range_limit(self) -> u8 {
        self.range_limit
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum ExtensionAction {
    KanjiPanel = 1,
    NextClause = 2,
    WidenClause = 3,
    CommitPrefix = 4,
    WholeExact = 5,
    ClauseExact = 6,
    NarrowClause = 7,
    PreviousClause = 8,
}

impl ExtensionAction {
    pub fn feature(self) -> u32 {
        match self {
            Self::KanjiPanel => 1,
            Self::NextClause | Self::WidenClause | Self::NarrowClause | Self::PreviousClause => 2,
            Self::CommitPrefix => 4,
            Self::WholeExact | Self::ClauseExact => 8,
        }
    }
}

/// Foreground discovery selector. The service receives an empty request.
#[cfg(feature = "text")]
pub fn extension_selector(session: Session) -> [u8; 8] {
    let mut request = [0; 8];
    request[..4].copy_from_slice(&session.focus.to_le_bytes());
    request[4..].copy_from_slice(&session.generation.to_le_bytes());
    request
}

#[cfg(feature = "text")]
fn extension_request(session: Session, acknowledged: u32) -> Result<[u8; 20], i32> {
    if acknowledged == 0 || session.focus == 0 || session.generation == 0 || session.id == 0 {
        return Err(crate::INVALID);
    }
    let mut request = [0; 20];
    binding(session, &mut request)?;
    request[12..16].copy_from_slice(&acknowledged.to_le_bytes());
    request[16] = 1;
    Ok(request)
}

#[cfg(feature = "text")]
pub fn extension_action(
    session: Session,
    acknowledged: u32,
    action: ExtensionAction,
) -> Result<[u8; 20], i32> {
    let mut request = extension_request(session, acknowledged)?;
    request[17] = action as u8;
    Ok(request)
}

#[cfg(feature = "text")]
pub fn extension_range(
    session: Session,
    acknowledged: u32,
    start: u8,
    count: u8,
) -> Result<[u8; 20], i32> {
    if !(1..=12).contains(&count) || start.checked_add(count).is_none() {
        return Err(crate::INVALID);
    }
    let mut request = extension_request(session, acknowledged)?;
    request[18] = start;
    request[19] = count;
    Ok(request)
}

/// What a conversion shows: an `EXTENSION_RANGE` request with byte 17 set to
/// 1, which was reserved as zero. The reply is `[from, to, selected, count]`:
/// the bytes of the shown text the next candidate key changes, then
/// `selected` from 1 and `count`, or two zeros while no list is open. An
/// engine without it answers INVALID; ask `CANDIDATE_POSITION` then.
#[cfg(feature = "text")]
pub fn extension_focus(session: Session, acknowledged: u32) -> Result<[u8; 20], i32> {
    let mut request = extension_request(session, acknowledged)?;
    request[17] = 1;
    Ok(request)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CandidateRange {
    pub start: u8,
    pub count: u8,
    pub selected: u8,
    pub total: u8,
}

impl CandidateRange {
    pub fn decode(bytes: &[u8], start: u8, count: u8) -> Result<Self, i32> {
        match bytes {
            [a, n, selected, total]
                if *a == start
                    && *n == count
                    && (1..=12).contains(&count)
                    && start.checked_add(count).is_some_and(|end| end <= *total)
                    && selected < total =>
            {
                Ok(Self {
                    start,
                    count,
                    selected: *selected,
                    total: *total,
                })
            }
            _ => Err(crate::INVALID),
        }
    }
}

/// Foreground transport over the existing IME mailbox ABI.
#[cfg(feature = "text")]
pub struct Client<'a> {
    api: &'a crate::Api,
    context: u32,
}

#[cfg(feature = "text")]
impl<'a> Client<'a> {
    /// # Safety
    /// The API and context must be those of the current live foreground call.
    pub const unsafe fn new(api: &'a crate::Api, context: u32) -> Self {
        Self { api, context }
    }

    /// Exchange one foreground request. POLL may return 1 with an empty
    /// output to indicate that the engine passed the key through.
    pub fn exchange(&self, op: u32, input: &[u8], output: &mut [u8]) -> Result<usize, i32> {
        if !matches!(op, DISCOVER..=CANDIDATE_POSITION | EXTENSION_CAPS..=EXTENSION_RANGE) {
            return Err(crate::INVALID);
        }
        let result = unsafe {
            (self.api.dispatch)(
                self.context,
                FOREGROUND + op,
                input.as_ptr(),
                u32::try_from(input.len()).map_err(|_| crate::INVALID)?,
                output.as_mut_ptr(),
                u32::try_from(output.len()).map_err(|_| crate::INVALID)?,
            )
        };
        if result < 0 {
            return Err(result);
        }
        let size = result as usize;
        if size > output.len() && !(op == POLL && size == 1) {
            return Err(crate::INVALID);
        }
        Ok(size)
    }
}

const fn service_id(mut name: &[u8]) -> u32 {
    let mut hash = 0x811c_9dc5u32;
    while let [first, rest @ ..] = name {
        hash = (hash ^ *first as u32).wrapping_mul(0x0100_0193);
        name = rest;
    }
    hash
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Action {
    Insert = 1,
    Backspace = 2,
    Convert = 6,
    Previous = 7,
    Accept = 8,
    Escape = 9,
    Katakana = 10,
    Kana = 11,
    LiteralNext = 12,
}

impl TryFrom<u8> for Action {
    type Error = i32;
    fn try_from(value: u8) -> Result<Self, i32> {
        Ok(match value {
            1 => Self::Insert,
            2 => Self::Backspace,
            6 => Self::Convert,
            7 => Self::Previous,
            8 => Self::Accept,
            9 => Self::Escape,
            10 => Self::Katakana,
            11 => Self::Kana,
            12 => Self::LiteralNext,
            _ => return Err(crate::UNSUPPORTED),
        })
    }
}

pub const SESSION_BYTES: usize = 12;

#[cfg(feature = "text")]
pub fn binding(session: Session, out: &mut [u8]) -> Result<(), i32> {
    let dst = out.get_mut(..SESSION_BYTES).ok_or(crate::INVALID)?;
    for (slot, word) in dst
        .chunks_exact_mut(4)
        .zip([session.focus, session.generation, session.id])
    {
        slot.copy_from_slice(&word.to_le_bytes());
    }
    Ok(())
}

#[cfg(feature = "text")]
pub fn session(bytes: &[u8]) -> Result<Session, i32> {
    let head = bytes.get(..SESSION_BYTES).ok_or(crate::INVALID)?;
    let mut words = head
        .chunks_exact(4)
        .map(|word| u32::from_le_bytes(word.try_into().unwrap()));
    let binding = Session {
        focus: words.next().unwrap(),
        generation: words.next().unwrap(),
        id: words.next().unwrap(),
    };
    if binding.focus == 0 || binding.generation == 0 || binding.id == 0 {
        return Err(crate::INVALID);
    }
    Ok(binding)
}

#[cfg(feature = "text")]
pub fn action(session: Session, key: Action, scalar: char, shift: bool) -> [u8; 20] {
    let mut output = [0; 20];
    binding(session, &mut output).unwrap();
    output[12] = key as u8;
    output[13] = u8::from(shift);
    let code = if key == Action::Insert {
        scalar as u32
    } else {
        0
    };
    output[16..].copy_from_slice(&code.to_le_bytes());
    output
}

pub fn decode_action(bytes: &[u8]) -> Result<(Action, char, bool), i32> {
    let command = bytes
        .get(12..)
        .filter(|body| body.len() == 8)
        .ok_or(crate::INVALID)?;
    let key = Action::try_from(command[0])?;
    if command[1] > 1 || command[2..4] != [0, 0] {
        return Err(crate::INVALID);
    }
    let value = u32::from_le_bytes(command[4..].try_into().unwrap());
    if key != Action::Insert && value != 0 {
        return Err(crate::INVALID);
    }
    let scalar = char::from_u32(value).ok_or(crate::INVALID)?;
    if key == Action::Insert && scalar.is_control() {
        return Err(crate::INVALID);
    }
    Ok((key, scalar, command[1] != 0))
}
