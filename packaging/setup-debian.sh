#!/bin/sh
# Install what packaging/build.sh needs, in a debian:trixie container, as root.
# The release is built on Debian 13 because it has the oldest glibc, GTK and
# WebKitGTK that Courier supports, so the binary also runs on newer systems.
set -eu
export DEBIAN_FRONTEND=noninteractive

apt-get update -q
apt-get install -qy --no-install-recommends \
  build-essential ca-certificates curl git pkg-config perl cmake clang file \
  libgtk-4-dev libadwaita-1-dev libwebkitgtk-6.0-dev \
  libgstreamer1.0-dev libgstreamer-plugins-base1.0-dev \
  nodejs npm \
  patchelf squashfs-tools zstd gettext-base \
  bubblewrap xdg-dbus-proxy librsvg2-common glib-networking adwaita-icon-theme \
  gstreamer1.0-plugins-base gstreamer1.0-plugins-good gstreamer1.0-plugins-bad \
  gstreamer1.0-libav gstreamer1.0-gl gstreamer1.0-pipewire gstreamer1.0-pulseaudio

# Debian's Rust is older than Courier needs.
if ! command -v cargo >/dev/null; then
  curl -fsSL https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain "${RUST_VERSION:-1.99.0}"
fi

# Fetch a file and stop if it is not the exact one expected.
fetch() {
  curl -fsSL "$1" -o "$3"
  echo "$2  $3" | sha256sum -c - >/dev/null
}

# nfpm writes the .deb, .rpm and Arch packages.
nfpm=2.49.2
fetch "https://github.com/goreleaser/nfpm/releases/download/v$nfpm/nfpm_${nfpm}_amd64.deb" \
  e0bdebb4da741c4aa36a807543769fef350f0c9c444e4838b57477162af75456 /tmp/nfpm.deb
dpkg -i /tmp/nfpm.deb >/dev/null
rm /tmp/nfpm.deb

# The small program at the front of every AppImage.
mkdir -p /opt/appimage
fetch https://github.com/AppImage/type2-runtime/releases/download/20251108/runtime-x86_64 \
  2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d /opt/appimage/runtime
