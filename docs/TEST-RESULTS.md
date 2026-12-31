# Test results of 0.1.2

Three kinds of evidence, never mixed:

- **Host**: tests on a PC. The same source, compiled for the PC.
- **Model**: the real firmware and program files on an emulated RP2350 with a
  display, a keyboard and an SD card. A pass says that the machine code does the
  right thing. It says nothing about signals, real cards, sound or true speed.
- **Hardware**: one PicoCalc with a Pico 2 and two SD cards. The lines were tried with the
  release or with a version shortly before it, whose tested parts are the same.

`PASS`, `FAIL`, `NOT RUN` (nobody tried) and `DEFERRED` (left out on purpose) mean
what they say. A pass in the model is not a pass on hardware.

## What changed since 0.1.0, and what was repeated

0.1.1 changed the home screen (more programs, a full card is read in short steps) and one
letter shape in LittleVanguard. 0.1.2 draws the home screen before it reads the card. The
Core is otherwise the same as in 0.1.0. Only the lines of this section were done with
0.1.2. **The sections after it are the results of 0.1.0** and were not repeated, unless
they stand here too.

| Hardware, 0.1.2 | |
| --- | --- |
| Flash written by copying the UF2, all 4 MB read back and compared | PASS |
| `VER`, `MEM` and the lists of programs over USB | PASS |
| Left alone for one minute after the start, 19 programs on the card: no restart | PASS |
| The home screen as seen on the display: how fast it appears, names, icons, pages, keys | NOT RUN |
| A card with more than 19 programs | NOT RUN |
| LittleVanguard with the corrected title | NOT RUN |
| Applications, games, saving, Japanese input | NOT RUN with 0.1.2 |

| Host, 0.1.2 | |
| --- | --- |
| All host tests: 91 test programs, 438 tests | PASS |

| Model, 0.1.2, with the release firmware | |
| --- | --- |
| Title bar of the home screen, 19 programs on a card that answers after 3 ms | 0.36 s after its start (0.1.1: 1.9 s; 0.1.0: restarts) |
| Cards with 68 and 113 programs: start, find and run the last one | PASS |
| OVERDRIVE, LittleVanguard, LittleSorcery from a card with 19 programs: start, first pictures, end | PASS |
| Command line, status page, Native Shell, Memory | PASS |
| Editor, Notes, Sheet, settings: save, close and open again; Organizer: open and leave | PASS |
| LittleSorcery: three runs, each save replaces the one before | PASS |
| Japanese and Vietnamese input in the Editor and Notes, with and without the dictionary on the card | PASS |
| Card pulled out during a save, then put back | PASS |

In the model, all programs of the card are listed after 1 second with 19 programs, 4
seconds with 68 and 10 seconds with 113. A real card can take longer.

## Hardware

| | |
| --- | --- |
| Flash written, read back and compared | PASS |
| Start; version and free memory | PASS |
| Editor: new document, five saves over it, Japanese text | PASS |
| Notes, Sheet, Organizer: save and open again | PASS |
| Settings after switching the power off and on | PASS |
| Files written by the device read on a PC, `chkdsk` clean | PASS |
| Making the folders on a card with 32 KiB clusters, 24 times | PASS |
| Making the folders on a card with 4 KiB clusters, 8 times | PASS |
| Switching on, three times | PASS |
| Every internal application: open and leave | PASS |
| The small internal MEGADEMO: picture, sound, end | PASS |
| Sample game Star Steps: play, sound, end | PASS |
| Samples Drawing, Input, Audio, Storage: open, use, end | PASS |
| Japanese input in the Editor, saved, power off and on, opened again | PASS |
| Native Shell (`Ctrl+N`), `VER`, `REBOOT` | PASS |
| Installation by copying the UF2 to the `RP2350` drive, all 4 MB read back | PASS |
| Safe Mode, and back to a normal start | PASS |
| Megademo OVERDRIVE: picture, sound, end | PASS |
| Command line: one font, full list, start a program, back to the home screen | PASS |
| Name, copyright and licence at the start, on the command line and on the status page | PASS |
| Game LittleVanguard: picture, sound, keys, end | PASS |
| Game LittleSorcery: play, Japanese texts, sound, saved and continued twice, the release build | PASS |

## Left out on purpose (DEFERRED)

LittleDOʳS is a hobby computer, not an industrial product. These were not
done on a real device, and we make no claim about them:

| | |
| --- | --- |
| Power cut during a save | DEFERRED |
| Card pulled out during a save | DEFERRED |
| Long endurance runs | DEFERRED |
| Ten minutes or more of play in every program | DEFERRED |
| 30 minutes of typing Japanese without a break | DEFERRED |

Faults like these were injected in host tests and in the model, see below. **That is
no promise for a real card.**

## Host

All host tests ran in this source tree with `scripts/test-host.sh`: 90 test programs,
432 tests passed, 0 failed. They include power cuts at each sector write of a save, on a
simulated FAT card.

## Model

The emulated RP2350. Lines with two stars were run with the release firmware itself. Lines
with one star were run with the version before, which differs only in the name, copyright and
licence texts. The rest was run with a version whose command line was different. A scenario that failed because the test itself
was wrong, or that ran out of time, was corrected and repeated; the table shows the last
result. The detailed logs of these runs were lost afterwards by a mistake; the list of
results was kept.

| | |
| --- | --- |
| Save, close and open again: Editor, settings \*\* | PASS |
| Save, close and open again: Notes, Sheet, Organizer \* | PASS |
| Save with the Japanese input open \*\* | PASS |
| Card pulled out during a save, 9 runs at different places, then put back | PASS |
| Card left unfinished by a fault: no further writes, a message | PASS |
| Japanese input in the applications, dictionary on the card \* | PASS |
| First text after power-on, status page, command line, Native Shell, Memory \*\* | PASS |
| Littwren \* | PASS |
| MEGADEMO, GFXDEMO \* | PASS |
| Ten larger programs from the card (not part of this release) | PASS |
| Samples First, Drawing, Input, Audio, Storage, Template, Window | PASS |
| Start from the combined UF2 on a Flash with old content \*\* | PASS |
| Megademo OVERDRIVE, games LittleVanguard and LittleSorcery: start, first pictures, end \*\* | PASS |
| LittleSorcery: three runs, each save replaces the one before \*\* | PASS |
| Star Steps: start, first pictures, end \* | PASS |
| Opening the applications one after the other, in parts, partly with two test documents added to the Flash \* | PASS |
| 29 special cases of the Japanese input | NOT RUN with the release firmware; 24 cases passed with the version before, which has the same input engine |

## Known failure

A card that needs 20 ms for each sector, and is not faster when sectors are
written in one go, cannot create the folders in 1.5 seconds. Saving then fails with a
message (model). We have not met such a card.
