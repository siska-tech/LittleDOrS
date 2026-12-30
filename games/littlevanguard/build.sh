#!/usr/bin/env bash
# Build LittleVanguard as an application file:
#   games/littlevanguard/build.sh   -> target/examples/LVANG.XAP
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
# The loader changes words in the read-only data only at 4-byte borders, so
# every input section gets one.
sed 's/\.rodata : ALIGN(8) {/.rodata : ALIGN(8) SUBALIGN(8) {/' "$repo/sdk/template/module.x" > "$out/lvang-module.x"
grep -q 'SUBALIGN(8)' "$out/lvang-module.x"
cd "$here/native"
link() {
  cargo rustc --locked --release --target thumbv6m-none-eabi --target-dir "$out/build-lvang-$1" -- \
    -C relocation-model=pic -C jump-tables=no -C llvm-args=--switch-to-lookup=false -C link-arg=-O0 \
    -C "link-arg=-T$(native "$out/lvang-module.x")" -C "link-arg=--defsym=MODULE_BASE=$1" 2>"$out/lvang-$1.log" || { cat "$out/lvang-$1.log"; return 1; }
}
link 0x20030000 & first=$!
link 0x20040000 & second=$!
wait $first; wait $second
a="$out/build-lvang-0x20030000/thumbv6m-none-eabi/release/littlevanguard-xap"
b="$out/build-lvang-0x20040000/thumbv6m-none-eabi/release/littlevanguard-xap"
stack=8192
"$pack" pack app "$a" "$out/lvang.tmp" "$stack" >/dev/null
ram=$("$pack" inspect "$out/lvang.tmp" | sed -n 's/.* ram=\([0-9]*\).*/\1/p'); rm -f "$out/lvang.tmp"
"$pack" pack-relocatable app "$a" "$b" "$out/LVANG.XAP" "$stack" "$ram"
echo "LVANG.XAP: file $(wc -c < "$out/LVANG.XAP" | tr -d ' ') bytes, memory $ram bytes"
