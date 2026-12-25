# Development

## Requirements

| Tool | Version used | Notes |
| --- | --- | --- |
| Rust | stable 1.99.0 (MSRV 1.95) | No nightly needed (TD-001) |
| GTK | 4.24 | `gtk4` crate feature `v4_14` |
| libadwaita | 1.10 | crate feature `v1_6` |
| WebKitGTK | 6.0 (2.54) | `webkit6` crate feature `v2_48` |
| Node.js / npm | 24 / 11 | Build-time only; nothing from npm ships at runtime |

Arch: `pacman -S rust gtk4 libadwaita webkitgtk-6.0 nodejs npm openssl`.
Debian/Ubuntu: `libgtk-4-dev libadwaita-1-dev libwebkitgtk-6.0-dev libssl-dev`.

Calls need GStreamer at run time: base and good plugins, the PipeWire
plugin, `webrtcdsp` (gst-plugins-bad) for echo cancellation, and for video an
H.264 encoder and decoder. Arch:
`pacman -S gst-plugins-good gst-plugins-bad gst-plugins-ugly gst-libav gst-plugin-pipewire`
(`x264enc` and `avdec_h264`; the openh264 plugin also works). Screen sharing
needs an xdg-desktop-portal backend with ScreenCast.

SQLCipher is compiled in (`libsqlite3-sys/bundled-sqlcipher`) and links the
system OpenSSL `libcrypto`.

## Build and run

```sh
npm --prefix frontend ci
npm --prefix frontend run build    # writes frontend/dist, embedded by build.rs
cargo run -p courier
```

`cargo build` fails with a clear message if `frontend/dist` is missing.

| Variable | Effect |
| --- | --- |
| `COURIER_LOG` | tracing filter, default `courier=info,warn`, with the library's request and download modules off (`LOG_FILTER` in `main.rs`). Example: `COURIER_LOG=courier=debug` |
| `COURIER_DEVTOOLS=1` | Enables the WebKit inspector (debug builds only) |
| `COURIER_TEST_CAMERA=1` | Uses colour bars with a clock as the camera, for machines without one. Works in real calls |
| `COURIER_VIDEO_SELFTEST=1` | Opens a video call with no one on it, 3 s after start (debug builds only). See below |

Flags: `--background` starts hidden in the tray. `--version` prints the version.

## Checks before every commit

```sh
cargo fmt --all
cargo clippy --all-targets -- -D warnings
cargo test
npm --prefix frontend run typecheck
```

## Changing the IPC contract

1. Edit the types in `crates/courier-ipc/src/lib.rs`. Bump `PROTOCOL_VERSION`
   on breaking changes.
2. Regenerate the TypeScript types:
   `COURIER_BLESS=1 cargo test -p courier-ipc`.
3. Without that step, `typescript_bindings_are_current` fails, so drift
   cannot reach `main`.

ts-rs prints a note that it ignores `deny_unknown_fields`. This is expected:
the attribute affects decoding only, not the generated types.

## Debugging the UI

* Inspector: `COURIER_DEVTOOLS=1 cargo run -p courier`, then right-click and
  choose Inspect Element. In release builds the inspector is compiled out.
* Trigger app actions from a shell, e.g. open Settings:
  `gdbus call --session --dest io.github.courier.Courier --object-path /io/github/courier/Courier --method org.gtk.Actions.Activate preferences '[]' '{}'`
* Crash-recovery test: kill the `WebKitWebProcess` descendant of `courier`.
  It runs inside a `bwrap` sandbox, so kill the process itself, not the
  wrapper. The app logs `web process terminated`, reloads and shows a toast.

* Tray-less test with throwaway settings: run the app inside
  `dbus-run-session` with `XDG_CONFIG_HOME`, `XDG_DATA_HOME` and
  `XDG_CACHE_HOME` pointed at a temporary directory. No StatusNotifierWatcher
  exists on that bus, and the autostart entry lands in the temporary config.
* Hyprland 0.56+ uses Lua dispatchers. To send keys to the window, use
  `hyprctl dispatch 'hl.dsp.send_shortcut({mods="", key="Tab", window="address:0x…"})'`.
  To close it, use `hl.dsp.window.close({window="address:0x…"})`.
* Core state transitions log as `session state state="..."`. The library's
  own logs need `COURIER_LOG=courier=debug,courier_core=debug,whatsapp_rust=info`.
  JIDs in Courier's logs go through `Redacted` (TD-008).
* After a QR scan, keep the app running until the state reaches `online`.
  Quitting during the first login can leave a half-linked device that the
  server then logs out.

## Testing call video without a call

`COURIER_VIDEO_SELFTEST=1 COURIER_TEST_CAMERA=1 cargo run -p courier` shows
the call screen with this side's stream looped back as the other side's:
capture, H.264 encode, decode and the native picture layer all run; only
WhatsApp is left out. Camera, Share screen and End call work. It needs no
linked account, so it can run with throwaway `XDG_*_HOME` directories, but on
the real session bus: the screen picker comes from the desktop portal.
Without `COURIER_TEST_CAMERA` and without a camera the loop shows black,
which is the "watch only" frame.

`cargo test -p courier call_video -- --nocapture` runs the same loop without
a window and prints the access-unit and keyframe counts. It skips itself when
no display or no H.264 codec is present.

## Gotchas found so far

* A `GtkPicture` asks for its paintable's full size, whatever
  `width-request` says. The call's corner picture is placed with the
  overlay's `get-child-position` instead.
* The library has no receive-only video: `CallHandle::stop_video` also stops
  decoding the other side. Keep the plane up and send a black frame.
* Its screen-share signalling (`start_screen_share`) is for group calls and
  fails on a one-to-one call. There the screen just replaces the camera.
* The library builds a call's media engine on the stack. With video that
  overflowed the default 2 MiB thread stack and segfaulted on answering;
  the core's threads use `CORE_STACK` (16 MiB).
* In a call with video the phone switches MLOW to a mode the library cannot
  decode. Calls use standard Opus instead (TD-015).
* A GStreamer keyframe request (`GstForceKeyUnit`, upstream) goes to the
  encoder's source pad. Sent to the element it travels on upstream and is
  lost.
* Live call debugging: run under gdb so a crash leaves stacks, with
  `COURIER_LOG=debug,webrtc=warn,webrtc_sctp=warn,webrtc_dtls=warn,webrtc_util=warn,sqlx=warn,zbus=warn,rustls=warn`.
  Debug builds log the other side's RTCP reports ("rtcp from the other
  side"), the played audio level (`played_peak`), and when the GTK thread
  stalls for more than 2 s.

* A `pipewiresink` that has no data yet blocks every `pipewiresrc` in the same
  process: the call microphone delivered nothing. Call playout and ringtones
  use `pulsesink` (through pipewire-pulse) instead. The check is
  `cargo test -p courier capture_delivers -- --ignored`; it needs a microphone.
* Never set a GStreamer pipeline to NULL on the GTK thread. It waits for
  streaming threads, and `webrtcdsp` and its probe lock each other while
  stopping, so the window froze on hang-up. `call_audio::shut_down` does it on
  a worker thread.

* A direct dependency on `wacore` or `waproto` turns their default `simd`
  feature back on and breaks stable builds. Use the re-exports
  `whatsapp_rust::{wacore, waproto}` instead.
* sqlx 0.9 rejects `format!`-built SQL at compile time. Build fixed variants
  with `concat!` instead.
* GTK CSS `@media (prefers-color-scheme: dark)` follows the system setting.
  It does not follow a scheme forced with `AdwStyleManager`. Style the dark
  chrome with `window.courier.dark`; `Shell::sync_theme` toggles that class.
* Views are rebuilt on each state change. Give every interactive control a
  stable `data-focus-key`, or keyboard focus is lost after the change.
* The library asks WhatsApp for its media servers once per download, and again
  for every expired link. Many photos at once got `429 rate-overlimit`. All
  downloads go through `Downloads` in `media.rs`, which asks once, waits when
  refused, then rests for a minute.
* `wacore_libsignal::protocol::session_cipher` logs repeated messages as
  errors, with contact addresses and key material. `LOG_FILTER` turns it off;
  the core logs messages that really can't be decrypted.
* `frontend/src/ui/emoji-data.ts` is generated from GTK's emoji list by
  `frontend/scripts/emoji.py`. Recent emoji and the skin tone are kept in the
  web view's `localStorage`.
* Pasted and dropped files are read by the shell (`attach.rs`), since the page
  must not see paths. A picture that is not a file yet is written to the
  private runtime folder and deleted once sent or removed. The check is
  `cargo test -p courier pictures_are -- --ignored`; it needs a display.
* That rebuild also ends any transition in the old element. Movement that must
  outlive it goes through `frontend/src/ui/motion.ts` (`carryControls` for
  switches and segments, `Glide` for the message log). The spring curves are
  tokens in `tokens.css`; script reads them from there.
* With hardware acceleration off, WebKit draws no `backdrop-filter`. The shell
  sets `data-solid` on the page then, and glass surfaces turn solid.
* WebKitGTK 2.54 takes `prefers-reduced-motion` from the GTK setting
  `gtk-interface-reduced-motion`, not from `gtk-enable-animations`.
* `URISchemeResponse::set_http_headers` replaces all headers, including the
  type set by `set_content_type`. Repeat `Content-Type` in the header map, or
  `nosniff` makes WebKit drop the stylesheet silently.
* whatsapp-rust default features need nightly (`simd`). Always use
  `default-features = false` (TD-001).

## Packages and updates

`packaging/build.sh VERSION` writes the release files to `dist/`. It runs in a
Debian 13 container, locally as in the release workflow:

```
docker run --rm -it -v "$PWD:/src" -w /src debian:trixie-slim bash
packaging/setup-debian.sh && . ~/.cargo/env && packaging/build.sh 0.2.0
```

`packaging/test-install.sh KIND VERSION` then installs one of them in a clean
container of the target system.

* One binary, built on the oldest supported system, goes into every package.
  `--features portable` builds OpenSSL in: Arch has `libcrypto.so.4`, Debian 13
  has `libcrypto.so.3`.
* Build-time variables: `COURIER_VERSION` (the release tag; else the crate
  version), `COURIER_UPDATE_REPO` (`owner/name`; without it the updater is off)
  and `COURIER_UPDATE_SERVER` (stands in for GitHub, to test an update locally).
* The updater knows its package by `/usr/share/courier/package`, by
  `courier.package` beside the program (archive) or by `$APPIMAGE`. A
  distribution that packages Courier itself should leave the file out: the
  updater then only links to the release.
* The file names in `packaging/build.sh` and `asset_name` in `update.rs` must
  match, also with every version already installed. Don't rename them.
* The AppImage carries its own glibc for older systems. `AppRun` uses it only
  when the system's is older, because the graphics drivers come from the system.

## Notifications

`notify.rs` talks to `org.freedesktop.Notifications` itself when the server
offers `inline-reply`, because GNotification has no text field. Other servers
get a GNotification, where Reply opens the chat. The test against a stand-in
server needs a bus of its own:

```
dbus-run-session cargo test -p courier replies_come -- --ignored
```

## Icon

`data/icons/hicolor/scalable/apps/io.github.courier.Courier.svg` is the one
drawing; the interface imports the same file. After a change, render the PNG
used by notifications:

```
rsvg-convert -w 256 -h 256 data/icons/hicolor/scalable/apps/io.github.courier.Courier.svg \
  -o data/icons/hicolor/256x256/apps/io.github.courier.Courier.png
```

The tray uses the one-colour drawing in `hicolor/symbolic`. GNOME and KDE get it
by name and colour it themselves. Other bars get `data/icons/tray.png`, which
Courier fills with a light or dark colour to suit the system's style:

```
rsvg-convert -w 96 -h 96 data/icons/hicolor/symbolic/apps/io.github.courier.Courier-symbolic.svg \
  -o data/icons/tray.png
cargo test -p courier shows_in_the_tray -- --ignored   # shows it for 15 s
```

On Wayland the dock and window switcher find the icon through an installed
desktop entry. `data/install.sh` adds one for this user, `--remove` undoes it.

## Layout

```
crates/courier-ipc   typed IPC contract + validation + TS generation
crates/courier-core  session, stores, sends, call signalling (no GTK)
crates/courier-app   GTK/Adw shell, WebKit host, scheme, bridge, tray, config,
                     call audio and video pipelines, screen capture
frontend/            Vite + TypeScript UI (no runtime deps)
data/                desktop entry, icons and a per-user installer
packaging/           release packages: .deb, .rpm, Arch, AppImage, archive
```
