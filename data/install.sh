#!/bin/sh
# Add Courier to this user's app menu, with its icon, so docks, window
# switchers and notifications can show it. Undo with --remove.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
share=${XDG_DATA_HOME:-$HOME/.local/share}
id=io.github.courier.Courier
icons="256x256/apps/$id.png scalable/apps/$id.svg symbolic/apps/$id-symbolic.svg"

refresh() {
  if command -v gtk-update-icon-cache >/dev/null && [ -f "$share/icons/hicolor/index.theme" ]; then
    gtk-update-icon-cache -qtf "$share/icons/hicolor" || true
  fi
  if command -v update-desktop-database >/dev/null; then
    update-desktop-database -q "$share/applications" || true
  fi
}

if [ "${1:-}" = --remove ]; then
  for i in $icons; do rm -f "$share/icons/hicolor/$i"; done
  rm -f "$share/applications/$id.desktop"
  refresh
  echo "Removed Courier from the app menu."
  exit
fi

bin=${1:-}
if [ -z "$bin" ] && [ -x "$here/courier" ]; then
  # In the release archive the program is next to this script.
  bin=$here/courier
elif [ -z "$bin" ]; then
  # The newest build, so an old release build is not started by mistake.
  bin=$(ls -t "$here/../target/release/courier" "$here/../target/debug/courier" 2>/dev/null | head -n 1)
fi
[ -x "$bin" ] || { echo "Build Courier first: cargo build --release -p courier" >&2; exit 1; }
bin=$(realpath "$bin")
case $bin in *[\"\\\`\$%\|\&]*) echo "Unsupported character in $bin" >&2; exit 1 ;; esac

for i in $icons; do install -Dm644 "$here/icons/hicolor/$i" "$share/icons/hicolor/$i"; done
mkdir -p "$share/applications"
sed "s|^Exec=.*|Exec=\"$bin\"|" "$here/$id.desktop" > "$share/applications/$id.desktop"
refresh
echo "Courier is in the app menu and starts $bin"
