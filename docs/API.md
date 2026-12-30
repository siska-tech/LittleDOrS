# API

This is the interface between the Core and a module, ABI 1.0. The kit of the
[SDK](SDK.md) hides it. Read this page to write your own kit, or to use a
service that the kit leaves out. The Rust definitions in `crates/littledors-sdk`
are the final word.

## The one function

```rust
pub type Entry    = extern "C" fn(api: *const Api, owner: u32, operation: u32, argument: u32) -> i32;
pub type Dispatch = extern "C" fn(owner: u32, operation: u32,
                                  input: *const u8, input_len: u32,
                                  output: *mut u8, output_len: u32) -> i32;

#[repr(C)]
pub struct Api { pub table_bytes: u16, pub major: u8, pub minor: u8, pub dispatch: Dispatch }
```

The calling convention is AAPCS32. Numbers in messages are little-endian. Text
is UTF-8 without a zero at the end.

- Check `major == 1` before the first call.
- Pass back the `owner` that you were given.
- Buffers are borrowed for the call only. They must be inside your own data or
  stack. Input and output must not overlap. The Core checks this and returns
  `INVALID`.
- A result of zero or more is success, often a length. Negative is an error.

| Error | | Error | |
| --- | --- | --- | --- |
| -1 `INVALID` | wrong request | -9 `NOT_EMPTY` | folder has files |
| -2 `UNSUPPORTED` | not on this board | -10 `NO_SPACE` | card is full |
| -3 `BUSY` | try again later | -11 `TOO_LARGE` | |
| -4 `NO_RESOURCE` | | -12 `READ_ONLY` | card is locked, or not allowed here |
| -5 `DEPENDENCY` | a service is missing | -13 `RECOVERY_PENDING` | the volume must be repaired first |
| -6 `IO` | device or card failed | -14 `CORRUPT` | |
| -7 `NOT_FOUND` | | -15 `STALE` | the card was changed |
| -8 `EXISTS` | | | |

## The life of an application

The Core calls the entry with these operations:

| Operation | | |
| --- | --- | --- |
| 0 `INIT` | once | return 0 |
| 2 `STEP` | again and again | return `CONTINUE` (0x100) for another step, 0 to end |
| 4 `STOP`, 5 `DEINIT` | at the end, also after an error | release what you hold, return 0 |

Return quickly from every step. The Core serves the keyboard, sound, USB and
the services between steps. A call that never returns ends in a restart by the
watchdog.

## Basic

| Operation | Number | Input → output |
| --- | --- | --- |
| `LOG` | 1 | UTF-8 text, up to 256 bytes, for the console |
| `MONOTONIC` | 0x000A001A | `[1, 0]` → u64 microseconds since the start |

## Keyboard: Input 1.0

| Operation | Number | Input → output |
| --- | --- | --- |
| `POLL_BYTE` | 0x00130000 | → one character; simple programs only |
| `DISCOVER` | 0x00130001 | → 8 bytes, `[1, 0, 16, ...]` |
| `ACQUIRE` | 0x00130002 | → u32 focus |
| `POLL` | 0x00130003 | focus → 0 (nothing) or a record of 16 bytes |
| `RELEASE` | 0x00130004 | focus |

Record: version (2 bytes), kind, source, source generation u32, focus u32, code
u16, modifiers u8, flags u8. Kind 3 is a key; 5 `RESET` means "forget which
keys are down". Flags: 1 down, 2 repeat, 4 the code is a USB HID usage, 8 it is
a code of the PicoCalc keyboard, 16 it is a character. Up events have flag 1
clear.

## Display 1.0

One operation, `0x00120000`. A request is a header of 24 bytes, followed by
pixels for `TRANSFER`. The answer has 20 bytes.

Header: version `[1, 0]`, op, tag, generation u32, ticket u32, then x, y,
width, height as u16, stride u32.

| op | | |
| --- | --- | --- |
| 0 `QUERY` | size, format and largest transfer | tag 0 |
| 1 `ACQUIRE` | get the display; the answer has the generation | |
| 2 `TRANSFER` | pixels for a rectangle, up to 640 bytes, tag = format | answers a ticket |
| 3 `PRESENT` | show what was sent | answers a ticket |
| 4 `POLL` | is a ticket done? | |
| 5 `CANCEL`, 6 `STOP` | give the display back | |

The PicoCalc has format 5, RGB565, 320 x 320. One transfer is at most one row.
Two transfers cannot run at the same time: send, poll, send the next. The kit
(`sdk/examples/kit/src/lib.rs`) shows the whole sequence in 60 lines.
`TRANSFER` with an `AsciiCell` or one of the packed formats is for other
boards.

## Sound: Audio 1.0

One operation, `0x00140000`: a header of 16 bytes (`[1, 0, op, 0]`, generation
u32, arg0 u32, arg1 u32), then up to 512 bytes of samples. The answer has 32
bytes: version, op, state, then value, queued, free, played, underruns, events,
error, each 32 bits.

| op | | arg0, arg1 |
| --- | --- | --- |
| 0 `QUERY` | rate, buffer, channels | |
| 1 `ACQUIRE` | value = generation | rate (0 = native), channels |
| 2 `WRITE` | 16-bit signed samples, left and right in turn | |
| 3 `STATUS` | | |
| 4 `START`, 5 `STOP` | | |
| 6 `VOLUME` | | 0 to 256 |
| 7 `RELEASE` | | |

Fill the buffer before `START` and look at `free` in every step. `played` is a
good clock for music. An empty buffer gives silence and counts an underrun.

## Files: VFS 1.0

Read-only and immediate. Paths start with `/`. The SD card is `/sd`.

| Operation | Number | Input → output |
| --- | --- | --- |
| `OPEN` | 0x00070001 | path → token u64 |
| `CLOSE` | 0x00070002 | token |
| `READ` | 0x00070003 | token → bytes; 0 at the end |
| `SEEK` | 0x00070004 | token, position u32 |
| `STAT` | 0x00070005 | path → kind (1 file, 2 folder), flags, size u32 |
| `READDIR` | 0x00070006 | index u32, path → a STAT record and the name; 0 at the end |
| `GETCWD`, `CHDIR` | 0x00070007, 8 | |

## Writing files: VFS 1.1

These calls start work and return `CONTINUE` with a completion of 8 bytes. Ask
`POLL` in later steps until it answers something else. Its answer is given
once.

| Operation | Number | Input |
| --- | --- | --- |
| `FEATURES` | 0x00070009 | → `[1, 1]`, flags u32, longest path, name and write (u16) |
| `OPEN_EX` | 0x0007000A | flags u32, path; the poll gives the token |
| `WRITE` | 0x0007000B | token, up to 512 bytes |
| `TRUNCATE` | 0x0007000C | token, size u32 |
| `SYNC` | 0x0007000D | token; done when the data is on the card |
| `MKDIR`, `REMOVE` | 0x0007000E, F | path |
| `RENAME` | 0x00070010 | length of the old path u16, old, new |
| `POLL` | 0x00070011 | completion |

`OPEN_EX` flags: 1 read, 2 write, 4 create, 8 must be new, 16 empty it.

An application can write below `/sd/data` only. On the card `RENAME` does **not**
replace a file: it answers `EXISTS`. To replace a file, write a new one beside
it, `SYNC`, move the old one away (or `REMOVE` it), then `RENAME` the new one.
This way an error leaves one complete version. It is no protection against a power cut; see
[Known limitations](KNOWN-LIMITATIONS.md).

## Starting other programs: Lifecycle 1.0

| Operation | Number | |
| --- | --- | --- |
| `FRAME` | 0x00160000 | → who you are, your argument, your saved state, the result of the program you started |
| `STATE_SAVE` | 0x00160001 | up to 192 bytes, kept while another program runs |
| `REQUEST` | 0x00160002 | start another program after this one has ended |
| `SYSTEM` | 0x00160003 | → versions and the board |

At most four programs are on the stack. A program that you start gets all the
memory: yours ends first and starts again when the other one has finished.

## Text input

Japanese and Vietnamese come from two services. The adapter
`apps/stdapps/src/ime.rs` does the work for the standard applications; the
messages are in `crates/littledors-sdk/src/ime.rs` (`FOREGROUND`, 0x00150010).

## For services

Services can also ask for hardware (0x0006xxxx), pins, SPI, I2C, UART, timers
and DMA (0x000Axxxx), and offer their own functions to others by `IPC`
(operation 6). See `crates/littledors-sdk/src/lib.rs` and the services in
`boards`. An application gets `UNSUPPORTED` or `INVALID` for these.

## Compatibility

Numbers and layouts of version 1 do not change. New functions get new numbers
or a new minor version. Ask with `DISCOVER`, `QUERY` or `FEATURES` before you
use an optional part.
