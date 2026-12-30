use ime::Action;
use littledors_sdk::{BUSY, INVALID, NO_RESOURCE, UNSUPPORTED, ime, text};

pub mod dictionary;
use dictionary::{Dictionary, Progress};

pub trait Media: dictionary::Media {
    fn size(&mut self) -> Result<u32, i32>;
    fn close(&mut self) -> Result<(), i32>;
}

#[derive(Clone, Copy)]
struct Bytes<const N: usize> {
    bytes: [u8; N],
    len: usize,
}

impl<const N: usize> Bytes<N> {
    const fn new() -> Self {
        Self {
            bytes: [0; N],
            len: 0,
        }
    }

    fn text(&self) -> &str {
        // Only valid UTF-8 prefixes are written by append or retained by pop.
        unsafe { core::str::from_utf8_unchecked(&self.bytes[..self.len]) }
    }

    fn append(&mut self, value: &str) -> Result<(), i32> {
        let end = self.len + value.len();
        self.bytes
            .get_mut(self.len..end)
            .ok_or(NO_RESOURCE)?
            .copy_from_slice(value.as_bytes());
        self.len = end;
        Ok(())
    }

    fn push(&mut self, ch: char) -> Result<(), i32> {
        self.append(ch.encode_utf8(&mut [0; 4]))
    }

    fn pop(&mut self) {
        if let Some(last) = self.text().chars().next_back() {
            self.len -= last.len_utf8();
        }
    }
}

#[derive(Clone, Copy)]
struct Reading {
    stem: Bytes<48>,
    okuri: Bytes<24>,
    marker: Option<char>,
    roma: Bytes<4>,
    reading: bool,
    katakana: bool,
    direct: bool,
    literal: bool,
}

impl Reading {
    const fn new() -> Self {
        Self {
            stem: Bytes::new(),
            okuri: Bytes::new(),
            marker: None,
            roma: Bytes::new(),
            reading: false,
            katakana: false,
            direct: false,
            literal: false,
        }
    }

    fn clear(&mut self) {
        *self = Self {
            katakana: self.katakana,
            direct: self.direct,
            ..Self::new()
        };
    }

    fn kana(&mut self, value: &str) -> Result<(), i32> {
        if self.marker.is_some() {
            self.okuri.append(value)
        } else {
            self.stem.append(value)
        }
    }

    fn push(&mut self, ch: char, shift: bool) -> Result<(), i32> {
        if ch == '\'' && matches!(self.roma.text(), "n" | "nn") {
            return self.flush();
        }
        if matches!(ch, '\u{3099}' | '\u{309a}') {
            self.flush()?;
            let kana = if self.marker.is_some() {
                self.okuri.text().chars().next_back()
            } else {
                self.stem.text().chars().next_back()
            };
            if let Some(voice) = kana.and_then(|base| voiced(base, ch == '\u{309a}')) {
                if self.marker.is_some() {
                    self.okuri.pop();
                } else {
                    self.stem.pop();
                }
                return self.kana(voice.encode_utf8(&mut [0; 4]));
            }
            return self.kana(if ch == '\u{3099}' { "゛" } else { "゜" });
        }
        if !ch.is_ascii_alphabetic() {
            self.flush()?;
            let symbol = match ch {
                '-' => 'ー',
                ',' => '、',
                '.' => '。',
                '[' => '「',
                ']' => '」',
                _ => ch,
            };
            return self.kana(symbol.encode_utf8(&mut [0; 4]));
        }
        let key = ch.to_ascii_lowercase();
        if shift || ch.is_ascii_uppercase() {
            self.flush()?;
            if self.reading && self.stem.len != 0 && self.marker.is_none() && !is_vowel(key) {
                self.marker = Some(key);
            }
            self.reading = true;
        }
        self.roma.push(key)?;
        while self.roma.len != 0 {
            let bytes = self.roma.text().as_bytes();
            let c = bytes[0];
            let n = match bytes {
                [b'n', b'\''] => Some(("ん", 2)),
                [b'n', b'n', next] if is_vowel(char::from(*next)) || *next == b'y' => {
                    Some(("ん", 1))
                }
                [b'n', b'n', ..] if bytes.len() >= 3 => Some(("ん", 2)),
                [b'n', next, ..]
                    if *next != b'n' && *next != b'y' && !is_vowel(char::from(*next)) =>
                {
                    Some(("ん", 1))
                }
                [a, b, ..] if a == b && *a != b'n' && !is_vowel(char::from(*a)) => Some(("っ", 1)),
                _ => None,
            };
            if let Some((kana, used)) = n {
                self.kana(kana)?;
                self.consume(used);
            } else if let Some(record) = ROMAJI.iter().find(|record| {
                &record[..bytes.len()] == bytes && (bytes.len() == 4 || record[bytes.len()] == 0)
            }) {
                let glyphs = &record[4..];
                let end = glyphs.iter().position(|&byte| byte == 0).unwrap_or(6);
                self.kana(core::str::from_utf8(&glyphs[..end]).map_err(|_| INVALID)?)?;
                self.roma.len = 0;
            } else if matches!(bytes, b"n" | b"nn")
                || ROMAJI.iter().any(|record| &record[..bytes.len()] == bytes)
            {
                break;
            } else {
                self.kana(char::from(c).encode_utf8(&mut [0; 4]))?;
                self.consume(1);
            }
        }
        Ok(())
    }

    fn consume(&mut self, n: usize) {
        self.roma.bytes.copy_within(n..self.roma.len, 0);
        self.roma.len -= n;
    }

    fn flush(&mut self) -> Result<(), i32> {
        let pending = self.roma;
        if pending.len != 0 {
            self.kana(if matches!(pending.text(), "n" | "nn") {
                "ん"
            } else {
                pending.text()
            })?;
            self.roma.len = 0;
        }
        Ok(())
    }

    fn backspace(&mut self) {
        if self.roma.len != 0 {
            self.roma.pop();
        } else if self.okuri.len != 0 {
            self.okuri.pop();
        } else if self.marker.take().is_none() {
            self.stem.pop();
        }
    }

    fn display(&self, candidate: Option<&str>) -> Result<Bytes<96>, i32> {
        let mut output = Bytes::new();
        let reading = candidate.unwrap_or(self.stem.text());
        for ch in reading.chars().chain(self.okuri.text().chars()) {
            let displayed = if candidate.is_none() && self.katakana && ('ぁ'..='ゖ').contains(&ch)
            {
                char::from_u32(ch as u32 + 0x60).unwrap_or(ch)
            } else {
                ch
            };
            output.push(displayed)?;
        }
        output.append(self.roma.text())?;
        Ok(output)
    }

    fn key(&self) -> Result<Bytes<49>, i32> {
        let mut key = Bytes::new();
        key.append(self.stem.text())?;
        if let Some(ch) = self.marker {
            key.push(ch)?;
        }
        Ok(key)
    }
}

fn voiced(base: char, semi: bool) -> Option<char> {
    let step = match (base, semi) {
        ('は' | 'ひ' | 'ふ' | 'へ' | 'ほ', _) => {
            if semi {
                2
            } else {
                1
            }
        }
        (
            'か' | 'き' | 'く' | 'け' | 'こ' | 'さ' | 'し' | 'す' | 'せ' | 'そ' | 'た' | 'ち'
            | 'つ' | 'て' | 'と',
            false,
        ) => 1,
        ('う', false) => return Some('ゔ'),
        ('ゝ', false) => return Some('ゞ'),
        _ => return None,
    };
    char::from_u32(base as u32 + step)
}

fn is_vowel(c: char) -> bool {
    matches!(c, 'a' | 'i' | 'u' | 'e' | 'o')
}

// Pack up to four keystrokes and six UTF-8 bytes without table pointers.
const fn romaji(key: &str, kana: &str) -> [u8; 10] {
    let mut row = [0; 10];
    let mut index = 0;
    while index < key.len() {
        row[index] = key.as_bytes()[index];
        index += 1;
    }
    index = 0;
    while index < kana.len() {
        row[4 + index] = kana.as_bytes()[index];
        index += 1;
    }
    row
}

const ROMAJI: &[[u8; 10]] = &[
    romaji("a", "あ"),
    romaji("i", "い"),
    romaji("u", "う"),
    romaji("e", "え"),
    romaji("o", "お"),
    romaji("ka", "か"),
    romaji("ki", "き"),
    romaji("ku", "く"),
    romaji("ke", "け"),
    romaji("ko", "こ"),
    romaji("sa", "さ"),
    romaji("shi", "し"),
    romaji("si", "し"),
    romaji("su", "す"),
    romaji("se", "せ"),
    romaji("so", "そ"),
    romaji("ta", "た"),
    romaji("chi", "ち"),
    romaji("ti", "ち"),
    romaji("tsu", "つ"),
    romaji("tu", "つ"),
    romaji("te", "て"),
    romaji("to", "と"),
    romaji("na", "な"),
    romaji("ni", "に"),
    romaji("nu", "ぬ"),
    romaji("ne", "ね"),
    romaji("no", "の"),
    romaji("ha", "は"),
    romaji("hi", "ひ"),
    romaji("fu", "ふ"),
    romaji("hu", "ふ"),
    romaji("he", "へ"),
    romaji("ho", "ほ"),
    romaji("ma", "ま"),
    romaji("mi", "み"),
    romaji("mu", "む"),
    romaji("me", "め"),
    romaji("mo", "も"),
    romaji("ya", "や"),
    romaji("yu", "ゆ"),
    romaji("yo", "よ"),
    romaji("ra", "ら"),
    romaji("ri", "り"),
    romaji("ru", "る"),
    romaji("re", "れ"),
    romaji("ro", "ろ"),
    romaji("wa", "わ"),
    romaji("wo", "を"),
    romaji("wi", "うぃ"),
    romaji("we", "うぇ"),
    romaji("ga", "が"),
    romaji("gi", "ぎ"),
    romaji("gu", "ぐ"),
    romaji("ge", "げ"),
    romaji("go", "ご"),
    romaji("za", "ざ"),
    romaji("ji", "じ"),
    romaji("zi", "じ"),
    romaji("zu", "ず"),
    romaji("ze", "ぜ"),
    romaji("zo", "ぞ"),
    romaji("da", "だ"),
    romaji("di", "ぢ"),
    romaji("du", "づ"),
    romaji("de", "で"),
    romaji("do", "ど"),
    romaji("ba", "ば"),
    romaji("bi", "び"),
    romaji("bu", "ぶ"),
    romaji("be", "べ"),
    romaji("bo", "ぼ"),
    romaji("pa", "ぱ"),
    romaji("pi", "ぴ"),
    romaji("pu", "ぷ"),
    romaji("pe", "ぺ"),
    romaji("po", "ぽ"),
    romaji("kya", "きゃ"),
    romaji("kyu", "きゅ"),
    romaji("kyo", "きょ"),
    romaji("sha", "しゃ"),
    romaji("shu", "しゅ"),
    romaji("sho", "しょ"),
    romaji("sya", "しゃ"),
    romaji("syu", "しゅ"),
    romaji("syo", "しょ"),
    romaji("cha", "ちゃ"),
    romaji("chu", "ちゅ"),
    romaji("cho", "ちょ"),
    romaji("tya", "ちゃ"),
    romaji("tyu", "ちゅ"),
    romaji("tyo", "ちょ"),
    romaji("nya", "にゃ"),
    romaji("nyu", "にゅ"),
    romaji("nyo", "にょ"),
    romaji("hya", "ひゃ"),
    romaji("hyu", "ひゅ"),
    romaji("hyo", "ひょ"),
    romaji("mya", "みゃ"),
    romaji("myu", "みゅ"),
    romaji("myo", "みょ"),
    romaji("rya", "りゃ"),
    romaji("ryu", "りゅ"),
    romaji("ryo", "りょ"),
    romaji("gya", "ぎゃ"),
    romaji("gyu", "ぎゅ"),
    romaji("gyo", "ぎょ"),
    romaji("ja", "じゃ"),
    romaji("ju", "じゅ"),
    romaji("jo", "じょ"),
    romaji("bya", "びゃ"),
    romaji("byu", "びゅ"),
    romaji("byo", "びょ"),
    romaji("pya", "ぴゃ"),
    romaji("pyu", "ぴゅ"),
    romaji("pyo", "ぴょ"),
    romaji("fa", "ふぁ"),
    romaji("fi", "ふぃ"),
    romaji("fe", "ふぇ"),
    romaji("fo", "ふぉ"),
    romaji("va", "ゔぁ"),
    romaji("vi", "ゔぃ"),
    romaji("vu", "ゔ"),
    romaji("ve", "ゔぇ"),
    romaji("vo", "ゔぉ"),
    romaji("xa", "ぁ"),
    romaji("xi", "ぃ"),
    romaji("xu", "ぅ"),
    romaji("xe", "ぇ"),
    romaji("xo", "ぉ"),
    romaji("xya", "ゃ"),
    romaji("xyu", "ゅ"),
    romaji("xyo", "ょ"),
    romaji("xtu", "っ"),
    romaji("xtsu", "っ"),
    romaji("la", "ぁ"),
    romaji("li", "ぃ"),
    romaji("lu", "ぅ"),
    romaji("le", "ぇ"),
    romaji("lo", "ぉ"),
    romaji("lya", "ゃ"),
    romaji("lyu", "ゅ"),
    romaji("lyo", "ょ"),
    romaji("ltu", "っ"),
    romaji("ltsu", "っ"),
];

struct Reply {
    text: Bytes<96>,
    kind: text::Kind,
    offset: u16,
    sent: bool,
}

pub struct Server {
    reading: Reading,
    dictionary: Dictionary,
    active: Option<text::Session>,
    retired: Option<text::Session>,
    sequence: u32,
    reply: Option<Reply>,
    lookup: bool,
    passed: bool,
    closing: bool,
}

impl Server {
    pub const fn new() -> Self {
        Self {
            reading: Reading::new(),
            dictionary: Dictionary::new(),
            active: None,
            retired: None,
            sequence: 0,
            reply: None,
            lookup: false,
            passed: false,
            closing: false,
        }
    }

    pub fn stop(&mut self, media: &mut impl Media) -> Result<(), i32> {
        self.retired = self.active.take().or(self.retired);
        self.reset();
        self.reading = Reading::new();
        self.close_media(media)
    }

    fn close_media(&mut self, media: &mut impl Media) -> Result<(), i32> {
        self.closing = true;
        media.close()?;
        self.closing = false;
        Ok(())
    }

    fn reset(&mut self) {
        self.reading.clear();
        self.dictionary.stop();
        self.lookup = false;
        self.reply = None;
        self.passed = false;
    }

    fn publish(&mut self, kind: text::Kind, value: Bytes<96>) -> Result<(), i32> {
        self.sequence = self.sequence.checked_add(1).ok_or(NO_RESOURCE)?;
        self.reply = Some(Reply {
            text: value,
            kind,
            offset: 0,
            sent: false,
        });
        Ok(())
    }

    fn preview(&mut self) -> Result<(), i32> {
        self.publish(
            text::Kind::Preedit,
            self.reading.display(self.dictionary.candidate())?,
        )
    }

    pub fn has_candidate(&self) -> bool {
        self.dictionary.candidate().is_some()
    }

    pub fn request(
        &mut self,
        op: u32,
        request: &[u8],
        output: &mut [u8; 64],
        media: &mut impl Media,
        now: u64,
    ) -> Result<usize, i32> {
        if op == ime::ENGINE_CAPS {
            if !request.is_empty() {
                return Err(INVALID);
            }
            output[..16].fill(0);
            output[..4].copy_from_slice(&[1, 0, 64, 0]);
            output[4..8].copy_from_slice(&ime::JP_ID.to_le_bytes());
            let mask: u32 = [1, 2, 6, 7, 8, 9, 10, 11, 12]
                .into_iter()
                .map(|n| 1 << n)
                .sum();
            output[8..12].copy_from_slice(&mask.to_le_bytes());
            output[12] = 96;
            return Ok(16);
        }
        let session = ime::session(request)?;
        if self.closing && op != ime::CLOSE {
            return Err(BUSY);
        }
        if op == ime::OPEN {
            if request.len() != 12
                || self.active.is_some()
                || self.retired.is_some_and(|old| {
                    session.generation < old.generation
                        || session.generation == old.generation && session.id <= old.id
                })
            {
                return Err(INVALID);
            }
            self.active = Some(session);
            self.sequence = 0;
            return Ok(0);
        }
        if self.active != Some(session) {
            return Err(INVALID);
        }
        match op {
            ime::SUBMIT => {
                if self.reply.is_some() || self.lookup || self.passed {
                    return Err(BUSY);
                }
                if self.sequence == u32::MAX {
                    return Err(NO_RESOURCE);
                }
                let (action, ch, shift) = ime::decode_action(request)?;
                self.submit(action, ch, shift, media, now)?;
                Ok(0)
            }
            ime::POLL if request.len() == 12 => {
                if self.lookup {
                    let key = self.reading.key()?;
                    match self.dictionary.step(key.text(), media, now) {
                        Ok(Progress::Pending) => return Ok(0),
                        Ok(Progress::Found) => {}
                        Ok(Progress::Missing) => self.dictionary.stop(),
                        Err(_) => {
                            self.dictionary.stop();
                            self.lookup = false;
                            self.close_media(media)?;
                        }
                    }
                    self.lookup = false;
                    self.preview()?;
                }
                if core::mem::take(&mut self.passed) {
                    return Ok(1);
                }
                let Some(reply) = &mut self.reply else {
                    return Ok(0);
                };
                let len = text::encode_at_end(
                    reply.kind,
                    session.focus,
                    self.sequence,
                    reply.text.text(),
                    reply.offset,
                    output,
                )
                .map_err(|_| INVALID)?;
                reply.offset += (len - text::HEADER_BYTES) as u16;
                if usize::from(reply.offset) == reply.text.len {
                    reply.sent = true;
                    reply.offset = 0;
                }
                Ok(len)
            }
            ime::ACK if request.len() == 16 => {
                let sequence = u32::from_le_bytes(request[12..].try_into().unwrap());
                if sequence == 0
                    || sequence != self.sequence
                    || self.reply.as_ref().is_some_and(|reply| !reply.sent)
                {
                    return Err(INVALID);
                }
                self.reply = None;
                Ok(0)
            }
            ime::CANCEL if request.len() == 12 => {
                self.reset();
                self.close_media(media)?;
                self.publish(text::Kind::Cancel, Bytes::new())?;
                Ok(0)
            }
            ime::CANDIDATE_POSITION if request.len() == 12 => {
                let Some((selected, count)) = self.dictionary.position() else {
                    return Ok(0);
                };
                output[..4].copy_from_slice(&[selected, count, 0, 0]);
                Ok(4)
            }
            ime::CLOSE if request.len() == 12 => self.stop(media).map(|_| 0),
            ime::POLL | ime::ACK | ime::CANCEL | ime::CLOSE => Err(INVALID),
            _ => Err(UNSUPPORTED),
        }
    }

    fn submit(
        &mut self,
        action: Action,
        scalar: char,
        shift: bool,
        media: &mut impl Media,
        now: u64,
    ) -> Result<(), i32> {
        if self.dictionary.candidate().is_some() && media.validate().is_err() {
            self.dictionary.stop();
            self.close_media(media)?;
            // A stale candidate must never commit on the key that discovered loss.
            return self.preview();
        }
        let mut next = self.reading;
        match action {
            Action::Katakana | Action::Kana => {
                next.direct = false;
                next.katakana = action == Action::Katakana;
            }
            Action::LiteralNext => next.literal = true,
            Action::Insert if next.literal && (next.stem.len != 0 || next.roma.len != 0) => {
                next.flush()?;
                next.kana(scalar.encode_utf8(&mut [0; 4]))?;
                next.literal = false;
            }
            Action::Insert if next.literal || next.direct => {
                let mut value = Bytes::new();
                value.push(scalar)?;
                next.literal = false;
                self.reading = next;
                return self.publish(text::Kind::Commit, value);
            }
            Action::Insert if scalar == 'l' && next.stem.len == 0 && next.roma.len == 0 => {
                next.direct = true
            }
            Action::Insert => {
                if self.has_candidate() {
                    return Err(BUSY);
                }
                next.push(scalar, shift)?;
            }
            Action::Backspace if self.has_candidate() => self.dictionary.stop(),
            Action::Backspace => next.backspace(),
            Action::Convert | Action::Previous if self.has_candidate() => {
                self.dictionary.cycle(action == Action::Convert)
            }
            Action::Convert if !next.direct => {
                next.flush()?;
                if next.stem.len == 0 {
                    self.passed = true;
                    return Ok(());
                }
                next.reading = true;
                self.reading = next;
                match media.size() {
                    Ok(size) => {
                        self.dictionary.start(size, now);
                        self.lookup = true;
                        return Ok(());
                    }
                    Err(_) => {
                        self.close_media(media)?;
                    }
                }
            }
            Action::Accept if next.stem.len != 0 || next.roma.len != 0 || next.okuri.len != 0 => {
                next.flush()?;
                let value = next.display(self.dictionary.candidate())?;
                next.clear();
                self.reading = next;
                self.dictionary.stop();
                return self.publish(text::Kind::Commit, value);
            }
            Action::Escape if self.has_candidate() => self.dictionary.stop(),
            Action::Escape => {
                next.clear();
                self.reading = next;
                return self.publish(text::Kind::Cancel, Bytes::new());
            }
            _ => {
                self.passed = true;
                return Ok(());
            }
        }
        self.reading = next;
        self.preview()
    }
}
