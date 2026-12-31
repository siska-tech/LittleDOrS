# XLINK

XLINK is a serial protocol that lets a small host computer use a LittleDOʳS
board as its disk and input device. It comes from the KAGURA project, a
6502 computer.

**State in 0.1.2:** the protocol is tested on a PC only. It is not part of the
PicoCalc product, and it has not been tried between two real devices. It is in
this repository because the code is there and may be useful.

| Layer | |
| --- | --- |
| Frames | start byte 0x7E, length, payload, CRC-8; requests up to 240 bytes, answers up to 60 |
| Protected mode | bytes 0xFA to 0xFC, six bits in a symbol, CRC-16; off by default |
| Requests | `INFO`, `DIR`, `OPEN`, `READ`, `HASH`: reading only |
| Sessions | a number for each session; a repeated request gets the same answer again |

After an error on the line both sides drop their input until it is silent, and
begin again. Answers of an old session are not sent.

| Where | |
| --- | --- |
| `crates/littledors-xlink` | the protocol, without hardware; run `cargo test -p littledors-xlink` |
| `sdk/xlink-service` | the service for a board with a free UART |

The operations of the service (0x00040000 to 0x00040006) are private to it.
