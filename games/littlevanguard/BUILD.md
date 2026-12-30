# Build

From the top folder of the source tree, in Git Bash, Linux or macOS:

```sh
games/littlevanguard/build.sh          # target/examples/LVANG.XAP
```

On the card: `LVANG.XAP` and `LVANG.xai` go to `bin/`, `assets/audio/LVAUDIO.PAK` goes to
`assets/`. Without the sound file the game plays its effects only.

Tests on the computer, in this folder: `cargo test --release`.

In a browser:

```sh
cargo build --manifest-path sim/Cargo.toml --target wasm32-unknown-unknown --release
node sim/serve.mjs                     # then open http://127.0.0.1:8787/
```
