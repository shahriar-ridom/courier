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
| `COURIER_LOG` | tracing filter, default `courier=info,warn`. Example: `COURIER_LOG=courier=debug` |
| `COURIER_DEVTOOLS=1` | Enables the WebKit inspector (debug builds only) |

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

## Gotchas found so far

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
* `URISchemeResponse::set_http_headers` replaces all headers, including the
  type set by `set_content_type`. Repeat `Content-Type` in the header map, or
  `nosniff` makes WebKit drop the stylesheet silently.
* whatsapp-rust default features need nightly (`simd`). Always use
  `default-features = false` (TD-001).

## Layout

```
crates/courier-ipc   typed IPC contract + validation + TS generation
crates/courier-app   GTK/Adw shell, WebKit host, scheme, bridge, tray, config
frontend/            Vite + TypeScript UI (no runtime deps)
data/                desktop entry and icons
```
