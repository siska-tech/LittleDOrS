//! Lightweight, zero-dependency JSON parser for human-readable scenario authoring.

use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq)]
pub enum Json {
    Null,
    Bool(bool),
    Int(i64),
    Str(String),
    Array(Vec<Json>),
    Object(BTreeMap<String, Json>),
}

impl Json {
    pub fn parse(src: &str) -> Result<Self, String> {
        let mut p = Parser {
            bytes: src.as_bytes(),
            pos: 0,
        };
        let v = p.parse_value()?;
        p.skip_ws();
        if p.pos != p.bytes.len() {
            return Err(format!("trailing bytes at offset {}", p.pos));
        }
        Ok(v)
    }

    pub fn as_obj(&self) -> Result<&BTreeMap<String, Json>, String> {
        match self {
            Json::Object(m) => Ok(m),
            _ => Err("expected JSON object".into()),
        }
    }

    pub fn as_arr(&self) -> Result<&[Json], String> {
        match self {
            Json::Array(a) => Ok(a),
            _ => Err("expected JSON array".into()),
        }
    }

    pub fn as_str(&self) -> Result<&str, String> {
        match self {
            Json::Str(s) => Ok(s),
            _ => Err("expected JSON string".into()),
        }
    }

    pub fn as_i64(&self) -> Result<i64, String> {
        match self {
            Json::Int(n) => Ok(*n),
            _ => Err("expected JSON integer".into()),
        }
    }

    pub fn get(&self, key: &str) -> Option<&Json> {
        self.as_obj().ok()?.get(key)
    }

    pub fn req(&self, key: &str) -> Result<&Json, String> {
        self.get(key)
            .ok_or_else(|| format!("missing required key '{key}'"))
    }

    pub fn req_str(&self, key: &str) -> Result<&str, String> {
        self.req(key)?.as_str()
    }

    pub fn req_u16(&self, key: &str) -> Result<u16, String> {
        u16::try_from(self.req(key)?.as_i64()?).map_err(|_| format!("'{key}' out of u16 range"))
    }

    pub fn req_u8(&self, key: &str) -> Result<u8, String> {
        u8::try_from(self.req(key)?.as_i64()?).map_err(|_| format!("'{key}' out of u8 range"))
    }

    pub fn opt_u16(&self, key: &str, default: u16) -> Result<u16, String> {
        match self.get(key) {
            None | Some(Json::Null) => Ok(default),
            Some(v) => u16::try_from(v.as_i64()?).map_err(|_| format!("'{key}' out of u16 range")),
        }
    }

    pub fn opt_u8(&self, key: &str, default: u8) -> Result<u8, String> {
        match self.get(key) {
            None | Some(Json::Null) => Ok(default),
            Some(v) => u8::try_from(v.as_i64()?).map_err(|_| format!("'{key}' out of u8 range")),
        }
    }
}

struct Parser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Parser<'a> {
    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len() {
            match self.bytes[self.pos] {
                b' ' | b'\t' | b'\r' | b'\n' => self.pos += 1,
                _ => break,
            }
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn parse_value(&mut self) -> Result<Json, String> {
        self.skip_ws();
        match self.peek().ok_or("unexpected EOF")? {
            b'{' => self.parse_object(),
            b'[' => self.parse_array(),
            b'"' => Ok(Json::Str(self.parse_string()?)),
            b't' => self.expect_lit(b"true", Json::Bool(true)),
            b'f' => self.expect_lit(b"false", Json::Bool(false)),
            b'n' => self.expect_lit(b"null", Json::Null),
            b'-' | b'0'..=b'9' => self.parse_int(),
            c => Err(format!("unexpected byte 0x{c:02x} at {}", self.pos)),
        }
    }

    fn expect_lit(&mut self, lit: &[u8], val: Json) -> Result<Json, String> {
        if self.bytes.get(self.pos..self.pos + lit.len()) == Some(lit) {
            self.pos += lit.len();
            Ok(val)
        } else {
            Err(format!("invalid literal at {}", self.pos))
        }
    }

    fn parse_int(&mut self) -> Result<Json, String> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        let dstart = self.pos;
        while matches!(self.peek(), Some(b'0'..=b'9')) {
            self.pos += 1;
        }
        if self.pos == dstart {
            return Err(format!("expected digits at {}", self.pos));
        }
        let s = std::str::from_utf8(&self.bytes[start..self.pos]).map_err(|e| e.to_string())?;
        let n = s.parse::<i64>().map_err(|e| e.to_string())?;
        Ok(Json::Int(n))
    }

    fn parse_string(&mut self) -> Result<String, String> {
        self.pos += 1; // skip opening '"'
        let mut raw = Vec::new();
        while let Some(b) = self.peek() {
            self.pos += 1;
            match b {
                b'"' => {
                    return String::from_utf8(raw)
                        .map_err(|e| format!("invalid UTF-8 in JSON string: {e}"));
                }
                b'\\' => {
                    let esc = self.peek().ok_or("unterminated escape")?;
                    self.pos += 1;
                    match esc {
                        b'"' => raw.push(b'"'),
                        b'\\' => raw.push(b'\\'),
                        b'/' => raw.push(b'/'),
                        b'n' => raw.push(b'\n'),
                        b'r' => raw.push(b'\r'),
                        b't' => raw.push(b'\t'),
                        b'u' => {
                            let hex = self
                                .bytes
                                .get(self.pos..self.pos + 4)
                                .ok_or("short \\uXXXX escape")?;
                            self.pos += 4;
                            let hs = std::str::from_utf8(hex).map_err(|e| e.to_string())?;
                            let cp = u32::from_str_radix(hs, 16)
                                .map_err(|_| format!("invalid hex escape \\u{hs}"))?;
                            let ch = char::from_u32(cp)
                                .ok_or_else(|| format!("invalid unicode scalar U+{cp:04X}"))?;
                            let mut buf = [0u8; 4];
                            raw.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
                        }
                        _ => return Err(format!("unsupported escape '\\{}'", esc as char)),
                    }
                }
                _ => raw.push(b),
            }
        }
        Err("unterminated string".into())
    }

    fn parse_array(&mut self) -> Result<Json, String> {
        self.pos += 1;
        let mut items = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(Json::Array(items));
        }
        loop {
            items.push(self.parse_value()?);
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    return Ok(Json::Array(items));
                }
                _ => return Err(format!("expected ',' or ']' at {}", self.pos)),
            }
        }
    }

    fn parse_object(&mut self) -> Result<Json, String> {
        self.pos += 1;
        let mut map = BTreeMap::new();
        self.skip_ws();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(Json::Object(map));
        }
        loop {
            self.skip_ws();
            if self.peek() != Some(b'"') {
                return Err(format!("expected object key string at {}", self.pos));
            }
            let key = self.parse_string()?;
            self.skip_ws();
            if self.peek() != Some(b':') {
                return Err(format!("expected ':' at {}", self.pos));
            }
            self.pos += 1;
            let val = self.parse_value()?;
            map.insert(key, val);
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(Json::Object(map));
                }
                _ => return Err(format!("expected ',' or '}}' at {}", self.pos)),
            }
        }
    }
}
