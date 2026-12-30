//! Borrowed path components (LFS-6.1 WP-06, adopted from LittleCore Phase 4).
//! Splits without copying; callers define all path policies (empty, `.`,
//! `..`, length limits).

#[inline]
pub fn skip(mut input: &[u8], separators: [u8; 2]) -> &[u8] {
    while let Some((head, tail)) = input.split_first() {
        if *head != separators[0] && *head != separators[1] {
            break;
        }
        input = tail;
    }
    input
}

#[inline]
pub fn take<'a>(input: &mut &'a [u8], separators: [u8; 2]) -> Option<&'a [u8]> {
    let remainder = skip(input, separators);
    if remainder.is_empty() {
        *input = remainder;
        return None;
    }
    let end = remainder
        .iter()
        .position(|byte| *byte == separators[0] || *byte == separators[1])
        .unwrap_or(remainder.len());
    let (component, suffix) = remainder.split_at(end);
    *input = suffix;
    Some(component)
}

#[cfg(test)]
mod tests {
    use super::{skip, take};

    const SLASH: [u8; 2] = [b'/'; 2];

    type Parts<'a> = ([&'a [u8]; 4], usize, &'a [u8]);

    fn parts(mut input: &[u8], separators: [u8; 2]) -> Parts<'_> {
        let mut out: [&[u8]; 4] = [b""; 4];
        let mut count = 0;
        while let Some(part) = take(&mut input, separators) {
            out[count] = part;
            count += 1;
        }
        (out, count, input)
    }

    #[test]
    fn components_never_empty_and_runs_collapse() {
        let (out, count, rest) = parts(b"//a///bc/", SLASH);
        assert_eq!((&out[..count], rest), (&[&b"a"[..], b"bc"][..], &b""[..]));
        let (_, count, rest) = parts(b"", SLASH);
        assert_eq!((count, rest), (0, &b""[..]));
        let (_, count, rest) = parts(b"///", SLASH);
        assert_eq!((count, rest), (0, &b""[..]));
    }

    #[test]
    fn suffix_keeps_its_separators_for_the_caller() {
        // Callers test "is there more after this component" on the suffix.
        let mut input: &[u8] = b"dir//";
        assert_eq!(take(&mut input, SLASH), Some(&b"dir"[..]));
        assert_eq!(input, b"//");
        assert!(skip(input, SLASH).is_empty());
    }

    #[test]
    fn two_separators_and_dots_are_plain_bytes() {
        let (out, count, _) = parts(b"a\\b/./..", *b"/\\");
        assert_eq!(&out[..count], &[&b"a"[..], b"b", b".", b".."][..]);
        // With only '/', a backslash is part of the name.
        let (out, count, _) = parts(b"a\\b", SLASH);
        assert_eq!(&out[..count], &[&b"a\\b"[..]][..]);
    }

    #[test]
    fn components_borrow_from_the_input() {
        let path = *b"/x/yz";
        let mut input: &[u8] = &path;
        let first = take(&mut input, SLASH).unwrap();
        assert_eq!(first.as_ptr(), path[1..].as_ptr());
        assert_eq!(
            take(&mut input, SLASH).unwrap().as_ptr(),
            path[3..].as_ptr()
        );
    }
}

// SPDX-License-Identifier: BSD-3-Clause
