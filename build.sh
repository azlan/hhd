#!/usr/bin/env bash
# HHD production build: release binaries target/release/hhd-wayland + hhd-cli
# (Linux counterpart of build.bat)
set -euo pipefail
cd "$(dirname "$0")"
cargo build --release --locked -p hhd-wayland -p hhd-cli
echo
echo "Build OK:"
ls -lh target/release/hhd-wayland target/release/hhd-cli
