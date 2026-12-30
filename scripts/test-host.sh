#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# All host tests, several test programs at a time:
#   scripts/test-host.sh [JOBS] [crates|apps|examples] [NAME]
# NAME (a pattern) selects the test programs.
# Reports go to target/reports.
set -euo pipefail
cd "$(dirname "$0")/.."
jobs=${1:-4} parts=${2:-crates apps examples}; export ONLY=${3:-.}
mkdir -p target/reports target/standard-apps
[ -f target/standard-apps/face13.ldf ] || node scripts/make-compact-ldf1.mjs sdk/template/assets/phase9/mixed.ldf target/standard-apps/face13.ldf
export LOG="$PWD/target/reports/host-tests"; rm -rf "$LOG"; mkdir -p "$LOG"
for part in $parts; do
  case $part in crates) dir=.;; apps) dir=apps;; examples) dir=sdk/examples;; esac
  # "Executable tests/x.rs (path)": each one runs in the folder of its crate.
  (cd "$dir" && cargo test --locked --no-run --message-format=json 2>/dev/null) |
    node -e '
      const lines = require("fs").readFileSync(0, "utf8").split("\n").filter(l => l.startsWith("{")).map(JSON.parse);
      if (!lines.some(l => l.reason === "build-finished" && l.success)) { console.error(process.argv[1] + ": the tests do not compile"); process.exit(1); }
      for (const l of lines) if (l.reason === "compiler-artifact" && l.profile.test && l.executable && RegExp(process.env.ONLY).test(l.target.name))
        process.stdout.write([process.argv[1] + "-" + l.package_id.replace(/^.*[/#]([\w-]+)[#@].*$/, "$1") + "-" + l.target.name, require("path").dirname(l.manifest_path), l.executable].join("\0") + "\0");' "$part" >> "$LOG/list"
done
one() { if (cd "$2" && CARGO_MANIFEST_DIR="$2" "$3" > "$LOG/$1.txt" 2>&1); then r=ok; else r=FAILED; fi
  echo "$r $1: $(grep -h '^test result' "$LOG/$1.txt" | tail -n 1 | sed 's/^test result: //')"; }
export -f one
[ -s "$LOG/list" ] || { echo "no test selected" >&2; exit 1; }
xargs -0 -n3 -P"$jobs" bash -c 'one "$@"' _ < "$LOG/list" | tee "$LOG/summary.txt"
! grep -q '^FAILED' "$LOG/summary.txt"
