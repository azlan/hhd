#!/usr/bin/env bash
# HHD production build: release binaries target/release/hhd + hhd-cli
# (Linux counterpart of build.bat)
set -euo pipefail
cd "$(dirname "$0")"
cargo build --release --locked -p hhd-wayland -p hhd-cli
echo
echo "Build OK:"
ls -lh target/release/hhd target/release/hhd-cli
