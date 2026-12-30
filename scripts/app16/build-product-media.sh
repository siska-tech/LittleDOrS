#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# LittleDOrS 0.1.0 product media (PicoCalc RP2350 GENERAL).
# Host files only: nothing is flashed, no SD card is touched.
#
#   core.uf2         the Core
#   system.lfs       LittleFS + erased XIP slot 0 + Immutable Asset Window
#   window.bin       the window alone (face.ldf), for inspection
#   usbfile.extent   XIP slot 4, USB file service
#   imejp-sd.extent  XIP slot 5, the SD IME engine of IME_DIR
#
# Inputs that are not built here, all in this repository:
#   boards/picocalc/base      LittleFS with the services, the shell, the demos
#                             and Littwren, and the USB file service
#   boards/picocalc/ime-il5b  the SD IME engine (IME_DIR may name another:
#                             imejp-sd.extent, imejp-sd.xsv, SHA256SUMS)
# Built here: Core, editor, display service, 7 standard apps (STDAPPS_XAP_DIR).
#
# usage: scripts/app16/build-product-media.sh OUT STDAPPS_XAP_DIR [BASE_DIR]
set -euo pipefail
[ $# -ge 2 ] && [ $# -le 3 ] || { sed -n '2,19p' "$0"; exit 2; }
repo=$(cd "$(dirname "$0")/../.." && pwd)
out=$1 apps=$2 base=$(cd "${3:-$repo/boards/picocalc/base}" && pwd)
ime=${IME_DIR:-$repo/boards/picocalc/ime-il5b} io=$repo/boards/picocalc/PRODUCT.IO.SYS
[ ! -e "$out" ] || { echo "choose a new output directory: $out" >&2; exit 1; }
mkdir -p "$out"
out=$(cd "$out" && pwd)
work="$out/work"
mkdir -p "$work"
exe=; case "$(uname -s)" in MINGW*|MSYS*|CYGWIN*) exe=.exe;; esac
win() { if [ -n "$exe" ]; then cygpath -m "$1"; else echo "$1"; fi; }
export MSYS_NO_PATHCONV=1

cd "$repo"
log() { echo "== $*"; }

(cd "$base" && sha256sum -c SHA256SUMS)

log "host tools"
cargo build --locked --offline --release -p littledors-runtime --bin littledors-pack >/dev/null
cargo build --locked --offline --release -p littledors-sim --bin littledors-mksys --features littledors-sim/canonical-image >/dev/null
(cd tools/product-media && cargo build --locked --offline --release >/dev/null)
pack="$repo/target/release/littledors-pack$exe"
mksys="$repo/target/release/littledors-mksys$exe"
media="$repo/tools/product-media/target/release/product-media$exe"

log "lifecycle Core"
features=firmware,picocalc,display-shell,interactive-console,foreground-wait,legacy-ro-mount,general-xsv-8,immutable-assets,remote-maintenance,stage1-sd,stage1-upload,usbfile,usbfile-on-demand,stage4d-storage,app-lifecycle
cargo build --locked --offline -p littledors-pico2 --bin littledors-pico2 --target thumbv8m.main-none-eabi \
    --profile pico2-rw --features "$features" --target-dir target/app16/core >/dev/null
cp target/app16/core/thumbv8m.main-none-eabi/pico2-rw/littledors-pico2 "$out/core.elf"
node scripts/app16/elf-to-uf2.mjs "$(win "$out/core.elf")" "$(win "$out/core.uf2")"
"$mksys" --validate-flash pico2 core-256k core "$(win "$out/core.uf2")" | tee "$out/core-range.txt"
echo "$features" > "$out/core-features.txt"

log "editor (reads its font from the asset window)"
rm -rf target/app16/sdk
sdk=$(pwsh -NoProfile -Command "./scripts/build-external-sdk.ps1 -Destination target/app16/sdk -Packer '$(win "$pack")'" | tail -1)
(cd target/app16/sdk && pwsh -NoProfile -Command "./Build.ps1 -Fixture shell-editor -Relocatable -Stage4cSdIme -XipFont" >/dev/null)
cp target/app16/sdk/target/EDITOR.XAP "$work/editor.xap"

log "display service"
(cd target/app16/sdk && pwsh -NoProfile -Command "./Build.ps1 -Fixture picocalc-lcd -Kind service -Base 0x20020000" >/dev/null)
cp target/app16/sdk/target/picocalc-lcd.XSV "$work/v-display.xsv"

cp sdk/template/assets/phase9/mixed.ldf "$work/face.ldf"

log "slot extents (SD IME: $(basename "$ime"))"
(cd "$ime" && sha256sum -c SHA256SUMS)
cp "$base/usbfile.extent" "$ime/imejp-sd.extent" "$out/"

log "system.lfs"
args=(install "$(win "$base/system.lfs")" "$(win "$out/system.lfs")"
  --file "$(win "$io")" /IO.SYS
  --file "$(win "$ime/imejp-sd.xsv")" /sys/imejp-sd.xsv
  --file "$(win "$work/v-display.xsv")" /sys/v-display.xsv
  --file "$(win "$work/editor.xap")" /bin/editor.xap
  --immutable "$(win "$work/face.ldf")"
  --config-line HOME=/bin/launcher.xap)
for a in launcher files calc edit notes sheet organizer; do
  up=$(echo "$a" | tr a-z A-Z)
  args+=(--file "$(win "$apps/$up.XAP")" "/bin/$a.xap")
done
"$media" "${args[@]}"
"$mksys" --validate-flash pico2 core-256k integrated "$(win "$out/system.lfs")" | tee "$out/system-range.txt"
"$media" check-config "$(win "$out/system.lfs")" "$(win "$out/core.elf")" | tee "$out/config-check.txt"
"$media" extract "$(win "$out/system.lfs")" /IO.SYS "$(win "$work/io-check.sys")"
grep -qx 'SD_DETECT GPIO 22' "$work/io-check.sys" || { echo "wrong card detect pin in the medium" >&2; exit 1; }
"$media" window "$(win "$out/system.lfs")" "$(win "$out/window.bin")"
"$media" inspect "$(win "$out/system.lfs")" > "$out/system-inventory.txt"

log "MANIFEST and SHA256SUMS"
{
  echo "LittleDOrS 0.1.0 product media - PicoCalc RP2350 GENERAL"
  echo "candidate: ${PRODUCT_CANDIDATE:-unnamed}"
  # No local paths: the apps are named by their branch commit and hashes.
  echo "source: core ${SOURCE_COMMIT:-$(git rev-parse --short HEAD)$(git diff --quiet HEAD -- . || echo '+uncommitted')}"
  echo "base: $(sha256sum "$base/system.lfs" | cut -c1-64)  boards/picocalc/base/system.lfs"
  echo
  echo "internal Flash (written once by the installer; games do not need a rewrite)"
  echo "  core.uf2    0x10000000  lifecycle Core, $(stat -c %s "$out/core.uf2") B UF2"
  echo "  system.lfs  0x10040000  LittleFS 0x10040000-0x10200000, erased XIP slot 0, window 0x10240000"
  echo "  window.bin  0x10240000  Immutable Asset Window: face.ldf (inspection copy; part of system.lfs)"
  echo "  usbfile.extent   0x10300000  XIP slot 4, USB file service"
  echo "  imejp-sd.extent  0x10340000  XIP slot 5, SD IME, engine $(basename "$ime") $(sha256sum "$ime/imejp-sd.extent" | cut -c1-16)"
  echo
  echo "SD card: nothing has to be on it (FAT16/FAT32; apps write only under /sd/data). Games are separate packages."
  echo
  grep -E '^LittleFS|^immutable|^  face' "$out/system-inventory.txt"
  echo
  echo "standard apps (SHA-256)"
  for a in launcher files calc edit notes sheet organizer; do
    up=$(echo "$a" | tr a-z A-Z)
    printf '  /bin/%-14s %s\n' "$a.xap" "$(sha256sum "$apps/$up.XAP" | cut -c1-64)"
  done
} > "$out/MANIFEST.txt"
# Distributed text must not carry local paths.
! grep -rIil -e "$HOME" -e "$(cd "$repo/.." && pwd)" -e "$(basename "$HOME")" "$out"/*.txt
(cd "$out" && find . -path ./work -prune -o -type f ! -name SHA256SUMS -print | sed 's|^\./||' | sort | xargs sha256sum > SHA256SUMS)
cat "$out/MANIFEST.txt"
