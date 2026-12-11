#!/usr/bin/env bash
# Points the tern-ssh-bin AUR package at a published GitHub release and regenerates
# .SRCINFO for both AUR packages.
#
#   scripts/aur.sh 0.2.0
#
# Then publish each package from its folder in your clone of the AUR repository:
#   git clone ssh://aur@aur.archlinux.org/tern-ssh-bin.git
#   cp packaging/aur/tern-ssh-bin/{PKGBUILD,.SRCINFO} tern-ssh-bin/
#   cd tern-ssh-bin && git commit -am "Update to 0.2.0" && git push
set -euo pipefail
cd "$(dirname "$0")/.."

version=${1:?usage: scripts/aur.sh VERSION}
asset="tern-$version-x86_64-linux.tar.gz"
sums=$(gh release download "v$version" -R C1ht/Tern -p SHA256SUMS -O -)
sha=$(awk -v f="$asset" '$2 == f { print $1 }' <<<"$sums")
[[ -n $sha ]] || { echo "No $asset in release v$version" >&2; exit 1; }

bin=packaging/aur/tern-ssh-bin
sed -i -e "s/^pkgver=.*/pkgver=$version/" -e "s/^pkgrel=.*/pkgrel=1/" \
    -e "s/^sha256sums=.*/sha256sums=('$sha')/" "$bin/PKGBUILD"

for dir in packaging/aur/*/; do
    (cd "$dir" && makepkg --printsrcinfo > .SRCINFO)
done
echo "tern-ssh-bin now points at v$version ($sha)"
