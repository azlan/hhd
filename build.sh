#!/usr/bin/env bash
# HHD production build: release binaries target/release/hhd + hhd-cli
# (Linux counterpart of build.bat)
# Usage: ./build.sh [x11]   ("x11" = X11-only build, no Wayland deps)
set -euo pipefail
cd "$(dirname "$0")"
if [ "${1:-}" = "x11" ]; then
    echo "X11-only build (no Wayland dependencies)"
    cargo build --release --locked -p hhd-app --no-default-features -p hhd-cli
else
    cargo build --release --locked -p hhd-app -p hhd-cli
fi
echo
echo "Build OK:"
ls -lh target/release/hhd target/release/hhd-cli
