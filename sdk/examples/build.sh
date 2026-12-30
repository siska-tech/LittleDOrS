#!/usr/bin/env bash
# Build the samples as application files:
#   sdk/examples/build.sh [NAME...]   -> target/examples/NAME.XAP
# Works in Git Bash on Windows and in a shell on Linux or macOS.
#
# An application has no fixed address, so each one is linked twice, for two
# addresses. The packer compares the two and notes every word that the Core
# has to change when it loads the file.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../.." && pwd)
native() { cygpath -m "$1" 2>/dev/null || echo "$1"; }
out="$repo/target/examples"
mkdir -p "$out"
names=("$@"); [ $# -gt 0 ] || names=(first drawing input audio storage template stars gui)
(cd "$repo" && cargo build --locked --release -p littledors-runtime --bin littledors-pack 2>&1 | grep -E '^error' -A8 && exit 1 || true)
pack="$repo/target/release/littledors-pack"
# The same source gives the same file in every folder: see rustc-stable.rs.
wrapper="$out/rustc-stable"; case "$(uname -s)" in MINGW*|MSYS*|CYGWIN*) wrapper="$wrapper.exe";; esac
[ -x "$wrapper" ] || rustc --edition 2024 -O -o "$wrapper" "$(native "$repo/scripts/app16/rustc-stable.rs")"
export RUSTC_WRAPPER; RUSTC_WRAPPER=$(native "$wrapper")
cd "$here/xap"
link() { # all samples for the address $1
  local base=$1 name
  for name in "${names[@]}"; do
    cargo rustc --locked --release --target thumbv6m-none-eabi --bin "$name" --target-dir "$out/build-$base" -- \
      -C relocation-model=pic -C jump-tables=no \
      -C "link-arg=-T$(native "$here/xap/module.x")" -C "link-arg=--defsym=MODULE_BASE=$base" 2>"$out/$base.log" || { cat "$out/$base.log"; return 1; }
  done
}
link 0x20030000 & first=$!
link 0x20040000 & second=$!
wait $first; wait $second
# Room for the stack, in bytes. The kit needs little; the font of the window
# sample needs more.
stack=8192
for name in "${names[@]}"; do
  a="$out/build-0x20030000/thumbv6m-none-eabi/release/$name"
  b="$out/build-0x20040000/thumbv6m-none-eabi/release/$name"
  up=$(echo "$name" | tr a-z A-Z)
  "$pack" pack app "$a" "$out/$name.tmp" "$stack" >/dev/null
  ram=$("$pack" inspect "$out/$name.tmp" | sed -n 's/.* ram=\([0-9]*\).*/\1/p')
  rm -f "$out/$name.tmp"
  "$pack" pack-relocatable app "$a" "$b" "$out/$up.XAP" "$stack" "$ram"
  echo "$up.XAP: file $(wc -c < "$out/$up.XAP" | tr -d ' ') bytes, memory $ram bytes"
done
