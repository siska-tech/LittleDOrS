# Manual

`Ctrl+S` means: hold `Ctrl`, press `S`. On the PicoCalc, `F6` to `F10` are
`Shift` with `F1` to `F5`.

## Home screen (System Manager)

| Key | |
| --- | --- |
| arrows, `Enter` | choose and start |
| `Tab` | next page: Home, Apps, Games, Recent, System, List |
| `F1` Home, `F2` Apps, `F3` Recent, `F4` System, `F5` List, `F6` Games | |
| a letter | jump to the next program with that letter |
| `/` | search in the list |
| `Space` | favourite on or off |
| `.` | details of the program |
| `[` `]` | page back, page forward |
| `Esc` | back to Home |
| `Ctrl+N` | Native Shell (leave it with a restart) |

**System** has the command line, the status and the **Preferences**: language
(English, Japanese, Vietnamese), theme, icon size, order, screen protection.
Preferences are kept on the card.

The home screen remembers the program that you chose last, also after switching
off.

## In every application

`Esc` goes back or leaves. If something is not saved, you are asked.

## Files

| Key | |
| --- | --- |
| `Enter` | open: folder, program or text |
| `Backspace` | parent folder |
| `F2` / `Ctrl+I` | information |
| `F3` / `Ctrl+S` | sort by name, size, type |
| `F5` / `Ctrl+C` | copy |
| `F6` / `Ctrl+R` | move or rename |
| `F7` / `Ctrl+N` | new folder |
| `F8` / `Ctrl+D` / `Del` | delete (asks first) |
| letters | filter by name |

Changes are possible in `/sd/data` only.

## Editor and Notes

| Key | |
| --- | --- |
| `Ctrl+S` / `F2` | save |
| `F8` | save with a new name |
| `Ctrl+F` / `F3`, `Ctrl+G` / `F4` | find, find next |
| `Ctrl+R` / `F5` | replace |
| `Ctrl+Z` / `F6` | undo |
| `Ctrl+N` / `F7` | Notes, in the list: new note |

A document holds up to 16 KiB. The version before the last save is in
`/sd/data/BAK`.

## Japanese and Vietnamese

| Key | |
| --- | --- |
| `Ctrl+Space` | Japanese on and off |
| `Ctrl+V` | Vietnamese Telex on and off |
| letters | type the reading: `nihongo` |
| `Space`, `↓` | convert, next candidate |
| `↑` | previous candidate |
| `Enter` | accept |
| `Esc` | back to the reading |
| `Ctrl+T` / `F4`, `Ctrl+G` / `F5` | katakana, hiragana |
| `Ctrl+K` / `F1` | single kanji |
| `←` `→` | other clause |
| `Ctrl+U`, `Ctrl+N` | make the clause longer, shorter |
| `Ctrl+P` | accept the first part |

The large dictionary is the file `ime.clp` on the card. Without the file a small
built-in dictionary is used.

## Spreadsheet

Columns A to Z, rows 1 to 99, up to 256 filled cells. Type a number, a text or a
formula such as `=SUM(A1:A5)*1.1`. `SUM`, `MIN`, `MAX`, `AVERAGE`, `COUNT`, `IF`
and the functions of the calculator work.

| Key | |
| --- | --- |
| `F2` | edit the cell |
| `/` | menu: open, save, copy, ... |
| `Ctrl+S` | save (CSV) |
| `F6` | graph |

## Calculator

| Key | |
| --- | --- |
| `Ctrl+O` / `F10` | mode: standard, scientific, graphing, programmer |
| `Enter` | calculate |
| `↑` `↓` | earlier calculations |
| `Ctrl+D` | degrees or radians |
| `Ctrl+M`, `Ctrl+N`, `Ctrl+R`, `Ctrl+K` | memory: add, subtract, recall, clear |
| `Ctrl+B`, `Ctrl+W`, `Ctrl+U` | programmer: base, word length, signed |

## Organizer (experimental)

`F1` to `F4`: calendar, agenda, to-do, contacts. `F5`: enter a date. `F6`: Notes.
`Space` ticks a to-do. Each change is saved at once. There is no clock, so the
calendar does not know today's date.

## Command line

On the page System choose Command. `HOME` returns to the home screen. The line takes
ASCII only.

```
HELP VER DIR CD TYPE RUN MEM SERVICES CLS ECHO PATH
```

`RUN /apps/megademo.xap` starts an older, small demo, `RUN /apps/gfxdemo.xap` a still
smaller one. Both are in the internal Flash. The megademo **OVERDRIVE** is on the
card and appears on the home screen; `Esc` ends it.

## Connection to a computer

The device has two serial ports on USB: a console and a reader for files.
Opening the console ends the running program. To copy files, put the card into
your computer; that is faster.
