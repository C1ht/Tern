#!/usr/bin/env bash
# Installs the portable Tern build for your user (or system-wide with sudo).
#
#   ./install.sh               install to ~/.local
#   sudo ./install.sh          install to /usr/local
#   ./install.sh --uninstall   remove it again (your vault is kept)
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
if [[ $(id -u) -eq 0 ]]; then
    prefix=${PREFIX:-/usr/local}
else
    prefix=${PREFIX:-$HOME/.local}
fi

files=(
    "$prefix/bin/tern"
    "$prefix/share/applications/tern.desktop"
    "$prefix/share/icons/hicolor/scalable/apps/tern.svg"
)

if [[ ${1:-} == --uninstall ]]; then
    rm -f "${files[@]}"
    echo "Removed Tern from $prefix."
    echo "Your vault is still in ~/.local/share/tern; delete that folder to remove your data too."
    exit 0
fi

install -Dm755 "$here/tern" "${files[0]}"
install -Dm644 "$here/tern.desktop" "${files[1]}"
install -Dm644 "$here/tern.svg" "${files[2]}"
command -v update-desktop-database >/dev/null && update-desktop-database -q "$prefix/share/applications" || true
command -v gtk-update-icon-cache >/dev/null && gtk-update-icon-cache -qtf "$prefix/share/icons/hicolor" 2>/dev/null || true

echo "Installed Tern to $prefix/bin/tern."
case ":$PATH:" in
    *":$prefix/bin:"*) ;;
    *) echo "Add $prefix/bin to your PATH to start it with 'tern', or launch it from your app menu." ;;
esac
