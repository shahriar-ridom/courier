#!/bin/bash
# Build every release file into dist/. Usage: packaging/build.sh 0.2.0
#
# Runs in the container that packaging/setup-debian.sh prepares. The file names
# must match `asset_name` in crates/courier-app/src/update.rs, where the
# updater looks for them.
set -euo pipefail
cd "$(dirname "$0")/.."

version=${1:?usage: packaging/build.sh VERSION}
[[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$ ]] || {
  echo "Not a version number: $version" >&2
  exit 1
}
arch=x86_64
id=io.github.courier.Courier
dist=$PWD/dist
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir -p "$dist"

echo "== Interface"
npm --prefix frontend ci --no-audit --no-fund
npm --prefix frontend run build

echo "== Program"
export COURIER_VERSION=$version
cargo build --release --locked -p courier --features portable
bin=${CARGO_TARGET_DIR:-target}/release/courier
[[ $("$bin" --version) == "courier $version" ]]

echo "== Debian, Fedora/openSUSE and Arch packages"
export VERSION=$version STAGE=$work
export HOMEPAGE=https://github.com/${COURIER_UPDATE_REPO:-courier/courier}
GLIBC=$(objdump -T "$bin" | grep -o 'GLIBC_[0-9.]*' | sort -Vu | tail -n 1)
export GLIBC=${GLIBC#GLIBC_}
install -m755 "$bin" "$work/courier"
for kind in deb rpm arch; do echo "$kind" > "$work/package-$kind"; done
envsubst '$VERSION $STAGE $HOMEPAGE $GLIBC' < packaging/nfpm.yaml > "$work/nfpm.yaml"
nfpm package -f "$work/nfpm.yaml" -p deb -t "$dist/courier_${version}_amd64.deb"
nfpm package -f "$work/nfpm.yaml" -p rpm -t "$dist/courier-$version-1.$arch.rpm"
nfpm package -f "$work/nfpm.yaml" -p archlinux -t "$dist/courier-$version-1-$arch.pkg.tar.zst"

echo "== Plain archive"
name=courier-$version-linux-$arch
mkdir "$work/$name"
install -m755 "$bin" data/install.sh "$work/$name/"
echo archive > "$work/$name/courier.package"
cp -r LICENSE data/icons "data/$id.desktop" "$work/$name/"
tar -C "$work" --owner=0 --group=0 -czf "$dist/$name.tar.gz" "$name"

echo "== AppImage"
packaging/appimage.sh "$bin" "$dist/Courier-$version-$arch.AppImage"

cd "$dist"
sha256sum ./*"$version"* | sed 's|  \./|  |' > SHA256SUMS
ls -lh
