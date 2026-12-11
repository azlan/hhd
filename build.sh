#!/usr/bin/env bash
# HHD production build: release binaries target/release/hhd + hhd-cli
# (Linux counterpart of build.bat)
set -euo pipefail
cd "$(dirname "$0")"
cargo build --release -p hhd-app -p hhd-cli --locked
echo
echo "Build OK:"
ls -lh target/release/hhd target/release/hhd-cli
