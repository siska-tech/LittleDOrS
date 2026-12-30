# LittleSorcery

An action role-playing game for the PicoCalc, and an engine to read and extend: five
areas, 15 rooms, two bosses, FM music, and the languages English, Japanese and Vietnamese.
The adventure is a file on the card, so a new one needs no new program.

![Title](docs/title.png) ![Village](docs/village.png)

| Action | PicoCalc | Also |
| --- | --- | --- |
| Move | arrows | `A` `D` |
| Talk, enter a door | `Up` | `W` |
| Jump, confirm | `F5` | `Z`, `Space` |
| Sword | `F4` | `X` |
| Fire | `Del` | `C` |
| Dash; back in a menu | `Backspace` | `V` |
| Potion | `F2` | `Q` |
| Inventory, map, options | `F1`, `F3`, `Tab` | `Enter` |
| End, on the title screen | `Esc` | |

Progress is noted at a shrine, with a new ability, and at the end of the adventure. It goes to
`/sd/data/LSAVE01.SAV` when the game ends: menu (`Enter` three times), Return to Title, `Esc`.
Switching the power off earlier loses it. The Japanese and Vietnamese texts
are drafts made with AI help and have not been reviewed by native speakers.

## Build

```sh
bash games/littlesorcery/build.sh     # from the top folder; Git Bash, Linux or macOS
```

Copy `target/examples/LSORCERY.XAP` and `LSORCERY.xai` to `bin/` on the card, and the
folders `scenarios` and `lang` from `target/examples/lsorcery/` to its top. Tests on the
computer: `cargo test --release` in this folder.

## Read on

- [SCENARIO-TUTORIAL.md](SCENARIO-TUTORIAL.md): step by step, from a changed speed to a scenario of your own
- [ARCHITECTURE.md](ARCHITECTURE.md), [SDK-USAGE.md](SDK-USAGE.md): the engine and how it uses the SDK
- [SCENARIO-FORMAT.md](SCENARIO-FORMAT.md), [ART-DIRECTION.md](ART-DIRECTION.md), [MUSIC-GUIDE.md](MUSIC-GUIDE.md): content
- [LOCALIZATION-ARCHITECTURE.md](LOCALIZATION-ARCHITECTURE.md), [TRANSLATION-GUIDE.md](TRANSLATION-GUIDE.md), [LANGUAGE-PACK-FORMAT.md](LANGUAGE-PACK-FORMAT.md), [FONT-PIPELINE.md](FONT-PIPELINE.md): languages
- [LICENSES.md](LICENSES.md): licence and origin

Sizes and times in these pages were measured on a computer or in a processor model, not on
a PicoCalc.
