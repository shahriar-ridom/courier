#!/bin/bash
# Pack Courier with GTK, WebKitGTK and GStreamer into one file.
# Usage: packaging/appimage.sh PROGRAM OUTPUT
#
# WebKitGTK has the paths of its helper programs compiled in. They are replaced
# by relative ones of the same length, so AppRun starts Courier from the top of
# the image.
set -euo pipefail
cd "$(dirname "$0")/.."

bin=$1
out=$(realpath -m "$2")
id=io.github.courier.Courier
sys=/usr/lib/x86_64-linux-gnu
app=$(mktemp -d)
trap 'rm -rf "$app"' EXIT
lib=$app/usr/lib
mkdir -p "$app/usr/bin" "$lib/real" "$app/usr/share" "$app/usr/compat"

# ---- Programs ----
# Each one is a small script in front of the real program. The script starts it
# with the C library in the image when the system's is too old (see AppRun).
program() { # source, path in the image
  local name; name=$(basename "$2")
  install -m755 "$1" "$lib/real/$name"
  mkdir -p "$app/$(dirname "$2")"
  local up; up=$(realpath -m --relative-to="/$(dirname "$2")" /usr/lib/real)
  cat > "$app/$2" <<SCRIPT
#!/bin/sh
real="\${0%/*}/$up/$name"
[ -n "\${COURIER_COMPAT:-}" ] || exec "\$real" "\$@"
exec "\$COURIER_COMPAT/ld-linux-x86-64.so.2" --library-path "\$COURIER_COMPAT" "\$real" "\$@"
SCRIPT
  chmod 755 "$app/$2"
}
program "$bin" usr/bin/courier
for helper in "$sys"/webkitgtk-6.0/WebKit*Process; do
  program "$helper" "webkit/$(basename "$helper")"
done
program "$sys/gstreamer1.0/gstreamer-1.0/gst-plugin-scanner" usr/lib/gst-plugin-scanner
program /usr/bin/xdg-dbus-proxy usr/bin/xdg-dbus-proxy
install -m755 /usr/bin/bwrap "$lib/real/bwrap"
install -m755 packaging/appimage-bwrap "$app/usr/bin/bwrap"

# ---- Loaded at run time ----
mkdir -p "$app/webkit/injected-bundle" "$lib/gstreamer-1.0" "$lib/loaders" "$lib/gio"
cp "$sys"/webkitgtk-6.0/injected-bundle/*.so "$app/webkit/injected-bundle/"
for p in alaw app audioconvert audiofx audioparsers audiorate audioresample \
  audiotestsrc autodetect compositor coreelements gio isomp4 jpeg level libav \
  matroska mpg123 multifile ogg openh264 opengl opus opusparse pipewire playback png \
  pulseaudio rawparse subparse theora typefindfunctions videoconvertscale \
  videofilter videoparsersbad videorate videotestsrc video4linux2 volume \
  vorbis vpx wavparse webrtcdsp; do
  if [ -f "$sys/gstreamer-1.0/libgst$p.so" ]; then
    cp "$sys/gstreamer-1.0/libgst$p.so" "$lib/gstreamer-1.0/"
  else
    echo "note: no GStreamer plugin $p"
  fi
done
cp "$sys"/gdk-pixbuf-2.0/2.10.0/loaders/*.so "$lib/loaders/"
mkdir -p "$lib/pipewire-0.3" "$lib/spa-0.2"
for m in access adapter client-device client-node metadata portal protocol-native rt session-manager; do
  cp "$sys/pipewire-0.3/libpipewire-module-$m.so" "$lib/pipewire-0.3/"
done
for d in audioconvert audiomixer control support videoconvert; do cp -r "$sys/spa-0.2/$d" "$lib/spa-0.2/"; done
cp -r /usr/share/pipewire "$app/usr/share/"

# ---- Shared libraries ----
# Left to the system: the graphics stack, which has to match its drivers, and
# what the AppImage project lists as present and stable everywhere.
system='^(ld-linux.*|lib(c|m|dl|rt|pthread|resolv|util|anl|mvec|nsl|BrokenLocale|thread_db)\.so.*|lib(stdc\+\+|gcc_s)\.so.*|lib(GL|EGL|GLX|GLdispatch|OpenGL|GLESv2|gbm|drm.*|glapi)\.so.*|libX11.*|libxcb(-(dri2|dri3|glx|present|sync|xfixes|randr))?\.so.*|lib(fontconfig|freetype|expat|z|uuid|asound|com_err|p11-kit)\.so.*)$'
find "$app" -type f \( -name '*.so*' -o -path '*/real/*' \) -print0 |
  xargs -0 -n 1 ldd 2>/dev/null | awk '$2 == "=>" && $3 ~ /^\// { print $3 }' | sort -u |
  while read -r path; do
    name=$(basename "$path")
    [[ $name =~ $system ]] || cp -Ln "$path" "$lib/$name"
  done
find "$app" -type f \( -name '*.so*' -o -path '*/real/*' \) | while read -r file; do
  strip --strip-unneeded "$file" 2>/dev/null || true
  patchelf --set-rpath "\$ORIGIN/$(realpath --relative-to="$(dirname "$file")" "$lib")" "$file"
done

# For systems with an older C library than this one: AppRun decides.
for name in ld-linux-x86-64.so.2 libc.so.6 libm.so.6 libdl.so.2 librt.so.1 \
  libpthread.so.0 libresolv.so.2 libutil.so.1 libmvec.so.1 libstdc++.so.6 libgcc_s.so.1; do
  cp -L "$sys/$name" "$app/usr/compat/"
done
ldd --version | sed -n '1s/.* //p' > "$app/usr/compat/version"

# ---- WebKit's paths ----
relative() { # path in the system, path in the image: same length, padded with ./
  local pad=$((${#1} - ${#2})) dots=
  ((pad >= 0))
  while ((pad >= 2)); do dots+=./ pad=$((pad - 2)); done
  local new=$dots$2
  # One character left over: a doubled slash.
  ((pad == 0)) || new=${new/\//\/\/}
  from=$1 to=$new perl -0777 -pi -e 's/\Q$ENV{from}\E/$ENV{to}/g' "$lib/libwebkitgtk-6.0.so.4"
  grep -qaF "$new" "$lib/libwebkitgtk-6.0.so.4" || { echo "$1 is not in WebKitGTK" >&2; exit 1; }
}
# Not under usr/: the sandbox makes this folder at the same path from its root,
# where /usr is the system's and read-only.
relative "$sys/webkitgtk-6.0" webkit
relative /usr/bin/bwrap usr/bin/bwrap
relative /usr/bin/xdg-dbus-proxy usr/bin/xdg-dbus-proxy

# ---- Data ----
sed "s|$sys/gdk-pixbuf-2.0/2.10.0/loaders|usr/lib/loaders|" \
  "$sys/gdk-pixbuf-2.0/2.10.0/loaders.cache" > "$lib/loaders.cache"
mkdir -p "$app/usr/share/glib-2.0/schemas" "$app/usr/share/icons" "$app/usr/share/applications"
cp /usr/share/glib-2.0/schemas/org.gtk.gtk4.*.xml "$app/usr/share/glib-2.0/schemas/"
glib-compile-schemas "$app/usr/share/glib-2.0/schemas"
cp -r /usr/share/icons/Adwaita data/icons/hicolor "$app/usr/share/icons/"
cp "data/$id.desktop" "$app/usr/share/applications/"
# File types, for systems without shared-mime-info: SVG icons need them.
install -Dm644 /usr/share/mime/mime.cache "$app/usr/share/fallback/mime/mime.cache"
cp "data/$id.desktop" "data/icons/hicolor/256x256/apps/$id.png" "$app/"
ln -s "$id.png" "$app/.DirIcon"
# The licences of everything packed in here.
mapfile -t names < <(find "$lib" -maxdepth 1 -name '*.so*' -printf '*/%f\n')
for package in $(dpkg -S "${names[@]}" 2>/dev/null | cut -d: -f1 | sort -u); do
  if [ -f "/usr/share/doc/$package/copyright" ]; then
    install -Dm644 "/usr/share/doc/$package/copyright" "$app/usr/share/doc/$package/copyright"
  fi
done
install -Dm644 LICENSE "$app/usr/share/doc/courier/copyright"
install -m755 packaging/AppRun "$app/AppRun"

mksquashfs "$app" "$app.squashfs" -root-owned -noappend -quiet -no-progress -comp zstd -Xcompression-level 19
cat /opt/appimage/runtime "$app.squashfs" > "$out"
rm "$app.squashfs"
chmod 755 "$out"
