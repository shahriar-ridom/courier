# Technical decisions

Each entry: context, decision, consequences, status. New entries go at the end.

## TD-001 Protocol library: whatsapp-rust 0.7, `simd` disabled

* **Context.** The brief names whatsapp-rust. Its default features enable
  `portable_simd`, which fails on stable (E0554).
* **Decision.** Depend on `whatsapp-rust = { version = "0.7", default-features = false, features = ["sqlite-storage", "tokio-transport", "tokio-runtime", "ureq-client", "tokio-native", "tracing"] }`.
  Add `voip` in Phase 5. Never add `danger-*` or `tracing-pii`.
* **Consequences.** Stable toolchain; some binary-decoding SIMD speedups are lost.
* **Status.** Accepted. Compiled on 2026-11-06.

## TD-002 UI is original TypeScript rendered by WebKitGTK 6

* **Context.** The brief forbids embedding WhatsApp Web.
* **Decision.** Vite + TypeScript, no framework at first: small typed
  components over the DOM. Revisit if component count grows past what plain
  modules handle cleanly.
* **Consequences.** No runtime JS dependencies, so nothing to audit in the
  supply chain at runtime.
* **Status.** Accepted.

## TD-003 Core in the UI process, not a daemon (for now)

* **Context.** The core must survive WebKit reloads and crashes. WebKit already
  isolates rendering in a separate web process. oxidezap uses a daemon plus
  socket.
* **Decision.** Run Tokio in the UI process. Keep `courier-core` GTK-free so it
  can be lifted into a daemon later.
* **Consequences.** Closing the window to the tray keeps the session alive. A
  crash of the GTK process drops the session until relaunch.
* **Status.** Accepted. Revisit in Phase 6 if multi-window or CLI front ends
  are wanted.

## TD-004 App persistence with sqlx; session store stays diesel

* **Context.** The brief requests SQLx. whatsapp-rust's store uses diesel.
* **Decision.** Keep the library's store for protocol state (`session.db`).
  Use sqlx for our own chat index (`chats.db`). Both share
  `libsqlite3-sys 0.37` (verified in Cargo.lock).
* **Consequences.** Two SQL layers. This beats writing and maintaining a
  custom whatsapp-rust storage backend.
* **Status.** Accepted.

## TD-005 Calls: media in Rust, not WebKit WebRTC

* **Context.** whatsapp-rust carries call media over its own relay transport.
  Browser `RTCPeerConnection` cannot speak it.
* **Decision.** Phase 5 audio through GStreamer (PipeWire) to PCM. Video
  H.264 encode/decode in Rust (GStreamer or openh264). The UI only renders call
  controls and video frames handed to it.
* **Status.** Accepted for audio (step A, 2026-11-06): the shell owns the
  GStreamer pipelines and gives the core `async_channel` PCM endpoints
  (`AudioIo`). Echo cancellation uses `webrtcdsp`. Video (step B,
  2026-11-12) follows the same shape with `VideoIo`; see TD-014.

## TD-006 Tray via ksni (StatusNotifierItem), blocking API

* **Context.** Tokio is present anyway, but the tray must not depend on the
  core runtime starting.
* **Decision.** `ksni` 0.3 with `blocking` + `async-io` on its own thread.
  Commands reach GTK over `async-channel`. If no tray host exists, closing the
  window quits.
* **Status.** Accepted. oxidezapd ships the same crate version (REA strings
  observation).

## TD-007 Secrets: Secret Service via `oo7`

* **Decision.** Phase 2: generate a 256-bit random key, store it in the Secret
  Service (`oo7`, which also supports the Flatpak portal), and pass it to
  SQLCipher through whatsapp-rust's `ConnectionInitHook`. If no Secret Service
  exists, refuse to store the session and tell the user. There is no silent
  plaintext fallback.
* **Owner decision (2026-11-06).** Without a Secret Service, the user chooses
  either a passphrase (Argon2id, m=64 MiB, t=3, p=1, 16-byte salt in
  `key.salt`) or a session that is not saved (random key in memory, stores in
  `$XDG_RUNTIME_DIR/courier`, deleted on quit). SQLCipher receives the raw
  key (`x'..'`), so its own PBKDF2 is skipped. Courier refuses to run if
  `PRAGMA cipher_version` is empty.
* **Status.** Accepted. Implemented in `courier-core/src/keys.rs`.

## TD-008 Logging: tracing, PII-free by construction

* **Decision.** `tracing` + `tracing-subscriber` (env filter `COURIER_LOG`).
  Log JIDs only through a redacting `Display` wrapper. Never log message
  bodies, keys or QR payloads. whatsapp-rust's `tracing-pii` stays off.
* **Status.** Accepted.

## TD-009 UI assets embedded at compile time

* **Context.** Serving from disk would put web content in a writable
  location and need path handling.
* **Decision.** `build.rs` turns `frontend/dist` into a static table. The
  scheme handler resolves `courier-app://app/<path>` only by exact table
  lookup, so `..` and foreign hosts cannot match.
* **Consequences.** A UI change needs a rebuild. The binary carries about
  20 KB of UI.
* **Status.** Accepted and verified on screen.

## TD-010 WebKit capabilities off until needed

* **Decision.** WebRTC, media stream, page cache, back-forward gestures and
  `window.open` are disabled. All permission requests are denied. Developer
  extras exist only in debug builds with `COURIER_DEVTOOLS`. The cache model
  is `DocumentViewer`.
* **Consequences.** Phase 4 and 5 must turn on each capability explicitly,
  with a matching SECURITY.md entry.
* **Status.** Accepted.

## TD-011 Ordered event delivery into a single core actor

* **Context.** whatsapp-rust delivers events concurrently by default, so a
  receipt can be handled before the message it refers to is stored.
* **Decision.** Use `EventDelivery::Ordered`. The callback only forwards
  events into an unbounded channel. One actor task applies events and UI
  commands in order. Sends and read receipts run in spawned tasks, so the
  network never blocks the actor.
* **Consequences.** A large history-sync chunk delays command replies until it
  is stored. Acceptable for Phase 2; revisit if syncs grow large.
* **Status.** Accepted.

## TD-012 GStreamer in the shell for audio capture

* **Context.** Voice notes need the microphone. WebKit media capture is off
  (TD-010), and Phase 5 needs a native audio pipeline anyway (TD-005).
* **Decision.** `gstreamer` 0.25 (it matches glib-rs 0.22 with gtk4 0.11) in
  `courier-app`. The pipeline is `pipewiresrc` (falling back to
  `autoaudiosrc`), then `level`, then `opusenc`, then `oggmux`, written to a
  file in `$XDG_RUNTIME_DIR/courier`. The finished file goes to the core as an
  ordinary send.
* **Consequences.** Runtime needs GStreamer base and good plugins, plus the
  PipeWire plugin. Playback of received media stays with WebKit's own
  GStreamer backend.
* **Status.** Accepted.

## TD-013 Attachments are served by reference, never by path

* **Decision.** The page never sees file paths. Picked or dropped files become
  random tokens held by the shell. Attachments are addressed as
  `courier-media://media/<chat>/<id>/...`, validated with the IPC rules. Save
  and Open go through GTK's portal-aware `FileDialog` and `FileLauncher`. A
  sender-chosen file name is reduced to its last path component. Unknown
  types open through the app chooser.
* **Status.** Accepted.

## TD-014 Call video: GStreamer codecs, a native layer under the page

* **Context.** whatsapp-rust moves H.264 access units and never touches
  pixels. WebKit media capture and WebRTC stay off (TD-010), and the page has
  no way to receive a live stream except through IPC as JSON.
* **Decision.**
  * Codecs in the shell with GStreamer, like the audio (TD-012). Encode with
    `x264enc` (fallback `openh264enc`), decode with `avdec_h264` (fallback
    `openh264dec`). Constrained Baseline, 15 frames per second, an IDR every
    2 s, SPS and PPS repeated. The core receives `VideoIo`: a channel of
    access units out and a channel of `VideoFrame` in.
  * Decoded RGBA frames become `GdkMemoryTexture`s in a `GtkPicture` that
    lies under the web view. During a video call the web view's background
    is transparent and the page leaves the call screen unpainted (`html.stage`),
    so the HTML controls sit over the picture. No frame crosses the IPC
    bridge. No new crate and no `gtk4paintablesink` plugin are needed.
  * Screen capture through the xdg-desktop-portal ScreenCast interface, over
    GDBus from `gio` (`screencast.rs`). The portal's picker is the only way
    to a screen; the app receives one PipeWire stream.
  * One video plane per call. "Camera off" sends a black frame instead of
    stopping video, because the library's `stop_video` also stops decoding
    the other side. Changing the source (camera, screen, blank) restarts the
    capture pipeline; the new encoder opens with an IDR.
* **Consequences.** Runtime needs an H.264 encoder and decoder from
  GStreamer (gst-plugins-ugly and gst-libav, or the openh264 plugin), and a
  portal backend with ScreenCast for sharing. Encoding is in software and
  the bitrate is fixed. The corner picture's place (192 x 144, 16 px from
  the top right) is agreed between `call_video::Stage` and `call.css`.
* **Status.** Accepted, verified live on 2026-11-12 for video the other
  side turns on. Video Courier turns on does not decode on the phone
  (ROADMAP, Phase 5 step B); the UI only offers Camera and Share screen on
  the other side's video until that is solved.

## TD-015 Call audio as standard Opus, not MLOW

* **Context.** Once a call carries video, the phone sends MLOW at a low rate
  that whatsapp-rust 0.7.0's decoder drops ("the 1:1 decoder is 16kHz /
  low_rate=0 / 60ms only"): the other side fell silent (live test,
  2026-11-12).
* **Decision.** Calls use the library's encoded audio with
  `AudioFormat::OPUS_16KHZ_60MS`. Without the MLOW capability the phone
  sends Opus. The core turns the shell's PCM frames into Opus and back with
  the library's `WaOpusEncoder`/`WaOpusDecoder`, one thread each way, and
  applies mute itself (the library's mute covers PCM mode only). The shell's
  `AudioIo` is unchanged.
* **Status.** Accepted. Verified live on 2026-11-12: audio both ways on
  voice and video calls.
