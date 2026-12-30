#!/usr/bin/env bash
# Build LittleSorcery:
#   games/littlesorcery/build.sh   -> target/examples/LSORCERY.XAP
#                                     target/examples/lsorcery/ (scenarios and languages for the card)
# Linked for two addresses and packed like the samples: see sdk/examples/build.sh.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../.." && pwd)
native() { cygpath -m "$1" 2>/dev/null || echo "$1"; }
out="$repo/target/examples"
data="$out/lsorcery"
mkdir -p "$out" "$data/scenarios" "$data/lang"
(cd "$repo" && cargo build --locked --release -p littledors-runtime --bin littledors-pack 2>&1 | grep -E '^error' -A8 && exit 1 || true)
pack="$repo/target/release/littledors-pack"
wrapper="$out/rustc-stable"; case "$(uname -s)" in MINGW*|MSYS*|CYGWIN*) wrapper="$wrapper.exe";; esac
[ -x "$wrapper" ] || rustc --edition 2024 -O -o "$wrapper" "$(native "$repo/scripts/app16/rustc-stable.rs")"
# The content: scenario packages, and language packs with the letters they use.
(cd "$here" && cargo build --locked --release -p littlesorcery-cli --target-dir "$out/build-lsorcery-host" 2>"$out/lsorcery-host.log") || { cat "$out/lsorcery-host.log"; exit 1; }
cli="$out/build-lsorcery-host/release/littlesorcery-cli"
cd "$here"
content() { # folder, package, prefix of the language files
  "$cli" compile "scenarios/$1/scenario.json" "$(native "$data/scenarios/$2.LSC")" >/dev/null
  local l u
  for l in en ja vi; do
    u=$(echo $l | tr a-z A-Z)
    "$cli" compile-lang "i18n/ui.$l.json" "scenarios/$1/lang/$l.json" "scenarios/$1/scenario.json" "$(native "$data/scenarios/$2.LSC")" \
      "$(native "$repo/sdk/template/assets/phase9/mixed.ldf")" "$(native "$data/lang/$3$u.LSL")" >/dev/null
  done
}
content 001-forgotten-sanctuary SCEN001 ""
content 002-crypt-trial SCEN002 SCEN002.
cp OFL-1.1.txt "$data/lang/"
export RUSTC_WRAPPER; RUSTC_WRAPPER=$(native "$wrapper")
cd "$here/xap"
link() {
  cargo rustc --locked --release --target thumbv6m-none-eabi --bin lsorcery --target-dir "$out/build-lsorcery-$1" -- \
    -C relocation-model=pic -C jump-tables=no \
    -C "link-arg=-T$(native "$repo/sdk/template/module.x")" -C "link-arg=--defsym=MODULE_BASE=$1" 2>"$out/lsorcery-$1.log" || { cat "$out/lsorcery-$1.log"; return 1; }
}
link 0x20030000 & first=$!
link 0x20040000 & second=$!
wait $first; wait $second
stack=8192 ram=196608
"$pack" pack-relocatable app "$out/build-lsorcery-0x20030000/thumbv6m-none-eabi/release/lsorcery" \
  "$out/build-lsorcery-0x20040000/thumbv6m-none-eabi/release/lsorcery" "$out/LSORCERY.XAP" "$stack" "$ram"
echo "LSORCERY.XAP: file $(wc -c < "$out/LSORCERY.XAP" | tr -d ' ') bytes, memory $ram bytes"
