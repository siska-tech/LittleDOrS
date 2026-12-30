# Guide for AI coding agents

Facts and rules for writing a LittleDOʳS application. People can read it too.

## Where to work

- Write applications in `sdk/examples/samples/src/NAME.rs`. Copy `template.rs`
  (game) or `sdk/examples/gui/src/lib.rs` (forms, lists, text in Japanese).
- Do not change `crates`, `boards` or `vendor` for an application. If a call is
  missing, say so; do not invent an operation number.
- [docs/API.md] is the complete list of calls. What is not there
  does not exist: no threads, no heap by default, no network, no real-time
  clock, no battery level.

## Add an application called `NAME`

1. `sdk/examples/samples/src/NAME.rs` with a type that implements
   `littledors_kit::App`, and `pub mod NAME;` in `samples/src/lib.rs`.
2. `sdk/examples/xap/src/NAME.rs`: three lines, copy `xap/src/stars.rs`.
3. A `[[bin]]` entry in `sdk/examples/xap/Cargo.toml`.
4. A line in the `match` of `sdk/examples/sim/src/main.rs`.
5. `sdk/examples/xai/NAME.xai`: the name and icon on the home screen.

## Check your work

```sh
cd sdk/examples
cargo test                                             # includes a start/stop test
cargo run -p littledors-example-sim -- NAME 500 right:300 shot   # PNG + WAV
./build.sh NAME                                        # target/examples/NAME.XAP
```

Look at the PNG. "refused requests" must be `[]`: each entry is a call that the
real Core would refuse too. Add a test to `sdk/examples/sim/tests`.

A result of the simulator is not a result of the device. Never write that
something "works on hardware" unless a person tried it there.

## Rules of the platform

- `#![no_std]`. No `std`, no `alloc`, no `println!`. Integers, not floats: the
  code is Armv6-M (Thumb-1), floating point is slow software.
- The Core calls `STEP`; each call must return within a few milliseconds. A
  call that never returns ends in a watchdog restart. The kit does this for
  you as long as `update` and `draw` have no endless loop.
- State belongs in the `App` struct. `new()` must be a `const fn`. Values that
  are zero cost no room in the file; large tables go into `static`.
- Memory: the kit takes about 105 KiB (a picture of 320 x 320 bytes). About
  323,000 bytes are free on a PicoCalc for the image, all state and the stack.
- The stack is 8 KiB (`stack` in `build.sh`). No large arrays in functions, no
  deep recursion.
- Files: only `/sd/data` can be written. Names: letters, digits, `.`, `-`, `_`,
  at most 32. A file can be cut short or changed: check what you read. Call
  `save` once, then look at `state()`. Never save in every update.
- There may be no card, a locked card, or no sound. Go on without.
- Keys: `held` for movement, `pressed` for actions. `Esc` must lead out of the
  program.
- Text: the 6 x 8 font has ASCII only. For Japanese or Vietnamese use the GUI
  sample.
- Do not index with unchecked numbers. A panic stops the program for good.

## Style

- `cargo fmt` is not used here; follow the file you edit. Comments say why.
- `// SPDX-License-Identifier: Apache-2.0` on the first line of each file.
- Use only art, sound and code that you made for the program or whose licence
  allows it, and write the licence down.
