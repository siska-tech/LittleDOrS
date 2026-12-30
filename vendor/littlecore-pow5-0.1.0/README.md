# littlecore-pow5

Read cached normalized powers over exponents −342 through +308. Each entry is `[high_u64, low_u64]`. These are the Rust decimal parser's normalized approximations. For nonnegative exponents use the high 128 bits (or left shift an exact small power). Negative exponents normalize the exact reciprocal and round up for −27 through −1, down for −342 through −28.

```rust
let five = littlecore_pow5::BUILTIN.exponent(1).unwrap();
assert_eq!(five, [0xa000000000000000, 0]);
```

The built-in table uses 1,518 bytes of immutable storage. Lookup restores one row with no expansion buffer. The `raw-table` feature exposes raw reference lookup functions. When using the packed API, link-time reachability determines whether the raw table is retained.

External data uses the same fixed layout. Each group is 16 anchor bytes (two little-endian words, high word first) then two little-endian correction bytes (two bits per row, starting at the least significant bit). Every 32 rows and at the final 11-row block, a little-endian CRC-16 with polynomial 0x1021 and initial value 0xffff XOR the zero-based block index follows the group data. Unused correction slots are zero. `PackedTable::verify` checks length, structure and CRC once. Use trusted provenance for numerical authenticity.
