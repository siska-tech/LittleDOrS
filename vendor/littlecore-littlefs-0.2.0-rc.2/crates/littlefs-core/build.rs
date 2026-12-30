//! LFS-5: derives the synchronous writer from the async one.
//!
//! `src/streaming/rw.rs` is the single source of the writer. Its
//! medium-reaching functions are `async fn`s over `AsyncNor`. For the
//! synchronous API (`VirtualNor` devices) this script emits a copy of every
//! private `async fn` declared inside an `impl ... RwFs` block with exactly
//! these token rewrites, nothing else:
//!
//! - `async fn NAME` becomes `fn NAME_sync`;
//! - a call `self.NAME(` of such a function becomes `self.NAME_sync(`;
//! - every `.await` is removed;
//! - `checkpoint` (the cooperative yield point) becomes an empty fn.
//!
//! The result is the pre-LFS-5 synchronous code shape (no futures on the
//! stack; same frames), so a sync-only user keeps the LFS-3C memory posture
//! and links no async state machines. Comments, strings and character
//! literals are copied verbatim and never rewritten.

use std::{env, fs, path::Path};

#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    Code,
    Skip, // comment, string, char literal: copied verbatim
}

/// Splits Rust source into code and non-code (comments, literals) spans.
fn spans(src: &str) -> Vec<(Kind, usize, usize)> {
    let b = src.as_bytes();
    let mut out = vec![];
    let (mut i, mut start) = (0, 0);
    let push = |out: &mut Vec<_>, kind, s, e| {
        if s < e {
            out.push((kind, s, e))
        }
    };
    while i < b.len() {
        let rest = &b[i..];
        let skip_end = if rest.starts_with(b"//") {
            Some(src[i..].find('\n').map_or(b.len(), |n| i + n))
        } else if rest.starts_with(b"/*") {
            let mut depth = 0;
            let mut j = i;
            loop {
                if b[j..].starts_with(b"/*") {
                    depth += 1;
                    j += 2;
                } else if b[j..].starts_with(b"*/") {
                    depth -= 1;
                    j += 2;
                    if depth == 0 {
                        break Some(j);
                    }
                } else {
                    j += 1;
                }
            }
        } else if rest.starts_with(b"r#\"") || rest.starts_with(b"r\"") || rest.starts_with(b"br\"")
        {
            let open = i + rest.iter().position(|&c| c == b'"').unwrap();
            let hashes = open - i - if rest[0] == b'b' { 2 } else { 1 };
            let close = format!("\"{}", "#".repeat(hashes));
            Some(open + 1 + src[open + 1..].find(&close).unwrap() + close.len())
        } else if rest[0] == b'"' {
            let mut j = i + 1;
            while b[j] != b'"' {
                j += if b[j] == b'\\' { 2 } else { 1 };
            }
            Some(j + 1)
        } else if rest[0] == b'\'' {
            // Char literal ('x', '\n', '\u{..}') vs lifetime ('a).
            if rest.get(1) == Some(&b'\\') {
                Some(i + 2 + src[i + 2..].find('\'').unwrap() + 1)
            } else {
                let c = src[i + 1..].chars().next().unwrap();
                let after = i + 1 + c.len_utf8();
                (b.get(after) == Some(&b'\'')).then_some(after + 1)
            }
        } else {
            None
        };
        match skip_end {
            Some(end) => {
                push(&mut out, Kind::Code, start, i);
                push(&mut out, Kind::Skip, i, end);
                i = end;
                start = end;
            }
            None => i += 1,
        }
    }
    push(&mut out, Kind::Code, start, b.len());
    out
}

fn ident_at(code: &[u8], i: usize) -> Option<&str> {
    let start_ok = i == 0 || !(code[i - 1].is_ascii_alphanumeric() || code[i - 1] == b'_');
    if !start_ok {
        return None;
    }
    let len = code[i..]
        .iter()
        .take_while(|c| c.is_ascii_alphanumeric() || **c == b'_')
        .count();
    (len > 0).then(|| std::str::from_utf8(&code[i..i + len]).unwrap())
}

fn main() {
    let path = Path::new("src/streaming/rw.rs");
    println!("cargo:rerun-if-changed={}", path.display());
    let src = fs::read_to_string(path).unwrap();
    let spans = spans(&src);
    // Code bytes only (non-code masked with spaces) for structure scanning.
    let mut masked = src.clone().into_bytes();
    for &(kind, s, e) in &spans {
        if kind == Kind::Skip {
            for c in &mut masked[s..e] {
                if *c != b'\n' {
                    *c = b' ';
                }
            }
        }
    }
    let code = &masked[..];
    let mut skip = vec![false; src.len()];
    for &(kind, s, e) in &spans {
        if kind == Kind::Skip {
            skip[s..e].fill(true);
        }
    }

    // `impl` blocks of RwFs: their brace ranges.
    let mut impls = vec![];
    let text = std::str::from_utf8(code).unwrap();
    for (at, _) in text.match_indices("\nimpl") {
        let open = at + text[at..].find('{').unwrap();
        if !text[at..open].contains("RwFs<") || text[at..open].contains(" for ") {
            continue;
        }
        impls.push((open, matching(code, open)));
    }

    // Private `async fn`s inside those blocks: (name, start, end).
    let mut fns = vec![];
    for (at, _) in text.match_indices("async fn ") {
        if !impls.iter().any(|&(s, e)| s < at && at < e) {
            continue;
        }
        let line = &text[text[..at].rfind('\n').unwrap() + 1..at];
        if line.trim() != "" {
            continue; // `pub async fn` wrappers stay async-only
        }
        let name = ident_at(code, at + 9).unwrap().to_string();
        let open = at + text[at..].find('{').unwrap();
        fns.push((name, at, matching(code, open) + 1));
    }
    assert!(fns.len() > 30, "async set not found ({})", fns.len());
    let names: Vec<&str> = fns.iter().map(|f| f.0.as_str()).collect();

    let mut out = String::from(
        "// @generated by build.rs from src/streaming/rw.rs (LFS-5): the synchronous\n\
         // writer. Do not edit; edit the async source instead.\n\
         impl<'id, D: VirtualNor, const CACHE: usize> RwFs<'id, '_, D, CACHE> {\n",
    );
    for (name, start, end) in &fns {
        if name == "checkpoint" {
            // The cooperative yield point: nothing to yield to when synchronous.
            out.push_str("    #[inline(always)]\n    fn checkpoint_sync(&mut self) {}\n\n");
            continue;
        }
        let mut i = *start;
        let mut piece = String::new();
        // Carry the attribute lines (`#[...]`) directly above the fn.
        let mut attrs = vec![];
        let mut line_end = src[..*start].rfind('\n').unwrap();
        while let Some(line_start) = src[..line_end].rfind('\n') {
            let line = src[line_start + 1..line_end].trim();
            if line.starts_with("#[") {
                attrs.push(line);
            } else if !line.starts_with("///") {
                break;
            }
            line_end = line_start;
        }
        for attr in attrs.iter().rev() {
            piece.push_str("    ");
            piece.push_str(attr);
            piece.push('\n');
        }
        piece.push_str("    ");
        while i < *end {
            if !skip[i] {
                if code[i..].starts_with(b"async fn ") && i == *start {
                    piece.push_str("fn ");
                    piece.push_str(name);
                    piece.push_str("_sync");
                    i += 9 + name.len();
                    continue;
                }
                if code[i..].starts_with(b".await") && ident_at(code, i + 1) == Some("await") {
                    i += 6;
                    continue;
                }
                if let Some(id) = ident_at(code, i) {
                    let after = i + id.len();
                    if names.contains(&id)
                        && code[after..].starts_with(b"(")
                        && called_on_self(code, i)
                    {
                        piece.push_str(id);
                        piece.push_str("_sync");
                        i = after;
                        continue;
                    }
                    piece.push_str(&src[i..after]);
                    i = after;
                    continue;
                }
            }
            let c = src[i..].chars().next().unwrap();
            piece.push(c);
            i += c.len_utf8();
        }
        out.push_str(&piece);
        out.push_str("\n\n");
    }
    out.push_str("}\n");
    let dest = Path::new(&env::var("OUT_DIR").unwrap()).join("rw_sync.rs");
    fs::write(dest, out).unwrap();
}

/// Index of the `}` matching the `{` at `open` (code bytes only).
fn matching(code: &[u8], open: usize) -> usize {
    let mut depth = 0;
    for (j, &c) in code.iter().enumerate().skip(open) {
        match c {
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return j;
                }
            }
            _ => {}
        }
    }
    panic!("unbalanced braces");
}

/// True if the identifier at `i` is a method called directly on `self`
/// (`self.name(` with optional whitespace/newlines around the dot).
fn called_on_self(code: &[u8], i: usize) -> bool {
    let mut j = i;
    while j > 0 && code[j - 1].is_ascii_whitespace() {
        j -= 1;
    }
    if j == 0 || code[j - 1] != b'.' {
        return false;
    }
    j -= 1;
    while j > 0 && code[j - 1].is_ascii_whitespace() {
        j -= 1;
    }
    j >= 4 && &code[j - 4..j] == b"self" && ident_at(code, j - 4) == Some("self")
}

// SPDX-License-Identifier: BSD-3-Clause
