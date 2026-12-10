#!/usr/bin/env bash
# Builds Tern's release files on this machine, with no CI needed:
#
#   dist/tern-VERSION-x86_64-linux.tar.gz   portable build for any distro
#   dist/tern_VERSION-1_amd64.deb            Debian, Ubuntu, Mint, Pop!_OS
#   dist/tern-VERSION-1.x86_64.rpm           Fedora, RHEL, Rocky, Alma, openSUSE
#   dist/tern-VERSION-1-x86_64.pkg.tar.zst   Arch, CachyOS, EndeavourOS, Manjaro
#   dist/SHA256SUMS
#
# The binary is linked against glibc 2.28 with zig, so it runs on distros from
# about 2019 onwards (Debian 10, Ubuntu 20.04, RHEL 8) as well as current ones.
# zig, cargo-zigbuild and nfpm are downloaded once into ~/.local/share/tern-build
# (or $TERN_TOOLS) and checked against pinned checksums.
set -euo pipefail

cd "$(dirname "$0")/.."
root=$(pwd)
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n1)
glibc=2.28
tools=${TERN_TOOLS:-$HOME/.local/share/tern-build}

zig_version=0.17.1
zig_sha=3581863e3cbcfd0fce0efc682ce7e9e93da96668a977791d356a26d2a7e9b17a
nfpm_version=2.49.1
nfpm_sha=381db5efc5b65219f14b91aae0493577191ac399d1108abd5d1387a6ff900dd6

step() { printf '\n\033[1m==> %s\033[0m\n' "$*"; }

fetch() { # url sha256 output
    curl -fL --progress-bar -o "$3" "$1"
    echo "$2  $3" | sha256sum -c --quiet
}

mkdir -p "$tools/bin"
zig_dir=$tools/zig-x86_64-linux-$zig_version
if [[ ! -x $zig_dir/zig ]]; then
    step "Downloading zig $zig_version"
    fetch "https://ziglang.org/download/$zig_version/zig-x86_64-linux-$zig_version.tar.xz" \
        "$zig_sha" "$tools/zig.tar.xz"
    tar -xf "$tools/zig.tar.xz" -C "$tools"
    rm "$tools/zig.tar.xz"
fi
if [[ ! -x $tools/bin/cargo-zigbuild ]]; then
    step "Installing cargo-zigbuild"
    cargo install --locked --root "$tools" cargo-zigbuild
fi
if [[ ! -x $tools/bin/nfpm ]]; then
    step "Downloading nfpm $nfpm_version"
    fetch "https://github.com/goreleaser/nfpm/releases/download/v$nfpm_version/nfpm_${nfpm_version}_Linux_x86_64.tar.gz" \
        "$nfpm_sha" "$tools/nfpm.tar.gz"
    tar -xzf "$tools/nfpm.tar.gz" -C "$tools/bin" nfpm
    rm "$tools/nfpm.tar.gz"
fi
export PATH=$tools/bin:$zig_dir:$PATH

step "Building Tern $version against glibc $glibc"
# The system libraries linked against (libxkbcommon and friends) were built for this
# machine's newer glibc. Their own undefined symbols are resolved on the user's
# machine against the user's copies of those libraries, so don't check them here;
# the glibc check below still covers everything Tern itself needs.
export RUSTFLAGS="${RUSTFLAGS:-} -C link-arg=-Wl,--allow-shlib-undefined"
cargo zigbuild --release --locked \
    --target "x86_64-unknown-linux-gnu.$glibc" \
    --target-dir target/dist

rm -rf dist
mkdir -p dist/build
cp target/dist/x86_64-unknown-linux-gnu/release/tern dist/build/tern

# Make sure nothing newer than the chosen glibc slipped in.
newest=$(objdump -T dist/build/tern | grep -o 'GLIBC_[0-9.]*' | sort -Vu | tail -n1)
step "Newest glibc symbol: $newest"
if [[ $(printf '%s\n' "${newest#GLIBC_}" "$glibc" | sort -V | tail -n1) != "$glibc" ]]; then
    echo "The binary needs $newest, newer than $glibc." >&2
    exit 1
fi

step "Portable tarball"
name=tern-$version-x86_64-linux
stage=dist/build/$name
mkdir -p "$stage"
cp dist/build/tern packaging/tern.desktop assets/tern.svg LICENSE README.md "$stage/"
cp packaging/install.sh "$stage/install.sh"
chmod 755 "$stage/tern" "$stage/install.sh"
tar -C dist/build -czf "dist/$name.tar.gz" --owner=0 --group=0 "$name"

for format in deb rpm archlinux; do
    step "Package: $format"
    VERSION=$version nfpm package --config packaging/nfpm.yaml --packager "$format" --target dist/
done

rm -rf dist/build
(cd dist && sha256sum -- * > SHA256SUMS)

step "Done"
ls -lh dist
echo
echo "Upload with: gh release create v$version dist/* --title \"Tern $version\""
cd "$root"
