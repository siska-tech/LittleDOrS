//! A3 — Input, Event Queue, Focus/Key-Repeat, Pointer/Touch Extension,
//! Input Disconnect Handling, and Multilingual IME (Direct / JP SKK / VI Telex).

use littledors_sdk::NO_RESOURCE;
use littledors_sdk::input as sdk_input;

pub const MOD_SHIFT: u8 = 1 << 0;
pub const MOD_CTRL: u8 = 1 << 1;
pub const MOD_ALT: u8 = 1 << 2;
pub const MOD_FN: u8 = 1 << 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum EventKind {
    None = 0,
    KeyDown = 1,
    KeyUp = 2,
    KeyRepeat = 3,
    PointerMove = 4,
    PointerDown = 5,
    PointerUp = 6,
    TouchDown = 7,
    TouchUp = 8,
    InputConnect = 9,
    InputDisconnect = 10,
    ImeCommit = 11,
    ImePreedit = 12,
    ImeCancel = 13,
    SystemRedraw = 14,
    Button = 15,
    Focus = 16,
    TextInput = 17,
    Timer = 18,
    Close = 19,
    Cancel = 20,
}

/// Compact 8-byte GUI event (supports keyboard, pointer/touch, disconnect, IME).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GuiEvent {
    pub kind: EventKind,
    pub modifiers: u8,
    pub code: u16,
    pub x: i16,
    pub y: i16,
}

const _: () = assert!(core::mem::size_of::<GuiEvent>() == 8);

impl GuiEvent {
    pub const NONE: Self = Self {
        kind: EventKind::None,
        modifiers: 0,
        code: 0,
        x: 0,
        y: 0,
    };

    pub const fn key_down(code: u16, modifiers: u8) -> Self {
        Self {
            kind: EventKind::KeyDown,
            modifiers,
            code,
            x: 0,
            y: 0,
        }
    }

    pub const fn key_repeat(code: u16, modifiers: u8) -> Self {
        Self {
            kind: EventKind::KeyRepeat,
            modifiers,
            code,
            x: 0,
            y: 0,
        }
    }

    pub const fn pointer_down(x: i16, y: i16, button: u16) -> Self {
        Self {
            kind: EventKind::PointerDown,
            modifiers: 0,
            code: button,
            x,
            y,
        }
    }

    pub const fn touch_down(x: i16, y: i16, id: u16) -> Self {
        Self {
            kind: EventKind::TouchDown,
            modifiers: 0,
            code: id,
            x,
            y,
        }
    }

    pub const fn disconnect(source: u8) -> Self {
        Self {
            kind: EventKind::InputDisconnect,
            modifiers: 0,
            code: source as u16,
            x: 0,
            y: 0,
        }
    }

    /// Translate a LittleDOʳS Input ABI 1.0 `Event` into a `GuiEvent`.
    pub fn from_sdk_event(ev: sdk_input::Event) -> Option<Self> {
        match ev.kind {
            sdk_input::CONNECT => Some(Self {
                kind: EventKind::InputConnect,
                modifiers: ev.modifiers,
                code: ev.source as u16,
                x: 0,
                y: 0,
            }),
            sdk_input::DISCONNECT | sdk_input::RESET => Some(Self::disconnect(ev.source)),
            sdk_input::KEY => {
                let kind = if (ev.flags & sdk_input::REPEAT) != 0 {
                    EventKind::KeyRepeat
                } else if (ev.flags & sdk_input::DOWN) != 0 {
                    EventKind::KeyDown
                } else {
                    EventKind::KeyUp
                };
                Some(Self {
                    kind,
                    modifiers: ev.modifiers,
                    code: ev.code,
                    x: 0,
                    y: 0,
                })
            }
            _ => None,
        }
    }
}

/// Standard virtual key codes (ASCII `0x20..=0x7E` plus control/function keys).
pub mod key {
    pub const BACKSPACE: u16 = 0x08;
    pub const TAB: u16 = 0x09;
    pub const ENTER: u16 = 0x0D;
    pub const ESC: u16 = 0x1B;
    pub const SPACE: u16 = 0x20;
    pub const UP: u16 = 0x101;
    pub const DOWN: u16 = 0x102;
    pub const LEFT: u16 = 0x103;
    pub const RIGHT: u16 = 0x104;
    pub const HOME: u16 = 0x105;
    pub const END: u16 = 0x106;
    pub const PAGE_UP: u16 = 0x107;
    pub const PAGE_DOWN: u16 = 0x108;
    pub const DELETE: u16 = 0x109;
    pub const F1: u16 = 0x111;
    pub const F2: u16 = 0x112;
    pub const F3: u16 = 0x113;
    pub const F4: u16 = 0x114;
    pub const F5: u16 = 0x115;
    pub const F6: u16 = 0x116;
    pub const F7: u16 = 0x117;
    pub const F8: u16 = 0x118;
    pub const F9: u16 = 0x119;
    pub const F10: u16 = 0x11A;
}

/// Research-04 Common Interaction Model global key actions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GlobalAction {
    None,
    Ok,
    Back,
    Help,
    Menu,
    ImeCycle,
    Replace,
    FullRedraw,
    FocusNext,
    FocusPrev,
}

/// Decode global HMI shortcuts (`F9` Help, `F10` Menu, `Esc` Back,
/// `Ctrl+Space` IME, `Ctrl+R` Replace, `Ctrl+L` Full Redraw).
pub const fn decode_global_action(ev: GuiEvent) -> GlobalAction {
    if !matches!(ev.kind, EventKind::KeyDown | EventKind::KeyRepeat) {
        return GlobalAction::None;
    }
    let ctrl = (ev.modifiers & MOD_CTRL) != 0;
    let shift = (ev.modifiers & MOD_SHIFT) != 0;
    if ctrl {
        return match ev.code {
            key::SPACE => GlobalAction::ImeCycle,
            0x52 | 0x72 => GlobalAction::Replace, // Ctrl+R (avoids Ctrl+H BS collision)
            0x4C | 0x6C => GlobalAction::FullRedraw, // Ctrl+L
            _ => GlobalAction::None,
        };
    }
    match ev.code {
        key::ENTER => GlobalAction::Ok,
        key::ESC => GlobalAction::Back,
        key::F9 => GlobalAction::Help,
        key::F10 => GlobalAction::Menu,
        key::TAB if shift => GlobalAction::FocusPrev,
        key::TAB => GlobalAction::FocusNext,
        _ => GlobalAction::None,
    }
}

/// Fixed-capacity ring buffer for GUI events (zero alloc, panic-free).
pub struct EventQueue<const N: usize> {
    buf: [GuiEvent; N],
    head: usize,
    tail: usize,
    len: usize,
    pub dropped: u32,
}

impl<const N: usize> EventQueue<N> {
    pub const fn new() -> Self {
        Self {
            buf: [GuiEvent::NONE; N],
            head: 0,
            tail: 0,
            len: 0,
            dropped: 0,
        }
    }

    pub const fn len(&self) -> usize {
        self.len
    }

    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn push(&mut self, ev: GuiEvent) -> Result<(), i32> {
        if N == 0 || self.len >= N {
            self.dropped = self.dropped.saturating_add(1);
            return Err(NO_RESOURCE);
        }
        if let Some(slot) = self.buf.get_mut(self.tail) {
            *slot = ev;
        }
        self.tail = (self.tail + 1) % N;
        self.len += 1;
        Ok(())
    }

    pub fn pop(&mut self) -> Option<GuiEvent> {
        if self.len == 0 {
            return None;
        }
        let ev = self.buf.get(self.head).copied()?;
        self.head = (self.head + 1) % N;
        self.len -= 1;
        Some(ev)
    }

    pub fn clear(&mut self) {
        self.head = 0;
        self.tail = 0;
        self.len = 0;
    }
}

impl<const N: usize> Default for EventQueue<N> {
    fn default() -> Self {
        Self::new()
    }
}

/// Key repeat tracker with safe reset on `InputDisconnect`.
#[derive(Clone, Copy, Debug)]
pub struct KeyRepeat {
    active_code: Option<u16>,
    modifiers: u8,
    pressed_at_ms: u32,
    last_repeat_ms: u32,
    pub delay_ms: u32,
    pub interval_ms: u32,
}

impl KeyRepeat {
    pub const fn new(delay_ms: u32, interval_ms: u32) -> Self {
        Self {
            active_code: None,
            modifiers: 0,
            pressed_at_ms: 0,
            last_repeat_ms: 0,
            delay_ms,
            interval_ms,
        }
    }

    pub fn on_event(&mut self, ev: GuiEvent, now_ms: u32) {
        match ev.kind {
            EventKind::KeyDown => {
                self.active_code = Some(ev.code);
                self.modifiers = ev.modifiers;
                self.pressed_at_ms = now_ms;
                self.last_repeat_ms = now_ms;
            }
            EventKind::KeyUp => {
                if self.active_code == Some(ev.code) {
                    self.active_code = None;
                }
            }
            EventKind::InputDisconnect => {
                // Immediately release stuck key on disconnect!
                self.active_code = None;
                self.modifiers = 0;
            }
            _ => {}
        }
    }

    pub fn poll_repeat(&mut self, now_ms: u32) -> Option<GuiEvent> {
        let code = self.active_code?;
        if now_ms.wrapping_sub(self.pressed_at_ms) < self.delay_ms {
            return None;
        }
        if now_ms.wrapping_sub(self.last_repeat_ms) >= self.interval_ms {
            self.last_repeat_ms = now_ms;
            return Some(GuiEvent::key_repeat(code, self.modifiers));
        }
        None
    }

    pub const fn is_active(&self) -> bool {
        self.active_code.is_some()
    }
}

/// Regression-qualified IME engines (Phase 9 `imejp.xsv` / `imevi.xsv`).
/// `LittleIME` is intentionally excluded pending independent qualification.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum ImeMode {
    Direct = 0,
    JpSkk = 1,
    ViTelex = 2,
}

impl ImeMode {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Direct => "A",
            Self::JpSkk => "あ",
            Self::ViTelex => "Vi",
        }
    }

    pub const fn next(self) -> Self {
        match self {
            Self::Direct => Self::JpSkk,
            Self::JpSkk => Self::ViTelex,
            Self::ViTelex => Self::Direct,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImeOutcome {
    Consumed,
    Committed,
    Cancelled,
    Passthrough,
}

/// Fixed-capacity IME composition & candidate bar state (zero alloc).
pub struct ImeController {
    pub mode: ImeMode,
    preedit: [u8; 64],
    preedit_len: usize,
    romaji: [u8; 8],
    romaji_len: usize,
    committed: [u8; 64],
    committed_len: usize,
    candidates: [[u8; 24]; 4],
    candidate_lens: [u8; 4],
    candidate_count: u8,
    selected_candidate: u8,
}

impl ImeController {
    pub const fn new() -> Self {
        Self {
            mode: ImeMode::Direct,
            preedit: [0; 64],
            preedit_len: 0,
            romaji: [0; 8],
            romaji_len: 0,
            committed: [0; 64],
            committed_len: 0,
            candidates: [[0; 24]; 4],
            candidate_lens: [0; 4],
            candidate_count: 0,
            selected_candidate: 0,
        }
    }

    pub fn cycle_mode(&mut self) -> ImeMode {
        self.cancel();
        self.mode = self.mode.next();
        self.mode
    }

    pub fn preedit_str(&self) -> &str {
        self.preedit
            .get(..self.preedit_len)
            .and_then(|s| core::str::from_utf8(s).ok())
            .unwrap_or("")
    }

    pub fn take_committed(&mut self, out: &mut [u8]) -> usize {
        let n = self.committed_len.min(out.len());
        if let (Some(dst), Some(src)) = (out.get_mut(..n), self.committed.get(..n)) {
            for (d, &s) in dst.iter_mut().zip(src.iter()) {
                *d = s;
            }
        }
        self.committed_len = 0;
        n
    }

    pub const fn candidate_count(&self) -> u8 {
        self.candidate_count
    }

    pub const fn selected_candidate(&self) -> u8 {
        self.selected_candidate
    }

    pub fn candidate_str(&self, idx: usize) -> &str {
        if idx >= self.candidate_count as usize {
            return "";
        }
        let Some(&len) = self.candidate_lens.get(idx) else {
            return "";
        };
        self.candidates
            .get(idx)
            .and_then(|row| row.get(..len as usize))
            .and_then(|s| core::str::from_utf8(s).ok())
            .unwrap_or("")
    }

    pub fn has_preedit(&self) -> bool {
        self.preedit_len > 0 || self.romaji_len > 0
    }

    pub fn cancel(&mut self) {
        self.preedit_len = 0;
        self.romaji_len = 0;
        self.candidate_count = 0;
        self.selected_candidate = 0;
    }

    /// Partial commit of the first `max_chars` characters of preedit (A3 requirement).
    pub fn commit_partial(&mut self, max_chars: usize) -> ImeOutcome {
        if self.preedit_len == 0 || max_chars == 0 {
            return ImeOutcome::Passthrough;
        }
        let mut split_at = 0usize;
        let mut count = 0usize;
        if let Ok(s) = core::str::from_utf8(&self.preedit[..self.preedit_len]) {
            for ch in s.chars() {
                if count >= max_chars {
                    break;
                }
                split_at += ch.len_utf8();
                count += 1;
            }
        }
        if split_at == 0 {
            return ImeOutcome::Passthrough;
        }
        let mut tmp = [0u8; 64];
        tmp[..split_at].copy_from_slice(&self.preedit[..split_at]);
        self.push_commit_bytes(&tmp[..split_at]);
        let rem = self.preedit_len - split_at;
        for i in 0..rem {
            self.preedit[i] = self.preedit[split_at + i];
        }
        self.preedit_len = rem;
        self.candidate_count = 0;
        self.selected_candidate = 0;
        ImeOutcome::Committed
    }

    pub fn feed_key(&mut self, ev: GuiEvent) -> ImeOutcome {
        if !matches!(ev.kind, EventKind::KeyDown | EventKind::KeyRepeat) {
            return ImeOutcome::Passthrough;
        }
        if decode_global_action(ev) == GlobalAction::ImeCycle {
            self.cycle_mode();
            return ImeOutcome::Consumed;
        }
        match ev.code {
            key::ESC if self.has_preedit() => {
                self.cancel();
                return ImeOutcome::Cancelled;
            }
            key::BACKSPACE if self.has_preedit() => {
                if self.romaji_len > 0 {
                    self.romaji_len -= 1;
                } else if self.preedit_len > 0 {
                    // Trim last UTF-8 char boundary safely.
                    let mut new_len = self.preedit_len - 1;
                    while new_len > 0 && (self.preedit[new_len] & 0xC0) == 0x80 {
                        new_len -= 1;
                    }
                    self.preedit_len = new_len;
                    self.candidate_count = 0;
                }
                return ImeOutcome::Consumed;
            }
            key::ENTER if self.has_preedit() => {
                if self.candidate_count > 0 {
                    let idx = self.selected_candidate as usize;
                    let len = self.candidate_lens[idx] as usize;
                    let mut tmp = [0u8; 24];
                    tmp[..len].copy_from_slice(&self.candidates[idx][..len]);
                    self.push_commit_bytes(&tmp[..len]);
                } else {
                    let mut tmp = [0u8; 64];
                    let len = self.preedit_len;
                    tmp[..len].copy_from_slice(&self.preedit[..len]);
                    self.push_commit_bytes(&tmp[..len]);
                    let rlen = self.romaji_len;
                    let mut rtmp = [0u8; 8];
                    rtmp[..rlen].copy_from_slice(&self.romaji[..rlen]);
                    self.push_commit_bytes(&rtmp[..rlen]);
                }
                self.cancel();
                return ImeOutcome::Committed;
            }
            key::SPACE if self.mode == ImeMode::JpSkk && self.preedit_len > 0 => {
                if self.candidate_count == 0 {
                    self.populate_skk_candidates();
                } else {
                    self.selected_candidate = (self.selected_candidate + 1) % self.candidate_count;
                }
                return ImeOutcome::Consumed;
            }
            _ => {}
        }

        if (0x20..=0x7E).contains(&ev.code) && (ev.modifiers & MOD_CTRL) == 0 {
            let b = ev.code as u8;
            match self.mode {
                ImeMode::Direct => {
                    self.push_commit_bytes(&[b]);
                    return ImeOutcome::Committed;
                }
                ImeMode::JpSkk => return self.feed_jp_skk(b),
                ImeMode::ViTelex => return self.feed_vi_telex(b),
            }
        }
        ImeOutcome::Passthrough
    }

    fn feed_jp_skk(&mut self, b: u8) -> ImeOutcome {
        let lower = b.to_ascii_lowercase();
        if !lower.is_ascii_alphabetic() {
            self.push_preedit_str(core::str::from_utf8(&[b]).unwrap_or(""));
            return ImeOutcome::Consumed;
        }
        if self.romaji_len < self.romaji.len() {
            self.romaji[self.romaji_len] = lower;
            self.romaji_len += 1;
        }
        let kana: Option<&str> = match &self.romaji[..self.romaji_len] {
            b"a" => Some("あ"),
            b"i" => Some("い"),
            b"u" => Some("う"),
            b"e" => Some("え"),
            b"o" => Some("お"),
            b"ka" => Some("か"),
            b"ki" => Some("き"),
            b"ku" => Some("く"),
            b"ke" => Some("け"),
            b"ko" => Some("こ"),
            b"ni" => Some("に"),
            b"ho" => Some("ほ"),
            b"nn" => Some("ん"),
            b"go" => Some("ご"),
            b"to" => Some("と"),
            b"me" => Some("め"),
            b"mo" => Some("も"),
            _ => None,
        };
        if let Some(k) = kana {
            self.romaji_len = 0;
            self.push_preedit_str(k);
        } else if self.romaji_len >= 2 && self.romaji[0] == b'n' && self.romaji[1] != b'n' {
            let second = self.romaji[1];
            self.romaji[0] = second;
            self.romaji_len = 1;
            self.push_preedit_str("ん");
        }
        ImeOutcome::Consumed
    }

    fn populate_skk_candidates(&mut self) {
        let list: &[&str] = match self.preedit_str() {
            "にほんご" => &["日本語", "にほんご", "ニホンゴ"],
            "とけい" => &["時計", "とけい"],
            "めも" => &["メモ", "めも"],
            _ => &[self.preedit_str()],
        };
        let mut count = 0u8;
        let mut copy_buf = [[0u8; 24]; 4];
        let mut copy_lens = [0u8; 4];
        for (i, &cand) in list.iter().take(4).enumerate() {
            let b = cand.as_bytes();
            let n = b.len().min(24);
            copy_buf[i][..n].copy_from_slice(&b[..n]);
            copy_lens[i] = n as u8;
            count += 1;
        }
        self.candidates = copy_buf;
        self.candidate_lens = copy_lens;
        self.candidate_count = count;
        self.selected_candidate = 0;
    }

    fn feed_vi_telex(&mut self, b: u8) -> ImeOutcome {
        if b == b' ' {
            let mut tmp = [0u8; 64];
            let len = self.preedit_len;
            tmp[..len].copy_from_slice(&self.preedit[..len]);
            self.push_commit_bytes(&tmp[..len]);
            self.push_commit_bytes(b" ");
            self.cancel();
            return ImeOutcome::Committed;
        }
        let lower = b.to_ascii_lowercase();
        // Check last char for Telex vowel/tone composition.
        if self.preedit_len > 0 {
            let mut last_start = self.preedit_len - 1;
            while last_start > 0 && (self.preedit[last_start] & 0xC0) == 0x80 {
                last_start -= 1;
            }
            if let Ok(last) = core::str::from_utf8(&self.preedit[last_start..self.preedit_len]) {
                let replacement: Option<&str> = match (last, lower) {
                    ("a", b'a') => Some("â"),
                    ("a", b'w') => Some("ă"),
                    ("e", b'e') => Some("ê"),
                    ("o", b'o') => Some("ô"),
                    ("o", b'w') => Some("ơ"),
                    ("u", b'w') => Some("ư"),
                    ("d", b'd') => Some("đ"),
                    ("a", b's') => Some("á"),
                    ("a", b'f') => Some("à"),
                    ("a", b'r') => Some("ả"),
                    ("a", b'x') => Some("ã"),
                    ("a", b'j') => Some("ạ"),
                    ("ă", b's') => Some("ắ"),
                    ("ă", b'j') => Some("ặ"),
                    ("â", b's') => Some("ấ"),
                    ("â", b'j') => Some("ậ"),
                    ("ê", b's') => Some("ế"),
                    ("ê", b'j') => Some("ệ"),
                    ("ô", b's') => Some("ố"),
                    ("ơ", b'r') => Some("ở"),
                    ("ư", b'j') => Some("ự"),
                    ("e", b's') => Some("é"),
                    ("o", b's') => Some("ó"),
                    _ => None,
                };
                if let Some(rep) = replacement {
                    self.preedit_len = last_start;
                    self.push_preedit_str(rep);
                    return ImeOutcome::Consumed;
                }
            }
        }
        self.push_preedit_str(core::str::from_utf8(&[b]).unwrap_or(""));
        ImeOutcome::Consumed
    }

    fn push_preedit_str(&mut self, s: &str) {
        let b = s.as_bytes();
        let rem = self.preedit.len().saturating_sub(self.preedit_len);
        let n = b.len().min(rem);
        self.preedit[self.preedit_len..self.preedit_len + n].copy_from_slice(&b[..n]);
        self.preedit_len += n;
    }

    fn push_commit_bytes(&mut self, b: &[u8]) {
        let rem = self.committed.len().saturating_sub(self.committed_len);
        let n = b.len().min(rem);
        self.committed[self.committed_len..self.committed_len + n].copy_from_slice(&b[..n]);
        self.committed_len += n;
    }
}

impl Default for ImeController {
    fn default() -> Self {
        Self::new()
    }
}
