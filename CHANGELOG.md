# Changes

## 0.1.2

- The home screen appears at once. In 0.1.1, a slow SD card held up its title bar.

## 0.1.1

- The home screen lists up to 128 programs. In 0.1.0, only the first 16 with an
  `.xai` file had their name and icon, and only 32 programs were listed.
- A card with very many programs in `/bin` no longer makes the device start over
  and over again. In a model of the CPU, 0.1.0 did so with 68 programs, but not with
  40. The programs of a full card now appear a little after the internal ones.
- With more than eight pages, a page number replaces the dots.
- LittleVanguard: the title says "F5 DEPLOY" again, the 5 was missing.

## 0.1.0

The first public version, for the PicoCalc with RP2350 (Pico 2, 4 MiB).

- Core with loader for relocatable programs, service supervision, watchdog,
  Safe Mode, USB console and a USB file reader.
- System Manager (home screen), Files, Calculator, Editor, Notes, Spreadsheet,
  Organizer (experimental), Littwren, Memory, command line.
- Programs from the SD card (FAT16, FAT32), documents and settings saved to
  `/sd/data`.
- Japanese (LittleIME) and Vietnamese input in the Editor and Notes.
- OVERDRIVE, a megademo with music, with source.
- LittleVanguard, a three-stage shooter, with source.
- LittleSorcery, an action role-playing game in three languages, with source.
- SDK with a kit, samples, a game template, a small game and a simulator.
