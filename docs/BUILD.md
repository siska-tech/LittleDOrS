# Build the product

You need this only to change the Core or the standard applications. For programs
see the [SDK guide](SDK.md).

## Tools

- Rust: `rust-toolchain.toml` names the version. Targets `thumbv6m-none-eabi` and
  `thumbv8m.main-none-eabi`; component `llvm-tools` for the CPU model
- Node.js 22 or newer
- PowerShell 7 (`pwsh`)
- `bash` (Git Bash on Windows)

The release was built on Windows 11. Linux and macOS should work, but were not
tried.

## 0.2.0 Core

The 0.2.0 downloads update the Core partition of an existing installation.
Build the AUTO Core with:

```sh
features=firmware,stage1-upload,app-lifecycle,stage4d-storage,immutable-assets,general-xsv-8
cargo rustc --locked -p littledors-pico2 --bin littledors-pico2 \
  --target thumbv8m.main-none-eabi --profile pico2-rw \
  --features "$features,psram-auto" -- \
  -C link-arg=--icf=safe -C llvm-args=-enable-machine-outliner=always
```

Select `psram-pio` for the fixed PRODUCT Core used by the Recovery download.
See the [0.2.0 update guide](releases/0.2.0/README.md) for the packaged UF2.
The full-media commands below describe the original installation layout.

## Media

```sh
cargo fetch --locked
for d in apps tools/product-media sdk/template; do (cd $d && cargo fetch --locked); done
bash scripts/app16/build-product.sh target/media
node scripts/release/media-uf2.mjs target/media target/littledors.uf2
```

`target/media/SHA256SUMS` lists the results. Building the same source twice, in
different folders, gives the same bytes: that is tested for every release.

Three parts are taken as finished files instead of being compiled: the basic
file system image and the USB file service (`boards/picocalc/base`), and the
Japanese service (`boards/picocalc/ime-il5b`). A README beside them tells where
they come from.

| File | Flash address |
| --- | --- |
| `core.uf2` | 0x10000000, up to 256 KiB |
| `system.lfs` | 0x10040000: internal file system (read-only) and fonts |
| `usbfile.extent` | 0x10300000: USB file service |
| `imejp-sd.extent` | 0x10340000: Japanese service |

## Programs for the card

These may run one after the other; each puts its files into `target/examples`:

```sh
bash sdk/examples/build.sh             # the samples
bash demos/overdrive/build.sh          # the megademo OVERDRIVE
bash games/littlevanguard/build.sh
bash games/littlesorcery/build.sh      # with scenarios and languages
```

## Tests

```sh
bash scripts/test-host.sh 4            # everything that runs on a PC
```

### The CPU model

The model runs the real firmware on an emulated RP2350. The emulator is
[rp2350js](https://github.com/c1570/rp2350js) (MIT), commit `b0d4cd4`, built with
its own instructions:

```sh
export M6_RP2350_MODEL=/path/to/rp2350js/dist/cjs
node scripts/product/run-model.mjs target/media - target/run screen-command
node scripts/product/run-model.mjs target/media card target/run game:/sd/bin/stars.xap:s
```

`card` is a folder with the content of an SD card. The last word is the scenario:
`game:PATH:LETTER` starts a program from the home screen by its first letter. The
pictures and a log are in `target/run`. One run takes 10 to 60 minutes.

A pass in the model is not a pass on the device. The model does not know the
signals of the display, the timing of real cards or what sound is like.
