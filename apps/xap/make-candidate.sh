#!/usr/bin/env bash
# APP-12: assemble the standard-apps product candidate bundle from the XAPs
# built by build-xaps.sh. Host files only: nothing is flashed, no LittleFS
# image is written, no SD card is touched.
#
#   apps/xap/make-candidate.sh   -> target/standard-apps/product-candidate/
#
# Layout (paths as installed on the device volume):
#   bin/{launcher,files,calc,edit,notes,sheet,organizer}.xap
#   config/HOME.fragment  one CONFIG.SYS line; ONLY with the app-lifecycle Core
#   MANIFEST.txt          profiles, status per app, sizes
#   SHA256SUMS
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../.." && pwd)
src="$repo/target/standard-apps"
out="$src/product-candidate"
rm -rf "$out"
mkdir -p "$out/bin" "$out/config"
# name:status:profiles
apps="launcher:Release-candidate:RP2350-Standard,RP2350-Full
files:Release-candidate:RP2350-Standard,RP2350-Full
calc:Release-candidate:RP2350-Standard,RP2350-Full
edit:Release-candidate:RP2350-Standard,RP2350-Full
notes:Release-candidate:RP2350-Standard,RP2350-Full
sheet:Release-candidate:RP2350-Standard,RP2350-Full
organizer:Experimental:RP2350-Full"
{
  echo "LittleDOrS standard applications - product candidate (NOT FLASHED, NOT RELEASED)"
  echo "source: $(git -C "$repo" rev-parse --short HEAD)"
  echo "memory profile: RP2350 GENERAL (PicoCalc). RP2040: none of these apps fit (32 KiB XAP window)."
  echo "host and instruction-model evidence only; hardware qualification NOT RUN."
  echo
  printf '%-20s %-18s %-28s %9s %9s\n' file status profiles bytes ram
} > "$out/MANIFEST.txt"
while IFS=: read -r name status profiles; do
  up=$(echo "$name" | tr a-z A-Z)
  cp "$src/$up.XAP" "$out/bin/$name.xap"
  bytes=$(wc -c < "$out/bin/$name.xap")
  ram=$("$repo/target/release/littledors-pack" inspect "$out/bin/$name.xap" | sed -n 's/.* ram=\([0-9]*\).*/\1/p')
  printf '%-20s %-18s %-28s %9s %9s\n' "/bin/$name.xap" "$status" "$profiles" "$bytes" "$ram" >> "$out/MANIFEST.txt"
done <<< "$apps"
cat >> "$out/MANIFEST.txt" <<'EOF'

config/HOME.fragment: add this line to CONFIG.SYS ONLY together with the
app-lifecycle Core (integrate/standard-apps-core, approval pending). An older
Core rejects the unknown HOME= directive and boots the recovery path.
Without it, run the apps from the Native Shell with RUN /bin/<app>.xap.
Data directories (/data, /notes) are created by the apps on first save.
EOF
printf 'HOME=/bin/launcher.xap\n' > "$out/config/HOME.fragment"
(cd "$out" && find bin config MANIFEST.txt -type f | sort | xargs sha256sum > SHA256SUMS)
cat "$out/MANIFEST.txt"
cat "$out/SHA256SUMS"
