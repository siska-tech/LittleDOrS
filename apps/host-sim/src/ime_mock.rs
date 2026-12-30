//! Host stand-in for the Core's foreground IME supervisor and an engine
//! (APP-14). It follows the supervisor contract of `ime_product.rs`:
//! exact request lengths, the focus check, STATUS/SELECT answered at once,
//! every other request queued (`BUSY`) and answered when the same bytes come
//! again, records re-sent until ACK. The conversion itself is a small table:
//! this is a test double for the adapter, not LittleIME. The real engines
//! are exercised in the RP2350 model (IME-QUALIFICATION.md).
use littledors_sdk::ime as w;
use littledors_sdk::text::{self, Kind};
use littledors_sdk::{BUSY, DEPENDENCY, INVALID, IO, NOT_FOUND, UNSUPPORTED};
use std::collections::VecDeque;

const ROMAJI: &[(&str, &str)] = &[
    ("kya", "きゃ"), ("sha", "しゃ"), ("cha", "ちゃ"),
    ("ka", "か"), ("ki", "き"), ("ku", "く"), ("ke", "け"), ("ko", "こ"),
    ("ja", "じゃ"), ("ji", "じ"), ("zu", "ず"), ("da", "だ"), ("de", "で"), ("do", "ど"),
    ("ga", "が"), ("gi", "ぎ"), ("gu", "ぐ"), ("ge", "げ"), ("go", "ご"),
    ("sa", "さ"), ("shi", "し"), ("si", "し"), ("su", "す"), ("se", "せ"), ("so", "そ"),
    ("ta", "た"), ("chi", "ち"), ("tsu", "つ"), ("te", "て"), ("to", "と"),
    ("na", "な"), ("ni", "に"), ("nu", "ぬ"), ("ne", "ね"), ("no", "の"),
    ("ha", "は"), ("hi", "ひ"), ("fu", "ふ"), ("he", "へ"), ("ho", "ほ"),
    ("ma", "ま"), ("mi", "み"), ("mu", "む"), ("me", "め"), ("mo", "も"),
    ("ya", "や"), ("yu", "ゆ"), ("yo", "よ"),
    ("ra", "ら"), ("ri", "り"), ("ru", "る"), ("re", "れ"), ("ro", "ろ"),
    ("wa", "わ"), ("wo", "を"), ("nn", "ん"),
    ("a", "あ"), ("i", "い"), ("u", "う"), ("e", "え"), ("o", "お"),
];

const DICTIONARY: &[(&str, &[&str])] = &[
    ("にほんご", &["日本語", "にほんご", "ニホンゴ"]),
    ("かんじ", &["漢字", "感じ", "幹事", "かんじ"]),
    ("にほん", &["日本", "二本", "にほん"]),
    ("ご", &["語", "後", "ご"]),
];

fn katakana(s: &str) -> String {
    s.chars().map(|c| if ('ぁ'..='ゖ').contains(&c) { char::from_u32(c as u32 + 0x60).unwrap() } else { c }).collect()
}

/// Kana for a romaji string; what does not convert yet stays as letters.
fn kana(raw: &str) -> String {
    let mut out = String::new();
    let b = raw.as_bytes();
    let mut i = 0;
    while i < b.len() {
        // "n" before a consonant other than y, or a doubled consonant.
        if !b[i].is_ascii() {
            let c = raw[i..].chars().next().unwrap();
            out.push(c);
            i += c.len_utf8();
            continue;
        }
        if b[i] == b'n' && i + 1 < b.len() && !b"aiueoyn".contains(&b[i + 1]) {
            out.push('ん');
            i += 1;
            continue;
        }
        if i + 1 < b.len() && b[i] == b[i + 1] && !b"aiueon".contains(&b[i]) {
            out.push('っ');
            i += 1;
            continue;
        }
        match ROMAJI.iter().find(|(r, _)| raw[i..].starts_with(r)) {
            Some((r, k)) => {
                out.push_str(k);
                i += r.len();
            }
            None => {
                // Not romaji (kana kept after a partial commit, a digit...).
                let c = raw[i..].chars().next().unwrap();
                out.push(c);
                i += c.len_utf8();
            }
        }
    }
    out
}

fn telex(word: &str) -> String {
    let mut chars: Vec<char> = Vec::new();
    for c in word.chars() {
        let last = chars.last().copied();
        let merged = match (last, c) {
            (Some('a'), 'a') => Some('â'),
            (Some('e'), 'e') => Some('ê'),
            (Some('o'), 'o') => Some('ô'),
            (Some('d'), 'd') => Some('đ'),
            (Some('a'), 'w') => Some('ă'),
            (Some('o'), 'w') => Some('ơ'),
            (Some('u'), 'w') => Some('ư'),
            _ => None,
        };
        if let Some(m) = merged {
            *chars.last_mut().unwrap() = m;
            continue;
        }
        let tone = match c {
            's' => 0,
            'f' => 1,
            'r' => 2,
            'x' => 3,
            'j' => 4,
            _ => usize::MAX,
        };
        const TONED: &[(char, [char; 5])] = &[
            ('a', ['á', 'à', 'ả', 'ã', 'ạ']),
            ('e', ['é', 'è', 'ẻ', 'ẽ', 'ẹ']),
            ('i', ['í', 'ì', 'ỉ', 'ĩ', 'ị']),
            ('o', ['ó', 'ò', 'ỏ', 'õ', 'ọ']),
            ('u', ['ú', 'ù', 'ủ', 'ũ', 'ụ']),
            ('ê', ['ế', 'ề', 'ể', 'ễ', 'ệ']),
            ('ô', ['ố', 'ồ', 'ổ', 'ỗ', 'ộ']),
            ('â', ['ấ', 'ầ', 'ẩ', 'ẫ', 'ậ']),
        ];
        let vowels: Vec<usize> = (0..chars.len()).filter(|&i| TONED.iter().any(|(v, _)| *v == chars[i])).collect();
        if tone != usize::MAX && !vowels.is_empty() {
            // A marked vowel takes the tone; else the first of a final pair.
            let at = vowels
                .iter()
                .copied()
                .find(|&i| "êôâ".contains(chars[i]))
                .unwrap_or(if vowels.len() >= 2 && *vowels.last().unwrap() == chars.len() - 1 { vowels[vowels.len() - 2] } else { *vowels.last().unwrap() });
            let (_, marks) = TONED.iter().find(|(v, _)| *v == chars[at]).unwrap();
            chars[at] = marks[tone];
            continue;
        }
        chars.push(c);
    }
    chars.into_iter().collect()
}

struct Record {
    frames: Vec<Vec<u8>>,
    next: usize,
    sequence: u32,
}

#[derive(Default)]
struct Jp {
    raw: String,
    katakana: bool,
    candidates: Vec<String>,
    selected: usize,
    /// The clause keys were used: only this part is converted further.
    clause: Option<(usize, usize)>,
}

impl Jp {
    fn reading(&self) -> String {
        let k = kana(&self.raw);
        if self.katakana { katakana(&k) } else { k }
    }
    fn shown(&self) -> String {
        if self.candidates.is_empty() { self.reading() } else { self.candidates[self.selected].clone() }
    }
}

pub struct MockIme {
    pub focus: u32,
    /// Engine id the supervisor runs (0: none).
    engine: u32,
    preference: u32,
    generation: u32,
    selecting: bool,
    session: u32,
    next_session: u32,
    mailbox: Option<(u32, Vec<u8>)>,
    outbox: VecDeque<Record>,
    sequence: u32,
    jp: Jp,
    vi: String,
    pass: bool,
    no_room: bool,
    /// An engine from before `extension_focus`.
    pub no_focus: bool,
    /// Turns the dictionary still needs before it can be used, and until it
    /// is verified to the end (counted down by EXTENSION_CAPS).
    pub verify: u32,
    pub audit: u32,
    /// Fault: the verification finds the dictionary broken at its end.
    pub broken: bool,
    /// The JP engine is SD-backed (Stage 4D `imejp-sd.xsv`).
    pub sd_backed: bool,
    /// Fault: the SD dictionary is gone (the Core answers IO).
    pub sd_gone: bool,
    /// Fault: the service was quarantined after a crash (DEPENDENCY).
    pub quarantined: bool,
    /// Fault: the next POLL returns a corrupt record.
    pub corrupt_next: bool,
    /// OPEN answers BUSY this many times (an SD dictionary being checked).
    pub open_turns: u32,
    /// Fault: the engine cannot be installed (STATUS reports state 3).
    pub refuse_select: bool,
    /// Reading limit of the engine, in bytes (Text ABI record size).
    pub limit: usize,
    /// Requests seen (op, accepted).
    pub calls: Vec<(u32, i32)>,
    /// Extension actions carried out (ExtensionAction ids).
    pub extensions: Vec<u8>,
    /// Extension actions the engine turns down.
    pub decline: Vec<u8>,
}

impl MockIme {
    pub fn new() -> Self {
        Self {
            focus: 7,
            engine: 0,
            preference: 0,
            generation: 0,
            selecting: false,
            session: 0,
            next_session: 0,
            mailbox: None,
            outbox: VecDeque::new(),
            sequence: 0,
            jp: Jp::default(),
            vi: String::new(),
            pass: false,
            no_room: false,
            no_focus: false,
            verify: 0,
            audit: 0,
            broken: false,
            sd_backed: true,
            sd_gone: false,
            quarantined: false,
            corrupt_next: false,
            open_turns: 0,
            refuse_select: false,
            limit: text::TEXT_BYTES,
            calls: Vec::new(),
            extensions: Vec::new(),
            decline: Vec::new(),
        }
    }

    pub fn engine(&self) -> u32 {
        self.engine
    }

    pub fn pending_records(&self) -> usize {
        self.outbox.len()
    }

    fn record(&mut self, kind: Kind, body: &str) {
        self.sequence += 1;
        let caret = if kind == Kind::Preedit { body.len() as u16 } else { 0 };
        let mut frames = Vec::new();
        let mut offset = 0u16;
        loop {
            // The SDK encoder: the same frames an engine sends.
            let mut frame = [0u8; text::FRAME_BYTES];
            let n = text::encode(kind, self.focus, self.sequence, body, caret, offset, &mut frame).expect("mock frame");
            let payload = u16::from_le_bytes([frame[16], frame[17]]);
            frames.push(frame[..n].to_vec());
            offset += payload;
            if usize::from(offset) >= body.len() {
                break;
            }
        }
        self.outbox.push_back(Record { frames, next: 0, sequence: self.sequence });
    }

    fn preedit(&mut self) {
        let shown = if self.engine == w::VI_SERVICE { telex(&self.vi) } else { self.jp.shown() };
        self.record(Kind::Preedit, &shown);
    }

    fn submit(&mut self, action: w::Action, c: char) {
        use w::Action::*;
        if self.engine == w::VI_SERVICE {
            match action {
                Insert if c.is_ascii_alphabetic() => {
                    self.vi.push(c);
                    self.preedit();
                }
                Insert => {
                    if self.vi.is_empty() {
                        self.pass = true;
                    } else {
                        let word = telex(&std::mem::take(&mut self.vi)) + &c.to_string();
                        self.record(Kind::Commit, &word);
                    }
                }
                Accept | Convert if !self.vi.is_empty() => {
                    let word = telex(&std::mem::take(&mut self.vi));
                    self.record(Kind::Commit, &word);
                }
                Backspace if !self.vi.is_empty() => {
                    self.vi.pop();
                    self.preedit();
                }
                Escape if !self.vi.is_empty() => {
                    self.vi.clear();
                    self.record(Kind::Cancel, "");
                }
                _ => self.pass = true,
            }
            return;
        }
        let jp = &mut self.jp;
        match action {
            Insert if jp.raw.is_empty() && !c.is_ascii_alphabetic() && c != '-' => self.pass = true,
            Insert => {
                if !jp.candidates.is_empty() {
                    let text = jp.shown();
                    *jp = Jp::default();
                    self.record(Kind::Commit, &text);
                }
                let jp = &mut self.jp;
                let mut raw = jp.raw.clone();
                raw.push(c.to_ascii_lowercase());
                if kana(&raw).len() > self.limit {
                    self.no_room = true; // as imejp-sd.xsv: NO_RESOURCE, unchanged
                    return;
                }
                jp.raw = raw;
                self.preedit();
            }
            Backspace if !jp.candidates.is_empty() => {
                jp.candidates.clear();
                jp.clause = None;
                self.preedit();
            }
            Backspace => {
                jp.raw.pop();
                self.preedit();
            }
            Convert if !jp.raw.is_empty() => {
                if jp.candidates.is_empty() {
                    let reading = kana(&jp.raw);
                    jp.candidates = match DICTIONARY.iter().find(|(r, _)| *r == reading) {
                        Some((_, list)) => list.iter().map(|s| s.to_string()).collect(),
                        None => vec![reading.clone(), katakana(&reading)],
                    };
                    jp.selected = 0;
                } else {
                    jp.selected = (jp.selected + 1) % jp.candidates.len();
                }
                self.preedit();
            }
            Previous if !jp.candidates.is_empty() => {
                jp.selected = (jp.selected + jp.candidates.len() - 1) % jp.candidates.len();
                self.preedit();
            }
            Accept if !jp.raw.is_empty() => {
                let text = jp.shown();
                *jp = Jp::default();
                self.record(Kind::Commit, &text);
            }
            Escape if !jp.candidates.is_empty() => {
                jp.candidates.clear();
                jp.clause = None;
                self.preedit();
            }
            Escape if !jp.raw.is_empty() => {
                *jp = Jp::default();
                self.record(Kind::Cancel, "");
            }
            Katakana => {
                jp.katakana = true;
                if !jp.raw.is_empty() {
                    self.preedit();
                }
            }
            Kana => {
                jp.katakana = false;
                if !jp.raw.is_empty() {
                    self.preedit();
                }
            }
            _ => self.pass = true,
        }
    }

    fn extension(&mut self, action: u8) {
        let jp = &mut self.jp;
        match action {
            // CommitPrefix: the first character of the conversion is final,
            // the rest of the reading continues as a new reading.
            4 if !jp.candidates.is_empty() => {
                let shown = jp.shown();
                let first: String = shown.chars().take(1).collect();
                let reading = kana(&jp.raw);
                let rest: String = reading.chars().skip(2).collect();
                *jp = Jp::default();
                jp.raw = rest.clone(); // already kana: shown as is
                self.record(Kind::Commit, &first);
                self.record(Kind::Preedit, &rest);
            }
            // NextClause / PreviousClause: the first character, then the rest.
            2 | 8 if !jp.candidates.is_empty() => {
                let shown = jp.shown();
                let cut = shown.chars().next().map_or(0, char::len_utf8);
                jp.clause = Some(if jp.clause == Some((0, cut)) { (cut, shown.len()) } else { (0, cut) });
                self.preedit();
            }
            // WholeExact / ClauseExact: the reading itself.
            5 | 6 => {
                jp.candidates.clear();
                jp.clause = None;
                self.preedit();
            }
            _ => self.preedit(),
        }
    }

    /// One foreground request, as `ime_product::app` answers it.
    pub fn call(&mut self, op: u32, input: &[u8], out: &mut [u8]) -> Result<usize, i32> {
        let r = self.call_inner(op, input, out);
        self.calls.push((op, r.map_or_else(|e| e, |n| n as i32)));
        r
    }

    fn call_inner(&mut self, op: u32, input: &[u8], out: &mut [u8]) -> Result<usize, i32> {
        let length = match op {
            w::DISCOVER => 0,
            w::ENUM | w::STATUS => 4,
            w::SELECT | w::ENGINE_CAPS | w::OPEN | w::EXTENSION_CAPS => 8,
            w::SUBMIT | w::EXTENSION_ACTION | w::EXTENSION_RANGE => 20,
            w::ACK => 16,
            w::POLL | w::CANCEL | w::CLOSE | w::CANDIDATE_POSITION => 12,
            _ => return Err(UNSUPPORTED),
        };
        if input.len() != length || out.len() > 64 {
            return Err(INVALID);
        }
        let word = |at: usize| u32::from_le_bytes(input[at..at + 4].try_into().unwrap());
        if word(0) != self.focus {
            return Err(INVALID);
        }
        if self.sd_gone && self.sd_backed && self.engine == w::JP_SERVICE && !matches!(op, w::STATUS | w::SELECT) {
            return Err(IO);
        }
        if op == w::STATUS {
            let active = !self.selecting && !self.quarantined && self.engine != 0;
            let mut status = [0u8; 16];
            if active {
                status[..4].copy_from_slice(&self.engine.to_le_bytes());
                status[8..12].copy_from_slice(&self.generation.to_le_bytes());
            }
            status[4..8].copy_from_slice(&self.preference.to_le_bytes());
            status[12] = if self.quarantined { 4 } else if self.selecting { 1 } else if active { 2 } else if self.refuse_select && self.preference != 0 { 3 } else { 0 };
            if self.selecting {
                // The supervisor finishes the selection on its next turn.
                self.selecting = false;
            }
            return copy(out, &status);
        }
        if self.quarantined {
            return Err(DEPENDENCY);
        }
        if self.selecting {
            // The supervisor finishes a selection on its own next turn.
            self.selecting = false;
            return Err(BUSY);
        }
        if op == w::SELECT {
            let id = word(4);
            if !matches!(id, 0 | w::JP_SERVICE | w::VI_SERVICE) {
                return Err(NOT_FOUND);
            }
            if id != self.engine {
                self.preference = id;
                self.engine = if self.refuse_select { 0 } else { id };
                self.mailbox = None;
                self.generation += 1;
                self.session = 0;
                self.outbox.clear();
                self.jp = Jp::default();
                self.vi.clear();
                self.selecting = true;
            }
            return Ok(0);
        }
        if self.engine == 0 || word(4) != self.generation {
            return Err(INVALID);
        }
        if length >= 12 && op != w::OPEN && (self.session == 0 || word(8) != self.session) {
            return Err(INVALID);
        }
        if op == w::OPEN && self.open_turns != 0 {
            self.open_turns -= 1;
            return Err(BUSY);
        }
        // The mailbox: a new request is queued, the same bytes get the answer.
        let request = (op, input.to_vec());
        if self.mailbox.as_ref() != Some(&request) {
            if self.mailbox.is_some() {
                return Err(BUSY);
            }
            self.mailbox = Some(request);
            return Err(BUSY);
        }
        self.mailbox = None;
        match op {
            w::OPEN => {
                // A new session: what the old one had not taken is dropped.
                self.outbox.clear();
                self.jp = Jp::default();
                self.vi.clear();
                self.next_session += 1;
                self.session = self.next_session;
                copy(out, &self.session.to_le_bytes())
            }
            w::EXTENSION_CAPS => {
                if self.engine != w::JP_SERVICE {
                    return Err(UNSUPPORTED);
                }
                if self.session != 0 {
                    if self.verify != 0 { self.verify -= 1 } else { self.audit = self.audit.saturating_sub(1) }
                    if self.broken && self.verify + self.audit == 0 {
                        return Err(IO);
                    }
                }
                let pending = u32::from(self.verify != 0) << 6 | u32::from(self.verify + self.audit != 0) << 7;
                let flags: u32 = 1 | 2 | 4 | 8 | if self.sd_backed { 1 << 5 | pending } else { 0 };
                let mut caps = [b'I', b'M', b'X', b'P', 1, 0, 12, 20, 0, 0, 0, 0, 12, 0, 0, 0];
                caps[8..12].copy_from_slice(&flags.to_le_bytes());
                copy(out, &caps)
            }
            w::SUBMIT => {
                let (action, c, _) = w::decode_action(input)?;
                self.no_room = false;
                if self.verify != 0 && matches!(action, w::Action::Convert | w::Action::Previous) {
                    self.verify -= 1;
                    if self.broken && self.verify + self.audit == 0 {
                        return Err(IO);
                    }
                    return Err(BUSY);
                }
                self.submit(action, c);
                if self.no_room {
                    return Err(littledors_sdk::NO_RESOURCE);
                }
                Ok(0)
            }
            w::EXTENSION_ACTION => {
                self.extensions.push(input[17]);
                if self.decline.contains(&input[17]) {
                    return Err(littledors_sdk::INVALID);
                }
                self.extension(input[17]);
                Ok(0)
            }
            w::POLL => {
                if std::mem::take(&mut self.corrupt_next) {
                    let mut bad = [0u8; 24];
                    bad[0] = 1;
                    bad[2] = 1;
                    bad[4..8].copy_from_slice(&self.focus.to_le_bytes());
                    bad[8] = 99;
                    bad[16] = 4;
                    bad[20..24].copy_from_slice(&[0xff, 0xfe, 0x80, 0x80]); // not UTF-8
                    return copy(out, &bad);
                }
                if std::mem::take(&mut self.pass) && self.outbox.is_empty() {
                    return Ok(1);
                }
                let Some(record) = self.outbox.front_mut() else { return Ok(0) };
                let i = record.next.min(record.frames.len() - 1);
                record.next += 1;
                let frame = record.frames[i].clone();
                copy(out, &frame)
            }
            w::ACK => {
                let sequence = word(12);
                if self.outbox.front().is_some_and(|r| r.sequence == sequence) {
                    self.outbox.pop_front();
                }
                Ok(0)
            }
            w::CANCEL => {
                self.outbox.clear();
                self.jp = Jp::default();
                self.vi.clear();
                self.record(Kind::Cancel, "");
                Ok(0)
            }
            w::EXTENSION_RANGE => {
                let jp = &self.jp;
                if self.no_focus || input[16..18] != [1, 1] || jp.candidates.is_empty() {
                    return Err(INVALID);
                }
                let (a, b) = jp.clause.unwrap_or((0, jp.shown().len()));
                let (n, of) = if jp.clause.is_some() { (0, 0) } else { (jp.selected + 1, jp.candidates.len()) };
                copy(out, &[a as u8, b as u8, n as u8, of as u8])
            }
            w::CANDIDATE_POSITION => {
                let jp = &self.jp;
                if jp.candidates.is_empty() {
                    return copy(out, &[0, 0, 0, 0]);
                }
                copy(out, &[jp.selected as u8 + 1, jp.candidates.len() as u8, 0, 0])
            }
            _ => Ok(0),
        }
    }
}

impl Default for MockIme {
    fn default() -> Self {
        Self::new()
    }
}

fn copy(out: &mut [u8], bytes: &[u8]) -> Result<usize, i32> {
    if out.len() < bytes.len() {
        return Err(INVALID);
    }
    out[..bytes.len()].copy_from_slice(bytes);
    Ok(bytes.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tables() {
        assert_eq!(kana("nihongo"), "にほんご");
        assert_eq!(kana("kanji"), "かんじ");
        assert_eq!(telex("chaof"), "chào");
        assert_eq!(telex("vieejt"), "việt");
        assert_eq!(telex("xin"), "xin");
    }
}
