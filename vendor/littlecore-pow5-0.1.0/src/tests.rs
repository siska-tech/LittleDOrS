use super::*;

#[test]
fn every_row_matches_reference_in_all_lookup_paths() {
    let verified = PackedTable::verify(PACKED_POW5).unwrap();
    for index in 0..TABLE_ROWS {
        let expected = raw_row(index);
        assert_eq!(BUILTIN.row(index), expected, "row {index}");
        assert_eq!(verified.row(index), expected, "row {index}");
        assert_eq!(BUILTIN.exponent(MIN_EXPONENT + index as i32), expected);
    }
    for exponent in [i32::MIN, MIN_EXPONENT - 1, MAX_EXPONENT + 1, i32::MAX] {
        assert_eq!(verified.exponent(exponent), Err(Error::OutOfRange));
    }
    assert_eq!(BUILTIN.row(TABLE_ROWS), Err(Error::OutOfRange));
    assert_eq!(BUILTIN.row(usize::MAX), Err(Error::OutOfRange));
}

#[test]
fn rejects_every_single_bit_flip_and_noncanonical_lengths() {
    let mut changed = *PACKED_POW5;
    for offset in 0..changed.len() {
        for bit in 0..8 {
            changed[offset] ^= 1 << bit;
            assert_eq!(
                PackedTable::verify(&changed).err(),
                Some(Error::Checksum),
                "{offset}:{bit}"
            );
            changed[offset] ^= 1 << bit;
        }
        assert_eq!(
            PackedTable::verify(&changed[..offset]).err(),
            Some(Error::Malformed)
        );
    }
    assert_eq!(
        PackedTable::verify(&[0; PACKED_BYTES + 1]).err(),
        Some(Error::Malformed)
    );
    let mut swapped = *PACKED_POW5;
    let (first, rest) = swapped.split_at_mut(BLOCK_BYTES);
    first.swap_with_slice(&mut rest[..BLOCK_BYTES]);
    assert_eq!(PackedTable::verify(&swapped).err(), Some(Error::Checksum));
}

#[test]
fn rejects_bad_fields_even_with_correct_checksum() {
    for (index, offset, mask) in [(0, 7, 0x80), (0, 16, 3), (20, 35, 0x80)] {
        let mut changed = *PACKED_POW5;
        let start = index * BLOCK_BYTES;
        let end = (start + BLOCK_BYTES).min(PACKED_BYTES) - 2;
        changed[start + offset] ^= mask;
        let checksum = crc16(&changed[start..end], index);
        changed[end..end + 2].copy_from_slice(&checksum.to_le_bytes());
        assert_eq!(PackedTable::verify(&changed).err(), Some(Error::Malformed));
    }
}
