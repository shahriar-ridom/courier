#!/bin/sh
# Install one kind of package from dist/ in a clean container and start it.
# Usage, as root: packaging/test-install.sh deb|rpm|arch|archive|appimage VERSION
set -eu
kind=$1
version=$2
dist=$(cd "$(dirname "$0")/.." && pwd)/dist
export DEBIAN_FRONTEND=noninteractive

case $kind in
  deb)
    apt-get update -q
    apt-get install -qy --no-install-recommends "$dist/courier_${version}_amd64.deb"
    ;;
  rpm) dnf install -y --setopt=install_weak_deps=False "$dist/courier-$version-1.x86_64.rpm" ;;
  arch) pacman -Syu --noconfirm && pacman -U --noconfirm "$dist/courier-$version-1-x86_64.pkg.tar.zst" ;;
  archive)
    apt-get update -q
    apt-get install -qy --no-install-recommends libgtk-4-1 libadwaita-1-0 \
      libwebkitgtk-6.0-4 libgstreamer-plugins-base1.0-0 libopus0
    tar -C /opt -xzf "$dist/courier-$version-linux-x86_64.tar.gz"
    ln -s "/opt/courier-$version-linux-x86_64/courier" /usr/bin/courier
    "/opt/courier-$version-linux-x86_64/install.sh"
    ;;
  appimage)
    # What every desktop has and the image leaves to the system.
    apt-get update -q
    apt-get install -qy --no-install-recommends libgl1 libegl1 libgles2 libgbm1 \
      libfontconfig1 libx11-6 libx11-xcb1 libxcb1 libasound2t64
    # A download isn't executable, and neither is a stored workflow artifact.
    install -m 755 "$dist/Courier-$version-x86_64.AppImage" /usr/bin/courier
    # Containers have no FUSE.
    export APPIMAGE_EXTRACT_AND_RUN=1
    ;;
  *) echo "unknown kind: $kind" >&2; exit 1 ;;
esac

got=$(courier --version)
[ "$got" = "courier $version" ] || { echo "got: $got" >&2; exit 1; }
echo "ok: $kind, $got"
