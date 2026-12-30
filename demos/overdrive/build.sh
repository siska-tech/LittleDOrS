#!/usr/bin/env bash
# Build OVERDRIVE as an application file:
#   demos/overdrive/build.sh   -> target/examples/OVRDRIVE.XAP
# Linked for two addresses and packed like the samples: see sdk/examples/build.sh.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../.." && pwd)
native() { cygpath -m "$1" 2>/dev/null || echo "$1"; }
out="$repo/target/examples"
mkdir -p "$out"
(cd "$repo" && cargo build --locked --release -p littledors-runtime --bin littledors-pack 2>&1 | grep -E '^error' -A8 && exit 1 || true)
pack="$repo/target/release/littledors-pack"
wrapper="$out/rustc-stable"; case "$(uname -s)" in MINGW*|MSYS*|CYGWIN*) wrapper="$wrapper.exe";; esac
[ -x "$wrapper" ] || rustc --edition 2024 -O -o "$wrapper" "$(native "$repo/scripts/app16/rustc-stable.rs")"
export RUSTC_WRAPPER; RUSTC_WRAPPER=$(native "$wrapper")
# Position independent and without jump tables, in every crate.
export RUSTFLAGS="-C relocation-model=pic -C jump-tables=no"
cd "$here"
link() {
  cargo rustc --locked --release --target thumbv6m-none-eabi --features xap --bin overdrive --target-dir "$out/build-overdrive-$1" -- \
    -C "link-arg=-T$(native "$repo/sdk/template/module.x")" -C "link-arg=--defsym=MODULE_BASE=$1" 2>"$out/overdrive-$1.log" || { cat "$out/overdrive-$1.log"; return 1; }
}
link 0x20030000 & first=$!
link 0x20040000 & second=$!
wait $first; wait $second
stack=8192 ram=122880
"$pack" pack-relocatable app "$out/build-overdrive-0x20030000/thumbv6m-none-eabi/release/overdrive" \
  "$out/build-overdrive-0x20040000/thumbv6m-none-eabi/release/overdrive" "$out/OVRDRIVE.XAP" "$stack" "$ram"
echo "OVRDRIVE.XAP: file $(wc -c < "$out/OVRDRIVE.XAP" | tr -d ' ') bytes, memory $ram bytes"
