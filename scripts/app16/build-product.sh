#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# The whole product from a fresh clone: generated face, standard apps, media.
# Host files only; nothing is flashed.
#   scripts/app16/build-product.sh OUT        (PRODUCT_CANDIDATE names it)
# Needs Rust as in rust-toolchain.toml with the thumbv6m and thumbv8m targets,
# node, pwsh, and the crates of the lock files (cargo fetch) in the cache.
set -euo pipefail
cd "$(dirname "$0")/../.."
mkdir -p target/standard-apps
node scripts/make-compact-ldf1.mjs sdk/template/assets/phase9/mixed.ldf target/standard-apps/face13.ldf
bash apps/xap/build-xaps.sh
exec bash scripts/app16/build-product-media.sh "$1" target/standard-apps
