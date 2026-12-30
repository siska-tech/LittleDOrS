# SDK guide

This page takes you from nothing to a program of your own on the home screen.

## What you need

- Rust (rustup reads `rust-toolchain.toml` and installs the right version) with
  the target `thumbv6m-none-eabi`: `rustup target add thumbv6m-none-eabi`
- A C linker for the simulator and the packer, as for any Rust program
- `bash`. On Windows: Git Bash

You do **not** need a device to start, and you never write the Flash of the
device to try a program.

## 1. See the samples on your PC

```sh
cd sdk/examples
cargo test
cargo run -p littledors-example-sim -- stars 300 space 500 shot right:800 shot
```

The simulator runs the program against the display, sound and file code of the
real Core and writes pictures (`target/sim/*.png`) and the sound (`.wav`). A
number waits that many milliseconds, `right` presses a key, `right:800` holds
it, `shot` takes a picture. "refused requests" lists every call that the Core
did not accept: it should be empty.

The simulator does not know how fast the device is.

## 2. Build for the device

```sh
./build.sh            # all samples, or: ./build.sh stars
```

The files are in `target/examples` at the top of the repository.

## 3. Run it on the device

Copy `STARS.XAP` and `sdk/examples/xai/STARS.xai` to the folder `/bin` of an SD
card and put the card into the PicoCalc. The home screen shows it under
"Games". Without the `.xai` file it appears with its file name.

Choose a file name that no internal program has: `LAUNCHER`, `FILES`, `CALC`,
`EDIT`, `EDITOR`, `NOTES`, `SHEET`, `ORGANIZER`, `LITTWREN`, `MEM` and `HELLO` are
taken, and the internal program wins.

Do not take the card out while a program saves.

## 4. Make your own

Copy the template. Six small steps are listed in [AGENTS.md](../AGENTS.md); they
are the same for people.

### The samples

| Sample | Shows |
| --- | --- |
| `first` | the smallest program: plain ABI, no kit, about 150 bytes |
| `drawing` | lines, shapes, sprites, the palette, how only changed rows are sent |
| `input` | keys held and pressed, the code of the last key |
| `audio` | four voices of simple sound |
| `storage` | save a file and read it again, with every error on the screen |
| `template` | a game skeleton: title, play, pause, end, best score |
| `stars` | a small complete game with three levels |
| `gui` | a form with the standard controls, in three languages |
| `megademo` | nine scenes of effects; source in `sdk/template/src/bin/megademo.rs`, build see below |

A larger game to read is in `games/littlevanguard`: music streamed from the card, saved
progress, bosses, and the same code in a browser. `games/littlesorcery` keeps its rooms,
texts and music in files on the card: its tutorial leads to a scenario of your own.

### The kit

`sdk/examples/kit` is about 1,000 lines, and it is meant to be read and changed.

```rust
pub trait App {
    fn start(&mut self, os: &mut Os<'_>) {}          // once
    fn update(&mut self, os: &mut Os<'_>) -> Flow;   // 30 times a second
    fn draw(&mut self, canvas: &mut Canvas);         // paint the whole picture
}
```

- `Canvas`: 320 x 320 pixels, 256 colours that you choose. `clear`, `pixel`,
  `fill`, `frame`, `line`, `disc`, `sprite`, `text`, `text_center`, `number`.
  Everything is clipped, so any coordinate is safe.
- `os.keys`: `held(keys::LEFT)`, `pressed(keys::A)`, `last`.
- `os.sound`: `play(Wave::Square, 440, 100, 200)`.
- `os.files`: `save("GAME.DAT", &bytes)`, then `state()`; `os.load(...)`.
- `os.now_us`: microseconds since the start. There is no calendar.

Drawing is lazy: paint everything each time, and the kit sends only the rows
that are different.

### Limits

| | |
| --- | --- |
| Memory of a program, all together | about 323,000 bytes on a PicoCalc with RP2350 |
| The kit with its picture | about 105 KiB of that |
| Stack | 8 KiB in `build.sh` |
| Processor | the code is Armv6-M (Thumb-1), so whole numbers are fast and floating point is slow |
| Display | sending all 320 x 320 pixels takes a good part of a frame: change less, run faster |
| Sound | 16 kHz, 16 bit, stereo |
| Files | write in `/sd/data` only; the kit saves up to 1 KiB at a time |

## The home screen entry: `NAME.xai`

A text file (UTF-8) beside `NAME.XAP`, one `key=value` in a line:

```
name=Star Steps
name.ja=スターステップ
short=StarSteps
category=games
desc=Collect the stars, reach the door
genre=Platform
version=0.1.0
icon=game
```

`category` is one of `system`, `tools`, `office`, `media`, `games`, `other`.
`name`, `short`, `desc` and `genre` can have `.ja` and `.vi` forms. See the
files in `sdk/examples/xai`.

## Services and other languages

`sdk/template` has the plain interface without the kit: applications and
services (XSV) in Rust, and an application in C. Make a project of your own from
it and build a service (PowerShell 7):

```sh
cargo build --release -p littledors-runtime --bin littledors-pack
pwsh scripts/build-external-sdk.ps1 -Destination ../my-service -Packer target/release/littledors-pack.exe
cd ../my-service
pwsh ./Build.ps1 -Kind service      # target/EXTERNAL.XSV
```

In the same project `pwsh ./Build.ps1 -Fixture megademo -Relocatable` builds the
MEGADEMO. On Linux and macOS the packer has no `.exe`. The `README.md` in the new project
tells the rest.

A service is started by the Core when the device starts, from a list in the
internal Flash. A service on the SD card is not started. Installing one means
building your own media ([Build](BUILD.md)) and writing the Flash, so please
begin with an application.

## The CPU model

`scripts/product/run-model.mjs` runs the real Core and your real XAP file in
an emulator of the RP2350, with display, keyboard and SD card. It is slow (many
minutes for a short run) but it executes the actual machine code. [Build](BUILD.md)
tells how to set it up. It does not know the electrical side, real SD cards or
the exact speed.
