# OVERDRIVE

A megademo for LittleDOʳS on the PicoCalc: eight scenes in 3 minutes 37 seconds,
with music for six voices. Written in Rust without a frame buffer, an allocator or
other crates. It is an ordinary application: it uses the public interfaces for
display, sound and keys, and gives everything back when it ends.

```sh
demos/overdrive/build.sh      # target/examples/OVRDRIVE.XAP
cargo test --manifest-path demos/overdrive/Cargo.toml
```

Copy `OVRDRIVE.XAP` and `OVRDRIVE.xai` to `bin` on the card.

| Key | |
| --- | --- |
| `Esc` | end |
| `Space`, `Enter`, `N` | next scene |
| `P`, `Backspace` | previous scene |
| `1` to `8` | go to a scene |
| `L` | repeat |
| `B` | as many frames as possible |

How it works: [ARCHITECTURE.md](ARCHITECTURE.md). The look: [ART-DIRECTION.md](ART-DIRECTION.md).
Where everything comes from: [LICENSES.md](LICENSES.md).
