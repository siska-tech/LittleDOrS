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
