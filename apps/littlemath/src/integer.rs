//! Programmer-mode integer evaluator.
//!
//! Values are two's-complement words of 8, 16, 32 or 64 bits. Every
//! operation is computed exactly in `i128` and then wrapped to the word; a
//! result that does not fit the signed or unsigned range sets `overflow`.
//! `^` is XOR here (there is no integer power). Shifts outside
//! `0..bits` and division by zero are errors, never silent results.
//!
//! Literals: `0x1F`, `0b1010`, `0o17`, decimal, or bare digits in the
//! current input base (`FF` in HEX). Words: `and or xor not shl shr rol ror mod`.
use crate::MathError;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Base {
    Bin = 2,
    Oct = 8,
    Dec = 10,
    Hex = 16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Word {
    pub bits: u8,
    pub signed: bool,
}

impl Word {
    pub const fn mask(self) -> u64 {
        if self.bits >= 64 { u64::MAX } else { (1u64 << self.bits) - 1 }
    }

    /// Wrap an exact value into this word; returns (raw bits, overflow).
    pub fn wrap(self, exact: i128) -> (u64, bool) {
        let raw = (exact as u64) & self.mask();
        let (lo, hi) = self.range();
        (raw, exact < lo || exact > hi)
    }

    pub fn range(self) -> (i128, i128) {
        let bits = u32::from(self.bits);
        if self.signed {
            (-(1i128 << (bits - 1)), (1i128 << (bits - 1)) - 1)
        } else {
            (0, (1i128 << bits) - 1)
        }
    }

    /// Interpret raw bits as this word's signed or unsigned value.
    pub fn value(self, raw: u64) -> i128 {
        let raw = raw & self.mask();
        if self.signed && self.bits < 128 && raw >> (self.bits - 1) & 1 == 1 {
            i128::from(raw) - (1i128 << self.bits)
        } else {
            i128::from(raw)
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Outcome {
    pub raw: u64,
    pub overflow: bool,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Tok {
    Num(i128),
    Op(u8),
    LParen,
    RParen,
    End,
}

struct Parser<'a> {
    src: &'a [u8],
    at: usize,
    tok: Tok,
    pos: u16,
    word: Word,
    base: Base,
    ans: u64,
    overflow: bool,
    depth: usize,
}

const SHL: u8 = b'L';
const SHR: u8 = b'R';
const ROL: u8 = b'l';
const ROR: u8 = b'r';

pub fn eval(src: &str, word: Word, base: Base, ans: u64) -> Result<Outcome, MathError> {
    if src.len() > crate::MAX_SOURCE {
        return Err(MathError::TooLong);
    }
    if !matches!(word.bits, 8 | 16 | 32 | 64) {
        return Err(MathError::Domain);
    }
    let mut p = Parser {
        src: src.as_bytes(),
        at: 0,
        tok: Tok::End,
        pos: 0,
        word,
        base,
        ans,
        overflow: false,
        depth: 0,
    };
    p.advance()?;
    let value = p.expr(0)?;
    if p.tok != Tok::End {
        return Err(MathError::Syntax(p.pos));
    }
    let (raw, overflow) = word.wrap(value);
    Ok(Outcome { raw, overflow: p.overflow || overflow })
}

fn digit(byte: u8) -> Option<u32> {
    (byte as char).to_digit(16)
}

impl Parser<'_> {
    fn advance(&mut self) -> Result<(), MathError> {
        while self.at < self.src.len() && self.src[self.at] == b' ' {
            self.at += 1;
        }
        self.pos = self.at as u16;
        let Some(&b) = self.src.get(self.at) else {
            self.tok = Tok::End;
            return Ok(());
        };
        let rest = &self.src[self.at..];
        let two = |s: &[u8]| rest.len() >= 2 && rest[..2] == *s;
        self.tok = if two(b"<<") || two(b">>") {
            self.at += 2;
            Tok::Op(if b == b'<' { SHL } else { SHR })
        } else if b"+-*/%&|^~".contains(&b) {
            self.at += 1;
            Tok::Op(b)
        } else if b == b'(' {
            self.at += 1;
            Tok::LParen
        } else if b == b')' {
            self.at += 1;
            Tok::RParen
        } else if b.is_ascii_alphanumeric() {
            self.word_or_number()?
        } else {
            return Err(MathError::Syntax(self.pos));
        };
        Ok(())
    }

    fn word_or_number(&mut self) -> Result<Tok, MathError> {
        let start = self.at;
        let mut end = start;
        while end < self.src.len() && (self.src[end].is_ascii_alphanumeric() || self.src[end] == b'_') {
            end += 1;
        }
        self.at = end;
        let text = &self.src[start..end];
        let lower = |s: &[u8], w: &str| s.eq_ignore_ascii_case(w.as_bytes());
        for (name, op) in [("and", b'&'), ("or", b'|'), ("xor", b'^'), ("not", b'~'),
            ("shl", SHL), ("shr", SHR), ("rol", ROL), ("ror", ROR), ("mod", b'%')] {
            if lower(text, name) {
                return Ok(Tok::Op(op));
            }
        }
        if lower(text, "ans") {
            return Ok(Tok::Num(self.word.value(self.ans)));
        }
        let (radix, digits) = match text {
            [b'0', b'x' | b'X', rest @ ..] => (16, rest),
            [b'0', b'b' | b'B', rest @ ..] if !rest.is_empty() && self.base != Base::Hex => (2, rest),
            [b'0', b'o' | b'O', rest @ ..] => (8, rest),
            _ => (self.base as u32, text),
        };
        if digits.is_empty() {
            return Err(MathError::Syntax(self.pos));
        }
        let mut value: i128 = 0;
        for &d in digits {
            if d == b'_' {
                continue;
            }
            let v = digit(d).filter(|&v| v < radix).ok_or(MathError::Syntax(self.pos))?;
            value = value * i128::from(radix) + i128::from(v);
            if value > i128::from(u64::MAX) {
                return Err(MathError::Overflow);
            }
        }
        Ok(Tok::Num(value))
    }

    fn wrap(&mut self, exact: i128) -> i128 {
        let (raw, overflow) = self.word.wrap(exact);
        self.overflow |= overflow;
        self.word.value(raw)
    }

    fn expr(&mut self, min_bp: u8) -> Result<i128, MathError> {
        self.depth += 1;
        if self.depth > crate::MAX_DEPTH {
            return Err(MathError::TooDeep);
        }
        let mut lhs = match self.tok {
            Tok::Num(v) => {
                self.advance()?;
                // A literal that fits the word's bits is a bit pattern:
                // 0xFF in signed 8-bit is -1 without overflow.
                if v <= i128::from(self.word.mask()) {
                    self.word.value(v as u64)
                } else {
                    self.wrap(v)
                }
            }
            Tok::LParen => {
                self.advance()?;
                let v = self.expr(0)?;
                if self.tok != Tok::RParen {
                    return Err(MathError::Syntax(self.pos));
                }
                self.advance()?;
                v
            }
            Tok::Op(b'-') => {
                self.advance()?;
                let v = self.expr(9)?;
                self.wrap(-v)
            }
            Tok::Op(b'~') => {
                self.advance()?;
                let v = self.expr(9)?;
                // Bitwise NOT never overflows: it is defined on the raw bits.
                let raw = !(self.word.wrap(v).0) & self.word.mask();
                self.word.value(raw)
            }
            _ => return Err(MathError::Syntax(self.pos)),
        };
        loop {
            let Tok::Op(op) = self.tok else { break };
            let (l, r) = match op {
                b'|' => (1, 2),
                b'^' => (3, 4),
                b'&' => (5, 6),
                SHL | SHR | ROL | ROR => (7, 8),
                b'+' | b'-' => (9, 10),
                b'*' | b'/' | b'%' => (11, 12),
                _ => return Err(MathError::Syntax(self.pos)),
            };
            if l < min_bp {
                break;
            }
            self.advance()?;
            let rhs = self.expr(r)?;
            let bits = |w: Word, v: i128| w.wrap(v).0;
            lhs = match op {
                b'+' => self.wrap(lhs + rhs),
                b'-' => self.wrap(lhs - rhs),
                b'*' => {
                    let exact = lhs.checked_mul(rhs).ok_or(MathError::Overflow)?;
                    self.wrap(exact)
                }
                b'/' | b'%' => {
                    if rhs == 0 {
                        return Err(MathError::DivZero);
                    }
                    // Truncating division, as in C and most programmer calculators.
                    self.wrap(if op == b'/' { lhs / rhs } else { lhs % rhs })
                }
                b'&' => self.word.value(bits(self.word, lhs) & bits(self.word, rhs)),
                b'|' => self.word.value(bits(self.word, lhs) | bits(self.word, rhs)),
                b'^' => self.word.value(bits(self.word, lhs) ^ bits(self.word, rhs)),
                SHL | SHR => {
                    if rhs < 0 || rhs >= i128::from(self.word.bits) {
                        return Err(MathError::Domain);
                    }
                    let raw = bits(self.word, lhs);
                    let n = rhs as u32;
                    let shifted = if op == SHL {
                        self.overflow |= self.word.value(raw << n & self.word.mask()) >> n != lhs;
                        raw << n
                    } else if self.word.signed {
                        // Arithmetic shift keeps the sign of a signed word.
                        (self.word.value(raw) >> n) as u64
                    } else {
                        raw >> n
                    };
                    self.word.value(shifted & self.word.mask())
                }
                ROL | ROR => {
                    // Rotation is defined on the raw bits of the word, so it
                    // never overflows. The count must lie in 0..bits.
                    if rhs < 0 || rhs >= i128::from(self.word.bits) {
                        return Err(MathError::Domain);
                    }
                    let (raw, n, w) = (bits(self.word, lhs), rhs as u32, u32::from(self.word.bits));
                    let left = if op == ROL { n } else { (w - n) % w };
                    let rotated = if left == 0 { raw } else { (raw << left | raw >> (w - left)) & self.word.mask() };
                    self.word.value(rotated)
                }
                _ => unreachable!(),
            };
        }
        self.depth -= 1;
        Ok(lhs)
    }
}

/// Format raw bits in `base`, digits grouped by 4 (BIN/HEX) or 3 (OCT/DEC).
pub fn format(raw: u64, word: Word, base: Base, out: &mut [u8; 96]) -> &str {
    let mut tmp = [0u8; 80];
    let mut n = 0;
    let negative = base == Base::Dec && word.signed && word.value(raw) < 0;
    let mut v: u128 = if base == Base::Dec {
        word.value(raw).unsigned_abs()
    } else {
        u128::from(raw & word.mask())
    };
    let radix = base as u128;
    loop {
        tmp[n] = b"0123456789ABCDEF"[(v % radix) as usize];
        n += 1;
        v /= radix;
        if v == 0 {
            break;
        }
    }
    // Pad BIN and HEX to the word width so bit positions stay aligned.
    let width = match base {
        Base::Bin => usize::from(word.bits),
        Base::Hex => usize::from(word.bits) / 4,
        _ => 0,
    };
    while n < width {
        tmp[n] = b'0';
        n += 1;
    }
    let group = if matches!(base, Base::Bin | Base::Hex) { 4 } else { 3 };
    let mut len = 0;
    if negative {
        out[0] = b'-';
        len = 1;
    }
    for i in (0..n).rev() {
        out[len] = tmp[i];
        len += 1;
        if i != 0 && i % group == 0 {
            out[len] = if base == Base::Dec { b',' } else { b' ' };
            len += 1;
        }
    }
    core::str::from_utf8(&out[..len]).unwrap_or("")
}
