# LittleDOʳS

**A tiny operating environment for handheld microcontroller computers, written in Rust.**

[![SISKA TECH, Independent Computing Lab](docs/images/siska-tech.svg)](https://siska-tech.github.io/)

[日本語](README.ja.md)

LittleDOʳS turns a ClockworkPi PicoCalc with a Raspberry Pi Pico 2 into a small
pocket computer: a home screen, an editor, a spreadsheet, a calculator, a
Japanese input method, a command line, and an SD card full of programs that
anyone can write.

It is a hobby project. In the early 2000s, small handhelds such as P/ECE came
with everything you needed to make your own games, and people did. LittleDOʳS
wants to bring that feeling to a microcontroller of today.

**Watch the video (77 seconds):**

[![Introduction video of LittleDOʳS 0.1.0 on YouTube](docs/images/video.png)](https://youtu.be/LY8v7UNe2Yw)

![LittleVanguard](docs/images/vanguard.png) ![LittleSorcery](docs/images/sorcery.png) ![Star Steps, a sample game](docs/images/stars.png) ![A sample with standard controls](docs/images/gui.png) ![The drawing sample](docs/images/drawing.png)

## What it is

- **Pure Rust.** Core, services and applications, `no_std`, without a C runtime.
- **Native applications.** A program is a small file of Thumb code (XAP). It
  runs directly on the CPU, not in an interpreter.
- **Modular device services.** Drivers and services are modules of their own
  (XSV) behind a small, versioned binary interface.
- **Original games and applications.** Seven standard applications, the
  megademo OVERDRIVE, the three-stage shooter LittleVanguard, the role-playing game
  LittleSorcery and a small sample game, all with source. Other LittleDOʳS games are separate packages and not part of this release.
- **Real-time graphics and audio.** 320 x 320 colours, 16 kHz stereo PCM.
- **Multilingual text input.** Japanese with kana-kanji conversion, Vietnamese
  Telex, and English. The user interface speaks all three.
- **Programs live on the SD card.** Copy a file to `/bin` and it is on the home
  screen. **You do not write the Flash again to change programs.**
- **An SDK for people.** Samples of 100 lines, a simulator that runs on your
  PC, and a [guide for AI coding agents](AGENTS.md).

## Status

Version **0.2.0** for the PicoCalc with an RP2350 (Pico 2, 4 MiB Flash).
What was measured on a real device and what was only seen in a CPU model is
listed separately in [Test results]. Please read the
[known limitations] first. The most important one:

> **Do not switch the device off, and do not take the SD card out, while it is
> saving.** LittleDOʳS writes files carefully, but it does not promise that
> your data survives a power cut. Keep copies of files that matter.

LittleDOʳS is made for fun. It is not meant for medical, safety or industrial
use. It comes without any warranty.

## Install

For an existing installation, get the [0.2.0 release](https://github.com/siska-tech/LittleDOrS/releases/tag/v0.2.0) and follow the [AUTO Core update guide](docs/releases/0.2.0/README.md).
The separate Compatibility / Recovery download uses the fixed PRODUCT profile.
For first-time setup, use the [0.1.2 release](https://github.com/siska-tech/LittleDOrS/releases/tag/v0.1.2) and follow [Install], then update the Core.

The [manual] lists the keys of every application.

## Write a program

```rust
use littledors_kit::{App, Canvas, Flow, Os, keys};

struct Hello { x: i32 }

impl App for Hello {
    fn update(&mut self, os: &mut Os<'_>) -> Flow {
        if os.keys.held(keys::RIGHT) { self.x += 2 }
        if os.keys.pressed(keys::ESC) { Flow::Exit } else { Flow::Continue }
    }
    fn draw(&mut self, c: &mut Canvas) {
        c.clear(1);
        c.text(self.x, 150, 2, 10, "HELLO, POCKET");
    }
}

littledors_kit::app!(Hello, Hello { x: 60 });
```

```sh
cd sdk/examples
cargo run -p littledors-example-sim -- stars 300 space 500 shot   # on your PC
./build.sh stars                                                 # for the device
```

Start with [the SDK guide]. Then:

| Document | About |
| --- | --- |
| [API] | every call an application can make |
| [XAP and XSV] | the module format and the life of a module |
| [XLINK] | the serial link to a host computer |
| [Build] | the whole product from source, and the tests |
| [Changes](CHANGELOG.md), [plans](ROADMAP.md) | |

## What is in this repository

| Folder | Content |
| --- | --- |
| `crates` | the parts of the Core that run anywhere: loader, scheduler, storage, SDK, GUI, simulator |
| `boards` | the Core for RP2350 and RP2040, and the media of the PicoCalc |
| `apps` | the standard applications and their host tests |
| `sdk/examples` | **start here**: a small kit, samples, a game template, a game |
| `demos/overdrive` | the megademo OVERDRIVE |
| `games/littlevanguard` | a larger game: stages, bosses, music from the card, browser version |
| `games/littlesorcery` | an action role-playing game: scenarios and languages as files, FM music |
| `sdk/template` | modules on the plain interface: services, C, MEGADEMO |
| `tools`, `scripts` | packer, media builder, CPU model runner |
| `vendor` | third-party crates with the changes this project needs |

## Licence

Copyright 2026 Siska Tech Lab. LittleDOʳS is licensed under the
[Apache License 2.0](LICENSE).
[Third-party notices](THIRD-PARTY-NOTICES.md) lists the works of others:
fonts, crates, drivers. The Japanese dictionary on the SD card is a separate
file under CC BY-SA 4.0.

PicoCalc is a product of ClockworkPi, Raspberry Pi Pico of Raspberry Pi Ltd.,
P/ECE of AQUAPLUS. This project is not connected with them.
