# Third-party notices

LittleDOʳS is licensed under the Apache License 2.0 (`LICENSE`). It contains the
following works of others. Give this file, the listed texts and the output of
`node scripts/release/third-party-licenses.mjs OUT.TXT` (Rust crates) with every
copy of the product.

| Work | Where in the product | Licence | Text |
| --- | --- | --- | --- |
| LittleDO Text, a modified subset of GNU Unifont-JP 17.0.01 | `face.ldf`, `face13.ldf` | OFL-1.1 | `sdk/template/assets/phase9/NOTICE.md`, `OFL-1.1.txt` |
| LittleDO Text, a smaller subset | the language packs `*.LSL` of LittleSorcery | OFL-1.1 | `games/littlesorcery/LICENSES.md`, `OFL-1.1.txt` |
| k6x8 (2023-10-19), Num Kadoma | terminal and System Manager small text (`font6x8.bin`) | free use, copy and distribution, no warranty | `licenses/K6X8.txt` |
| M+ BITMAP FONTS, COZ (the origin of k6x8's design) | the same | free use, copy and distribution, no warranty | `licenses/MPLUS-BITMAP.txt` |
| font8x8, Daniel Hepper | command line with IME (`editor.xap`), demos | public domain | `licenses/FONT8X8.txt` |
| KotoOS dictionary | `imejp.ldj` | CC0-1.0 | `sdk/template/assets/phase9/imejp/NOTICE.md` |
| Micro dictionary of LittleIME 0.1.0 | `ime.clp` on the SD card (separate file) | CC BY-SA 4.0, Mozc dictionary terms | `licenses/ime-dictionary` |
| KotoOS PicoCalc drivers | LCD, keyboard, PWM audio | MIT | `sdk/template/KOTOOS-LICENSE-MIT` |
| zeptoforth LCD set-up | LCD | MIT | `sdk/template/ZEPTOFORTH-LICENSE-MIT` |
| littlefs, LittleCore littlefs | internal file system | BSD-3-Clause, MIT | `vendor/littlecore-littlefs-0.2.0-rc.2` |
| littlefs2-rust 0.1.1 (patched) | media tools | MIT | `vendor/littlefs2-rust-0.1.1` |
| starry-fatfs 0.4.1-preview.2 (patched) | SD card | MIT | `vendor/starry-fatfs-0.4.1-preview.2` |
| rp-pac 7.0.0, Raspberry Pi Ltd. | register definitions | BSD-3-Clause | `licenses/crates/rp-pac.txt` |
| rp2040-boot2 0.3.0, Raspberry Pi (Trading) Ltd. | start code of the RP2040 Core only | BSD-3-Clause | `licenses/crates/rp2040-boot2.txt` |
| embassy-rp 0.10.0 (patched) | board support | MIT or Apache-2.0 | `vendor/embassy-rp-0.10.0` |
| Littwren, a small Wren-like language, with parts of Wren (Robert Nystrom and Wren contributors) and libm 0.2.16 | `littwren.xap` and its samples (finished files) | MIT | `licenses/littwren` |
| LittleCore float and pow5 0.1.0 | Calculator, Spreadsheet, Littwren | MIT and BSL-1.0 | `vendor/littlecore-float-0.1.0`, `vendor/littlecore-pow5-0.1.0` |

`font6x8.bin` is the ASCII part of `k6x8.bin` with the bits of each row in the
other order and moved one place; the picture of 0x7F is made empty.
The changes to vendored crates are in `vendor/patches`.
