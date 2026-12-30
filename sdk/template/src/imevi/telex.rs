use littledors_sdk::text;

pub const KEYS: usize = 32;
const LITERAL: u8 = 0x80;
const TONES: &[u8] = b"sfrxj";
const TONE_MARKS: [char; 5] = ['\u{301}', '\u{300}', '\u{309}', '\u{303}', '\u{323}'];

#[derive(Clone, Copy)]
pub struct History {
    keys: [u8; KEYS],
    len: usize,
}

impl History {
    pub const fn new() -> Self {
        Self {
            keys: [0; KEYS],
            len: 0,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn is_full(&self) -> bool {
        self.len == KEYS
    }

    pub fn push(&mut self, key: u8, literal: bool) {
        self.keys[self.len] = key | if literal { LITERAL } else { 0 };
        self.len += 1;
    }

    pub fn backspace(&mut self) {
        self.len = self.len.saturating_sub(1);
    }

    pub fn render(&self, output: &mut [u8; KEYS * 3]) -> usize {
        let mut letters = [0; KEYS];
        let mut forms = [0; KEYS];
        let mut len = 0;
        let mut tone = 0;
        let mut previous: Option<(u8, Edit)> = None;
        for &raw in &self.keys[..self.len] {
            let ch = raw & !LITERAL;
            let key = ch.to_ascii_lowercase();
            let mut word = Word {
                letters: &letters[..len],
                forms: &mut forms[..len],
            };
            if raw == ch && key == b'z' && (tone != 0 || word.forms.iter().any(|&f| f != 0)) {
                word.forms.fill(0);
                tone = 0;
                previous = None;
                continue;
            }
            if raw == ch
                && let Some((last, edit)) = previous.take()
                && key == last
            {
                edit.undo(word.forms, &mut tone);
            } else if raw == ch
                && let Some(edit) = word.modify(key, &mut tone)
            {
                previous = Some((key, edit));
                continue;
            }
            previous = None;
            letters[len] = ch;
            len += 1;
        }
        let word = Word {
            letters: &letters[..len],
            forms: &mut forms[..len],
        };
        let stressed = if tone == 0 {
            None
        } else {
            word.tone_position()
        };
        let mut used = 0;
        for (i, (&base, &form)) in word.letters.iter().zip(word.forms.iter()).enumerate() {
            let scalar = if form == b'd' {
                if base.is_ascii_uppercase() {
                    'Đ'
                } else {
                    'đ'
                }
            } else {
                let shape = match form {
                    b'^' => Some('\u{302}'),
                    b'(' => Some('\u{306}'),
                    b'+' => Some('\u{31b}'),
                    _ => None,
                };
                let mut unit = [base, 0, 0, 0, 0];
                let mut bytes = 1;
                for mark in shape
                    .into_iter()
                    .chain((stressed == Some(i)).then(|| TONE_MARKS[tone - 1]))
                {
                    bytes += mark.encode_utf8(&mut unit[bytes..]).len();
                }
                let unit = core::str::from_utf8(&unit[..bytes]).unwrap();
                text::composed_scalar(unit).unwrap_or(char::from(base))
            };
            used += scalar.encode_utf8(&mut output[used..]).len();
        }
        used
    }
}

// At most two shapes change in one Telex action (ươ).
enum Edit {
    Shape {
        at: usize,
        old: u8,
        pair: Option<u8>,
    },
    Tone(usize),
}

impl Edit {
    fn undo(self, forms: &mut [u8], tone: &mut usize) {
        match self {
            Self::Shape { at, old, pair } => {
                forms[at] = old;
                if let Some(value) = pair {
                    forms[at - 1] = value;
                }
            }
            Self::Tone(old) => *tone = old,
        }
    }
}

struct Word<'a> {
    letters: &'a [u8],
    forms: &'a mut [u8],
}

impl Word<'_> {
    fn letter(&self, i: usize) -> u8 {
        self.letters[i].to_ascii_lowercase()
    }

    fn nucleus(&self) -> Option<(usize, usize, bool)> {
        let len = self.letters.len();
        let vowel = |i| b"aeiouy".contains(&self.letter(i));
        let mut start = (0..len).find(|&i| vowel(i))?;
        if start == 1
            && len > 2
            && vowel(2)
            && matches!(
                (self.letter(0), self.letter(1)),
                (b'q', b'u') | (b'g', b'i')
            )
        {
            start += 1;
        }
        let end = (start..len).find(|&i| !vowel(i)).unwrap_or(len);
        let mut coda = [0; 2];
        let suffix = coda.get_mut(..len - end)?;
        for (out, &byte) in suffix.iter_mut().zip(&self.letters[end..]) {
            *out = byte.to_ascii_lowercase();
        }
        if !matches!(
            &*suffix,
            b"" | b"c" | b"ch" | b"m" | b"n" | b"ng" | b"nh" | b"p" | b"t"
        ) {
            return None;
        }
        Some((start, end, end < len))
    }

    fn tone_position(&self) -> Option<usize> {
        let (start, end, closed) = self.nucleus()?;
        let mut raw = [0; 3];
        let nucleus = raw.get_mut(..end - start)?;
        for (i, out) in nucleus.iter_mut().enumerate() {
            *out = self.letter(start + i);
        }
        let offset = match &*nucleus {
            [b'a' | b'e' | b'i' | b'o' | b'u' | b'y'] => 0,
            b"oa" | b"oe" | b"uy" => 1,
            b"ia" | b"ua" | b"ya" => 0,
            b"ie" | b"ye" | b"uo" | b"ue" => usize::from(closed),
            b"ai" | b"ao" | b"au" | b"ay" | b"eo" | b"eu" | b"iu" | b"oi" | b"ui" | b"uu" => {
                usize::from(closed)
            }
            b"ieu" | b"yeu" | b"oai" | b"oay" | b"oeo" | b"uai" | b"uay" | b"uoi" | b"uou"
            | b"uya" | b"uye" | b"uyu" => 1,
            _ => return None,
        };
        // Prefer the right shaped vowel. In ươ this is always ơ.
        Some(
            (start..end)
                .rev()
                .find(|&i| self.forms[i] != 0)
                .unwrap_or(start + offset),
        )
    }

    fn modify(&mut self, key: u8, tone: &mut usize) -> Option<Edit> {
        if let Some(index) = TONES.iter().position(|&k| k == key) {
            self.tone_position()?;
            return Some(Edit::Tone(core::mem::replace(tone, index + 1)));
        }
        let last = self.letters.len().checked_sub(1)?;
        let (at, form, pair) = match key {
            b'a' | b'e' | b'o' | b'd' if self.letter(last) == key && self.forms[last] == 0 => {
                (last, if key == b'd' { b'd' } else { b'^' }, false)
            }
            b'w' => {
                let (first, end, _) = self.nucleus()?;
                let at = (first..end)
                    .rev()
                    .find(|&i| b"aou".contains(&self.letter(i)))?;
                let vowel = self.letter(at);
                let pair = at > first && vowel == b'o' && self.letter(at - 1) == b'u';
                (at, if vowel == b'a' { b'(' } else { b'+' }, pair)
            }
            _ => return None,
        };
        if self.forms[at] == form {
            return None;
        }
        let old = core::mem::replace(&mut self.forms[at], form);
        let pair = pair.then(|| core::mem::replace(&mut self.forms[at - 1], b'+'));
        Some(Edit::Shape { at, old, pair })
    }
}
