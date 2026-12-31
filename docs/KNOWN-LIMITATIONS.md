# Known limitations

## Your data

- **A power cut or a card pulled out during a save can cost data.** The save
  routine writes a new file, checks it and keeps the previous version. In tests
  on a PC, with faults injected at every write, one complete version was always
  left. **This was not tested on a real device with real cards, and it is not
  promised.** A card can lose more than the file being written when its power
  goes away.
- Keep copies of documents that matter.
- Some cards are slow. Creating a folder is given up after 1.5 seconds, and
  saving then reports an error. Try another card. Cards formatted with 32 KiB
  clusters by a camera or a computer have worked, see [Test results](TEST-RESULTS.md).
- exFAT cards (usually 64 GB and more) are not read. Format with FAT32.
- Files saved by the device have no date. The device has no clock.

## Device

- Only the PicoCalc with a Pico 2 (RP2350, 4 MiB) is supported.
- The extra memory (PSRAM) of the PicoCalc board is not used in this version.
- No Wi-Fi and no Bluetooth.
- The time, the date and the battery level are not shown.
- When the PicoCalc is switched off and only USB is connected, the console works
  but the card has no power and is not found.

## Applications

- The home screen lists up to 128 programs, internal ones included. With very many
  programs on the card, some appear without description and icon, and it takes some seconds until all are listed.
  This reading is repeated each time the home screen comes back.
- The command line takes ASCII only.
- LittleSorcery: the Japanese and Vietnamese texts are drafts made with AI help. No native
  speaker has reviewed them. Progress noted at a shrine or with a new ability is written
  to the card when the game ends, on `Esc` from its title screen.
- The Editor holds documents up to 16 KiB. The Spreadsheet has 26 x 99 cells with
  a limited number of filled cells. The Organizer is experimental.
- Japanese: candidates are shown one after the other, not as a list. Without
  `/ime.clp` on the card a smaller dictionary is used.
- After Littwren returns to its own list, the first key press can be lost. Press
  again.
- Programs are not separated from the system by hardware. A faulty or hostile
  program can do anything the device can do. Install programs you trust.

## Not tested

Hours of play, 30 minutes of typing Japanese, power cuts and card removal during
a save on a real device were deliberately not part of the tests for this version.
[Test results](TEST-RESULTS.md) has the whole list.
