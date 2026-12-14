#!/usr/bin/env bash
# User-local install (no sudo): binaries + hicolor icon + desktop
# entry under ${PREFIX:-~/.local}. For a system install, run with
# PREFIX=/usr/local (needs the matching permissions).
set -euo pipefail
cd "$(dirname "$0")/.."
PREFIX="${PREFIX:-$HOME/.local}"

for bin in hhd hhd-cli; do
    if [ ! -x "target/release/$bin" ]; then
        echo "target/release/$bin missing -- run ./build.sh first" >&2
        exit 1
    fi
done

install -Dm755 target/release/hhd "$PREFIX/bin/hhd"
install -Dm755 target/release/hhd-cli "$PREFIX/bin/hhd-cli"
install -Dm644 packaging/hhd-icon.png \
    "$PREFIX/share/icons/hicolor/256x256/apps/hhd.png"
install -Dm644 packaging/hhd.desktop \
    "$PREFIX/share/applications/hhd.desktop"
for tpl in templates/*.ksy; do
    install -Dm644 "$tpl" "$PREFIX/share/hhd/templates/$(basename "$tpl")"
done

if command -v gtk-update-icon-cache >/dev/null; then
    gtk-update-icon-cache -q "$PREFIX/share/icons/hicolor" || true
fi
if command -v desktop-file-validate >/dev/null; then
    desktop-file-validate "$PREFIX/share/applications/hhd.desktop" || true
fi

echo "Installed to $PREFIX (bin, icon, desktop entry)."
case ":$PATH:" in
    *":$PREFIX/bin:"*) ;;
    *) echo "Note: $PREFIX/bin is not on your PATH; add it or launch $PREFIX/bin/hhd directly." ;;
esac
