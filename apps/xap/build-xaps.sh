#!/usr/bin/env bash
# Build the standard-app XAPs as relocatable LDM1 modules (existing format).
#
# Each bin is linked twice (MODULE_BASE 0x20030000 / 0x20040000) with the
# SDK module script plus SUBALIGN(4) on .rodata (module-stdapps.x): the Core
# loader relocates only 4-aligned data pointers, and the string tables of the
# apps would otherwise point at byte-aligned literals. The packer then emits
# the relocation table. No Core, SDK or packer source is changed.
#
#   apps/xap/build-xaps.sh            -> target/standard-apps/{CALC,LAUNCHER,FILES}.XAP
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../.." && pwd)
script=$(cd "$here" && pwd -W 2>/dev/null || pwd)/module-stdapps.x
packer="$repo/target/release/littledors-pack"
[ -x "$packer" ] || [ -x "$packer.exe" ] || (cd "$repo" && cargo build --locked --offline --release -p littledors-runtime --bin littledors-pack)
out="$repo/target/standard-apps"
mkdir -p "$out"
# PSP per app: >= 1.25 x the static bound of stack-bound.cjs (LittleMath
# parsers recurse up to MAX_DEPTH + 1 = 33 levels; that is charged in full).
declare -A stack=([calc]=20480 [launcher]=8192 [files]=8192 [edit]=8192 [notes]=8192 [sheet]=20480 [organizer]=8192)
# --core-call: the shim's Sys and the SDK clients make indirect calls only
# into the Core's api.dispatch. --indirect: trait-object calls (DynFont ->
# &dyn FontProvider, core::fmt -> formatter traits). See stack-bound.cjs.
depth=(--depth "littlemath7compile.*Parser4expr=33" --depth "littlemath7integer.*Parser4expr=33"
       --core-call "4shimNtB[0-9]+_3SysNtNt|littledors_sdk.*6Client"
       --indirect "4font9draw_text|4font15measure_text_px|7DynFont|2ui6widget|2ui4text$=12FontProvider"
       --indirect "4core3fmt5write$=3fmt|5Write|7Display|5Debug|9write_str|10write_char")
# The same source gives the same file in every folder: see rustc-stable.rs.
wrapper="$out/rustc-stable"; case "$(uname -s)" in MINGW*|MSYS*|CYGWIN*) wrapper="$wrapper.exe";; esac
(cd "$repo" && rustc --edition 2024 -O -o "$wrapper" scripts/app16/rustc-stable.rs)
export RUSTC_WRAPPER="$(cygpath -m "$wrapper" 2>/dev/null || echo "$wrapper")"
cd "$here"
for base in 0x20030000 0x20040000; do
  for bin in calc launcher files edit notes sheet organizer; do
    cargo rustc --offline --release --target thumbv6m-none-eabi --bin "$bin" --target-dir "target/app-$base" -- \
      -C relocation-model=pic -C jump-tables=no \
      -C "link-arg=-T$script" -C "link-arg=--defsym=MODULE_BASE=$base" 2>&1 | grep -E '^error' && exit 1 || true
  done
done
for bin in calc launcher files edit notes sheet organizer; do
  up=$(echo "$bin" | tr a-z A-Z)
  a="target/app-0x20030000/thumbv6m-none-eabi/release/$bin"
  b="target/app-0x20040000/thumbv6m-none-eabi/release/$bin"
  # RAM = image + bss + stack, as the absolute pack computes it.
  bound=$(node "$here/stack-bound.cjs" "$a" module_entry "${depth[@]}" | sed -n 's/.*bound \([0-9]*\) B.*/\1/p')
  if [ $((bound * 5 / 4)) -gt "${stack[$bin]}" ]; then echo "$bin: stack bound $bound B exceeds PSP ${stack[$bin]} B / 1.25" >&2; exit 1; fi
  "$packer" pack app "$a" "$out/$bin-abs.tmp" "${stack[$bin]}" >/dev/null
  ram=$("$packer" inspect "$out/$bin-abs.tmp" | sed -n 's/.* ram=\([0-9]*\).*/\1/p')
  rm -f "$out/$bin-abs.tmp"
  "$packer" pack-relocatable app "$a" "$b" "$out/$up.XAP" "${stack[$bin]}" "$ram"
  echo "$up.XAP $(wc -c < "$out/$up.XAP") B stack-bound=$bound B $("$packer" inspect "$out/$up.XAP")"
done
(cd "$out" && sha256sum CALC.XAP LAUNCHER.XAP FILES.XAP EDIT.XAP NOTES.XAP SHEET.XAP ORGANIZER.XAP)
