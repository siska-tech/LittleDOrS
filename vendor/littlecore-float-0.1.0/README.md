# littlecore-float

Allocation-free ASCII decimal parsing and formatting for IEEE 754 binary32 and binary64.

```rust
use littlecore_float::{format_f64, parse_f32, parse_f64};
assert_eq!(parse_f32(b"-1.25e2"), Ok(-125.0));
assert_eq!(parse_f64(b"-0").unwrap().to_bits(), (-0.0_f64).to_bits());

let mut out = [0u8; littlecore_float::MAX_SHORTEST_LEN];
let len = format_f64(12.5, &mut out).unwrap();
assert_eq!(&out[..len], b"12.5");
```

Parsing consumes a complete ASCII decimal literal with optional sign, decimal point and exponent, up to 4,096 bytes. There must be a digit before or after the decimal point, and an exponent requires digits. Whitespace, non-decimal syntax, literal infinity and literal NaN return errors. Both widths round directly to nearest, ties-to-even, including at the subnormal and overflow boundaries.

Formatting writes to caller-owned output. The default selects the shorter fixed or scientific shortest representation. `Format` selects a layout or precision. Supported precision is 0–64 fractional digits for fixed and 1–64 significant digits for scientific/significant. Both widths preserve the sign of zero and format special values as `inf`, `-inf` and `NaN`. An undersized output returns `FormatError::Capacity { needed }` and remains unchanged.

| Cargo feature | Role |
| --- | --- |
| `format` | Both shortest formatters. |
| `format-precision` | Fixed and significant-digit output, including scientific notation. Enables `format`. Enabled by default. |
| `raw-table` | Parsing with the uncompressed TinyPow5 table. |

`parse_*_with_scratch` can place the 768-byte exact fallback digit buffer with the caller. `format_*_with_scratch` can likewise place the 373-byte precision digit buffer with the caller. Both use bounded native frames for arithmetic. The crate uses `no_std`, requires no heap, and forbids unsafe code in its sources.

Disabling default features preserves the parsers and omits formatting. An executable that uses only formatting can discard the parser and TinyPow5 at link time.
