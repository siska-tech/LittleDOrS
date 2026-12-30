# LittleDOʳS external module

`pwsh ./Build.ps1` builds and inspects `target/EXTERNAL.XAP`.
`pwsh ./Build.ps1 -Kind service` builds and inspects `target/EXTERNAL.XSV`.
Use `-Base 0x2002c000` to choose an available service slot. The other slot
bases are `0x20020000`, `0x20024000`, and `0x20028000`.

The exported project carries its ABI source in `abi/` and the host packer
in `tools/`. Use the toolchain in `rust-toolchain.toml` with the
`thumbv6m-none-eabi` target and PowerShell 7. The copied packer must match the
host platform. Replace the behavior in `src/main.rs` for your module.
The service example returns the low 31 bits of its IPC argument.

## Graphics demo and Native Shell

Run `pwsh ./Build.ps1 -Fixture gfxdemo` to build `target/GFXDEMO.XAP`.
The demo queries Display 1.0 and draws eight frames in a centered RGB565
tile. It requires partial Present support and uses at most 640 bytes of pixel
payload per transfer.

Run `pwsh ./Build.ps1 -Fixture megademo` to build `target/MEGADEMO.XAP`, the
nine-scene Universal MEGADEMO. It adapts to RGB565 and INDEX4 displays at
run time, needs no Core rebuild and fits the 32 KiB foreground slot. The
source is `src/bin/megademo.rs`.

The Native Shell searches the current directory and then `PATH` for a
bare application name. It accepts a path or an optional `.XAP` extension,
and forwards an optional unsigned decimal 32-bit argument through the existing
loader. `PATH` displays the search list, `PATH /bin;/apps` sets it,
and `PATH=` clears the list for this shell instance. The default is
`/bin;/apps`. `RUN` remains available.

## C application

Run `pwsh ./c-example/Build.ps1` in the exported SDK with Arm GNU Toolchain
on PATH, or pass `-Compiler` with the path to `arm-none-eabi-gcc`.
The example uses the same linker script as Rust and calls ABI 1.0 LOG from
STEP. The output is `target/HELLOC.XAP`. Put it on a FAT SD card and run
`RUN /sd/HELLOC.XAP` in the Native Shell of the Storage Development profile.
It prints `External C XAP`.

## Compressed modules

Build the regular ABI 1.0 LDM1 capsule first and keep it for older firmware.
With a packer and target firmware that support the LZDM envelope, wrap a
fixed or relocatable capsule using the host packer.

```powershell
& ./tools/littledors-pack.exe compress target/EXTERNAL.XAP target/COMPACT.XAP
```

The same commands work for `.XSV`. To select the smaller complete package
automatically, use:

```powershell
& ./tools/littledors-pack.exe select auto target/EXTERNAL.XAP target/SELECTED.XAP
```

The comparison includes headers, padding and the relocation table. A tie or
insufficient private RAM to stage the LZDM relocation table selects raw LDM1.
Use `select raw` or `select lz4` to choose the encoding explicitly. The
compressed package keeps the original RAM
reservation and can be larger if little of the image compresses. The current
`inspect` command operates on the original LDM1 capsule.

## Read-only XIP modules for Pico 2

Build the RAM package as usual. Use `pwsh ./Build.ps1 -Xip` and
`pwsh ./Build.ps1 -Xip -Kind service` for the Rust XAP and XSV. The C
example accepts the same `-Xip` and `-Kind service` switches. The output
with the `.extent` suffix includes a 64-byte LDX1 header and sector padding.

The app extent belongs at `0x10200000`. The service RAM slots
`0x20020000`, `0x20024000`, `0x20028000` and `0x2002c000` correspond
to Flash extents `0x10280000`, `0x102c0000`, `0x10300000` and
`0x10340000`. The initial code address is 64 bytes after the extent
start. Keep code and read-only data at the fixed Flash address and
writable data at the fixed SRAM address.

For an offline test image, pass an XIP extent, a RAM package, or one of
each to `littledors-mksys kagura MODULE_DIR SYSTEM.img --external APP SERVICE`.
For each XIP input it validates the whole extent and puts only the header
in the LittleFS image. The deployment image or model must supply the
matching extent independently. Use the RAM packages for 2 MiB boards,
boot shells, and the Core 1 REALTIME path.

## Standard applications

Build with `-Fixture filemgr`, `-Fixture hexdump`, `-Fixture crc`, `-Fixture edit`,
or `-Fixture pkg`. Use `cargo fetch --locked` before the first offline PKG build
if the pinned SHA-256 crate is absent from the local Cargo cache.

`RUN FILEMGR.XAP` lists root entries with ordinals. CRC and HEXDUMP accept an
ordinal. HEXDUMP uses the upper sixteen bits as a 48-byte page index. CRC reads
up to 64 KiB. EDIT takes the ordinal of a UTF-8 script of up to 192 bytes.
The first line names an absolute input path. An optional `REPLACE 0 new text`
line replaces a zero-based line for preview in RAM. `SAVE` returns a read-only
error. PKG takes a package ordinal and verifies its digest and metadata.
## RP2350 arena example

Run `./arena-example/Build.ps1 -Language Rust -Kind app -RamBytes 163840` in
the exported SDK. Use `-Language C` with an Arm GNU compiler, or add
`-WslDistribution Ubuntu` to use the compiler installed in WSL. Both examples
use the same Armv6-M entry and keep the LDM1 ABI at 1.0.

The build links the same source at two addresses and passes both ELFs to
`littledors-pack pack-relocatable`. Keep the two links identical apart from
the base address. Use position-independent code and read-only data. The packer
accepts changes only in aligned initialized data words that encode the same
local offset in both links. The LDM1 validator then checks the target of each
fixup. Absolute addresses hard-coded identically in both links are the module
author's responsibility. Modules manage the zero-initialized heap between
aligned BSS and the reserved stack. The 32-byte guard is included in the stack
size.

The RAM argument is the full reservation, including the image, BSS, heap and
PSP. The Streaming Loader reads raw LDM1 and LZDM v1 (LZ4) in bounded
chunks into a private reservation, verifies them, and publishes only on success.
The former 8 KiB input staging size is historical. Fixed slots still have
individual RAM limits. Pico 2 STANDARD has a 160 KiB arena. GENERAL and LARGE APP
have empty arenas of 328 KiB and 360 KiB respectively. Concurrent allocations,
including Expanded MEM when running, reduce available contiguous space.
RP2040 STANDARD uses fixed slots, while MINIMAL offers a 16 KiB arena.
A service
fixture can be installed as the TIMER XSV of a standalone diagnostic image
and checked with `RUN BENCH.XAP`. The app can be used as the diagnostic
HELLO XAP and reports `arena-ok` when its memory checks succeed.

Build a CPU-only Core 1 XSV with `-Language Rust -Kind service -Realtime`.
Add `-Pcm` for the deterministic PCM producer. Configure it with the
Pico 2 `REALTIME` manifest option. Use `RTSTART`, `RTFILL`, `RTPCM`,
`RTPCMSTAT`, and `RTSTOP` in the Core 0 shell. The PCM capability accepts
one 256-byte signed sample block for each acquired sequence. The runtime
holds shared buffers until consumption or an acknowledged stop.

### Hybrid modules

For a preplaced Pico 2 extent, use -Hybrid raw, -Hybrid lz4, or -Hybrid auto
with Build.ps1 or c-example/Build.ps1, optionally with -Kind service.
Place hot functions in the .hot input section and keep module_entry in Flash.
The bundled examples exercise calls in each direction and a Thumb function pointer.
The resulting LDH1 extent is linked for its fixed Flash and SRAM slots.
For a 2 MiB board, build the equivalent RAM package with hot functions in .text.
The format is defined in `crates/littledors-runtime` of the main repository.

The documented build switches above produce v1 packages with fixed SRAM.
For v2, the Pico 2 Flash extent stays fixed and SRAM comes from the arena.
Use the two-link `pack-dynamic-xip` workflow and the runtime SRAM base contract
in `crates/littledors-runtime`. On a 2 MiB board build raw LDM1 or
compress it with `littledors-pack compress` for RAM loading.

### Extended Memory

Use `littledors_sdk::extended_memory` or the `LD_EXTMEM_*` definitions in
`c-example/littledors.h`. Discover support before allocating. The qualified
software configuration is RP2040 with the opt-in SPI backend and a modeled
8 MiB APS6404L. Access is through owner-bound handles and copy operations.
Keep transfer buffers within the module reservation and release handles when
finished. Detect unavailable hardware and use a smaller FAST working set if
the application supports it. PIO/Quad and RP2350 QMI CS1 are pending.

### Memory Inventory 1.0

Use `littledors_sdk::memory_inventory` in Rust and `LD_INVENTORY_*` from
`c-example/littledors.h` in C. The ABI table stays at 1.0. Requests use exact
byte lengths and read-only operations. Keep FAST, EXTENDED and XIP figures
separate, and handle `LD_INVENTORY_UNKNOWN` / `wire::UNKNOWN` before arithmetic.

The Rust sample is `src/bin/memory_inventory.rs`. Build it with
`cargo rustc --locked --release --target thumbv6m-none-eabi --features memory-inventory-example --bin memory_inventory -- -C link-arg=--defsym=MODULE_BASE=0x20030000`.
The C sample is `c-example/memory-inventory.c`. Link it with the freestanding
Thumb flags and module script used by `c-example/Build.ps1`. Pack either ELF
as an app with `littledors-pack pack app ELF MODULE 1024`. The samples check
all three classes, rejected arguments, and allocation/release accounting on a
detected SPI Backend. They accept an unsupported or undetected Backend and
require zero allocatable PSRAM in those states.

## Device 1.0 reference

Build the Rust XAP with `pwsh ./Build.ps1 -Fixture device-probe` and the C XAP
with `pwsh ./c-example/Build.ps1 -Device`. Both use the 16-byte request and
24-byte response from `abi/src/device.rs` and `c-example/device.h`.

Build the Sensor XSV with `pwsh ./Build.ps1 -Kind service -Fixture device-sensor`.
The `device-stop-failure` fixture returns a stop error so the Core can exercise
quarantine. Use a firmware with the `device-reference` feature and install the
sample pair in a test image using `littledors-mksys kagura MODULE_DIR IMAGE
--device-reference APP SERVICE`. The image builder assigns the dedicated
`/sys/v-sensor.xsv` identity. The sample uses ABI 1.0 and fixed FAST module slots.

## Console byte-stream reference

Build the Rust XAP with `Build.ps1 -Fixture terminal-probe` and the C XAP
with `c-example/Build.ps1 -Terminal`. Both use dispatch `0x00110000` and
the unchanged ABI 1.0 entry and module format. The examples report an
unavailable extension on standard firmware and exercise the bounded
loopback mailbox on a firmware built with `console-reference`. They
resubmit only the remaining bytes after a short write, check a stale
generation after release, and exit on an IO disconnect.
