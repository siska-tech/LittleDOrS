# XAP and XSV

An **XAP** is an application. It runs in the foreground, one at a time. An
**XSV** is a service: a driver, a file system, an input method. Services start
with the device and stay. Both are the same kind of file.

The file contains machine code. LittleDOʳS has no memory protection between a
module and the Core: **run only programs that you trust.**

## The file: LDM1

All numbers are little-endian. The header has 64 bytes.

| Offset | Type | |
| --- | --- | --- |
| 0 | 4 bytes | `LDM1` |
| 4 | u16, u16 | format version (1), header length |
| 8 | u8, u8 | processor (1 = Armv6-M Thumb), kind (1 = XAP, 2 = XSV) |
| 10 | u8, u8 | ABI version, smallest minor version |
| 12 | u32 | flags: 1 = can be loaded at any address |
| 16 | u32, u32 | base address, entry (offset in the code) |
| 24 | 4 x u32 | bytes of code, constants, data, zeroed data |
| 40 | u32, u32 | stack, whole memory |
| 48 | u32, u32 | extension: position and length |
| 56 | u32, u32 | file length, CRC-32 (computed with this field as zero) |

Then code, constants and data follow, each aligned to 4 bytes.

There can be a compressed form of the same file. The packer writes and reads
both; the Core recognises them.

Before the first instruction runs, the Core checks: version, processor, kind,
every range, CRC, the memory it needs, and that each relocation points into the
module. The CRC finds damage. It is not a signature.

## Loading at any address

An application is linked twice, at two different addresses. The packer compares
the two files. Every word that differs by exactly the distance is an address,
and its position goes into the file. This needs code without address tables in
instructions, therefore `build.sh` uses `relocation-model=pic` and
`jump-tables=no`.

```sh
littledors-pack inspect STARS.XAP
```

shows what a file needs.

## Memory

An application gets one piece of memory: code, constants, data, zeroed data,
stack. There is no heap; you may bring your own inside your data. The lowest
part of the stack has a guard pattern that is checked after each call. When the
program ends, everything is given back.

A state that starts with zeros costs no room in the file. One non-zero start
value moves the whole `static` into the data part and makes the file larger.

## The life of a service

| Call | |
| --- | --- |
| `INIT` | ask for hardware and register; nothing is visible yet |
| `START` | begin |
| `STEP` | regular turns, if asked for |
| `IPC` | a request of the Core or another module |
| `STOP`, `DEINIT` | let everything go |

A service that fails or does not return is taken out of use; the rest of the
system goes on where possible, or the watchdog restarts the device.
