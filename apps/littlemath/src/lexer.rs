//! Streaming tokenizer. Tokens borrow the source; nothing is stored.
use crate::MathError;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Tok<'a> {
    Num(f64),
    /// ASCII identifier, already lower-cased by the compiler when matched.
    Ident(&'a str),
    Plus,
    Minus,
    Star,
    Slash,
    Caret,
    Percent,
    Bang,
    /// Postfix square, from U+00B2.
    Square,
    /// Prefix square root, from U+221A.
    Root,
    LParen,
    RParen,
    Comma,
    Lt,
    Le,
    Gt,
    Ge,
    Eq,
    Ne,
    End,
}

#[derive(Clone, Copy)]
pub struct Lexer<'a> {
    src: &'a str,
    at: usize,
}

impl<'a> Lexer<'a> {
    pub const fn new(src: &'a str) -> Self {
        Self { src, at: 0 }
    }

    pub const fn offset(&self) -> usize {
        self.at
    }

    /// Returns the token and the byte offset where it starts.
    pub fn next(&mut self) -> Result<(Tok<'a>, u16), MathError> {
        let bytes = self.src.as_bytes();
        while self.at < bytes.len() && matches!(bytes[self.at], b' ' | b'\t') {
            self.at += 1;
        }
        let start = self.at;
        let pos = start as u16;
        let Some(&b) = bytes.get(start) else {
            return Ok((Tok::End, pos));
        };
        let one = |lexer: &mut Self, tok| {
            lexer.at += 1;
            Ok((tok, pos))
        };
        match b {
            b'0'..=b'9' | b'.' => return self.number(start),
            b'a'..=b'z' | b'A'..=b'Z' | b'_' => {
                let mut end = start + 1;
                while end < bytes.len() && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_') {
                    end += 1;
                }
                if end - start > 12 {
                    return Err(MathError::UnknownName(pos));
                }
                self.at = end;
                return Ok((Tok::Ident(&self.src[start..end]), pos));
            }
            b'+' => return one(self, Tok::Plus),
            b'-' => return one(self, Tok::Minus),
            b'*' => return one(self, Tok::Star),
            b'/' => return one(self, Tok::Slash),
            b'^' => return one(self, Tok::Caret),
            b'%' => return one(self, Tok::Percent),
            b'(' | b'[' => return one(self, Tok::LParen),
            b')' | b']' => return one(self, Tok::RParen),
            b',' | b';' => return one(self, Tok::Comma),
            b'=' => {
                self.at += if bytes.get(start + 1) == Some(&b'=') { 2 } else { 1 };
                return Ok((Tok::Eq, pos));
            }
            b'!' => {
                if bytes.get(start + 1) == Some(&b'=') {
                    self.at += 2;
                    return Ok((Tok::Ne, pos));
                }
                return one(self, Tok::Bang);
            }
            b'<' => {
                return match bytes.get(start + 1) {
                    Some(b'=') => {
                        self.at += 2;
                        Ok((Tok::Le, pos))
                    }
                    Some(b'>') => {
                        self.at += 2;
                        Ok((Tok::Ne, pos))
                    }
                    _ => one(self, Tok::Lt),
                };
            }
            b'>' => {
                if bytes.get(start + 1) == Some(&b'=') {
                    self.at += 2;
                    return Ok((Tok::Ge, pos));
                }
                return one(self, Tok::Gt);
            }
            _ => {}
        }
        // Non-ASCII operators and names. A char boundary is guaranteed
        // because every ASCII branch above consumed whole bytes.
        let ch = self.src[start..].chars().next().ok_or(MathError::Syntax(pos))?;
        self.at += ch.len_utf8();
        Ok((
            match ch {
                '×' | '·' => Tok::Star,
                '÷' => Tok::Slash,
                '−' => Tok::Minus,
                '²' => Tok::Square,
                '√' => Tok::Root,
                '≤' => Tok::Le,
                '≥' => Tok::Ge,
                '≠' => Tok::Ne,
                'π' => Tok::Ident("pi"),
                'θ' => Tok::Ident("theta"),
                _ => return Err(MathError::Syntax(pos)),
            },
            pos,
        ))
    }

    fn number(&mut self, start: usize) -> Result<(Tok<'a>, u16), MathError> {
        let bytes = self.src.as_bytes();
        let pos = start as u16;
        let mut end = start;
        let mut digits = 0;
        while end < bytes.len() && bytes[end].is_ascii_digit() {
            end += 1;
            digits += 1;
        }
        if end < bytes.len() && bytes[end] == b'.' {
            end += 1;
            while end < bytes.len() && bytes[end].is_ascii_digit() {
                end += 1;
                digits += 1;
            }
        }
        if digits == 0 {
            return Err(MathError::Syntax(pos));
        }
        // An exponent needs at least one digit, otherwise `2e` is 2·e.
        if end < bytes.len() && matches!(bytes[end], b'e' | b'E') {
            let mut probe = end + 1;
            if probe < bytes.len() && matches!(bytes[probe], b'+' | b'-') {
                probe += 1;
            }
            if probe < bytes.len() && bytes[probe].is_ascii_digit() {
                end = probe;
                while end < bytes.len() && bytes[end].is_ascii_digit() {
                    end += 1;
                }
            }
        }
        if end < bytes.len() && bytes[end] == b'.' {
            return Err(MathError::Syntax(end as u16));
        }
        let text = &self.src[start..end];
        // Existing LittleCore decimal parser (shared with Littwren); correctly rounded.
        let value = littlecore_float::parse_f64(text.as_bytes()).map_err(|_| MathError::Syntax(pos))?;
        self.at = end;
        Ok((Tok::Num(value), pos))
    }
}
