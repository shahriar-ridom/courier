# Roadmap

Status key: done · in progress · planned. A phase is done only when its exit
criteria are met with real behaviour, not mocks.

## Phase 0: Investigation (done 2026-11-06)

Repository assessment, dependency compatibility, protocol and calling
feasibility, security assessment. See PROTOCOL_COMPATIBILITY.md,
ARCHITECTURE.md, TECHNICAL_DECISIONS.md, SECURITY.md.

## Phase 1: Desktop foundation (done 2026-11-06)

* Cargo workspace: `courier-ipc`, `courier-app`.
* Adw application: single instance, window state, shortcuts, about,
  preferences, light/dark.
* WebKitGTK 6 host on `courier-app://` with CSP and navigation lock.
* Typed IPC bridge with validation; TypeScript bindings generated from Rust.
* Vite + TypeScript frontend skeleton with the design system.
* tracing logging, TOML config, tray, autostart.
* Exit: `cargo test`, `cargo clippy -D warnings` and `npm run build` pass. The
  app launches. IPC round-trip and event push both work. A web-process crash
  recovers without restarting the app.
* Verified on 2026-11-06 (Hyprland, Wayland, GTK 4.24.1, libadwaita 1.10.0,
  WebKitGTK 2.54.1):
  * IPC `settings.get` and `app.info` round-trip.
  * The `theme.changed` event applies dark mode, high contrast and the desktop's accent color.
  * The Settings view opens through the `app.preferences` action.
  * The tray was detected.
  * A SIGKILL of the sandboxed web process gives a reload within about 140 ms
    and a toast; the app process survives.
* Verified on 2026-11-06 in a private D-Bus session with no tray host and
  isolated XDG directories (same stack):
  * The light theme renders correctly on screen in both views.
  * Live switches between Light, Dark and System update the page and the
    header bar.
  * The Start-at-login switch writes the autostart entry
    (`Exec="<exe>" --background`) and removes it again.
  * With no tray, the background switch is disabled, its copy explains why,
    and closing the window quits the app within 1 s.
* Fixed during that pass:
  * Forced Dark on a light system left a light header bar with white text.
    GTK's `prefers-color-scheme` ignores the AdwStyleManager scheme, so the
    chrome now keys off a `dark` window class.
  * Every settings change rebuilt the view and dropped keyboard focus to
    `<body>`. Focus is now restored through `data-focus-key`.
  * The Appearance control is now a single tab stop with arrow keys (ARIA
    radio group).
  * A second toast no longer inherits the first toast's hide timer.
* Not yet verified: autostart against a real login, and a session with a
  real StatusNotifier host other than the original Hyprland test.

## Phase 2: Messaging foundation (done 2026-11-06)

* `courier-core`: Tokio runtime, whatsapp-rust client, QR and pairing code.
* SQLCipher session store with Secret Service key (TD-007).
* Reconnect/backoff, logout, ban and outdated-client handling surfaced to UI.
* `chats.db` (sqlx migrations): chats, messages, receipts. History sync ingest.
* Send and receive text end to end.
* Unread count to the tray and the launcher badge (Unity LauncherEntry D-Bus).
* Exit: pair a test account, survive restart without re-pairing, send and
  receive with receipts. Results recorded in the PROTOCOL_COMPATIBILITY.md
  verification log.
* Done and verified offline:
  * `courier-core` crate: an actor on its own Tokio thread. It owns storage
    resolution, both stores, the bot, history and live ingest, receipts,
    send, mark-read, logout and relink.
  * Both databases are SQLCipher (`bundled-sqlcipher`) with a raw 256-bit key.
    Tests prove that the file header and bodies are not plaintext and that a
    wrong key is rejected.
  * Key sources (TD-007): Secret Service, an opt-in Argon2id passphrase, or
    an ephemeral session in `$XDG_RUNTIME_DIR`.
  * IPC protocol v2: session, chats and messages requests and events. Core
    requests are answered asynchronously by the bridge.
  * UI: storage choice, unlock, pairing (QR in the stamp, phone-number code),
    connecting, ban, outdated and failure screens; the chat list with search;
    the conversation with paging, day breaks, ticks and the composer; the
    Account group in Settings with Unlink.
  * Unread total goes to the tray (tooltip, `NeedsAttention`) and the launcher
    badge (`com.canonical.Unity.LauncherEntry`).
* Verified live on 2026-11-06 (private D-Bus session, no keyring):
  * Passphrase setup, then a pairing QR fetched from WhatsApp and rendered.
  * After a restart, the app is Locked. A wrong passphrase is refused; the
    right one unlocks and reaches pairing.
  * Store files are mode 0600 and the data directory is 0700.
* Exit test, 2026-11-06, on the owner's spare number (KWallet running but not
  serving `org.freedesktop.secrets`, so passphrase storage was used):
  * QR pairing took the app online in about 3 s. History sync stored 2 chats
    and 8 messages.
  * After a full quit and relaunch, a passphrase unlock took the app online
    in 1 s, with no new QR.
  * Sending, receiving, the ✓ / ✓✓ / read ticks, and the unread count in the
    tray and the launcher all worked (confirmed by the owner).
* Found in the exit test, then fixed: saved contact names were missing; only
  push names and numbers showed. `ContactUpdate` (app-state sync) is now
  stored as `contacts.full_name` for the event JID and its PN and LID aliases.
  An already-linked session gets names only after Unlink and a new link,
  because app state is fetched once. Not yet re-verified live.

## Phase 3: Messaging experience (done 2026-11-06)

Verified live by the owner on 2026-11-06. Reactions, replies, deletes, mark
as read, typing, chat menus and search worked. After the test, the typing
state became an animated three-dot bubble at the end of the conversation,
which honours reduced motion. Names, pins and archives from app state need a
re-link on sessions that were linked before Phase 3; that path is not yet
re-verified.

Sidebar, chat view, composer, replies, reactions, edit, delete, forward,
typing indicators, archive/pin/mute, contacts, FTS5 search, notification
actions (reply, mark read).

Added after the Phase 2 exit test:

* Profile photos: `Contacts::get_profile_picture`, cached, served through
  `courier-media://` (shared with Phase 4).
* Merge one person's chats when they appear under a phone-number JID and a
  LID (history sync `phoneNumberToLidMappings`, `ContactAction.lid_jid`).
* Group subjects for groups that are missing from history sync.

## Phase 4: Media (done 2026-11-06)

Live test by the owner on 2026-11-06: photos, an MP3, a voice note and files
were sent and received. A 26 MB FLAC sent as an audio message never arrived.
Phones play only Opus, MP3, AAC/M4A and AMR inline, and drop inline media
over 16 MB. Fix: `effective_kind` sends anything else as a document, and the
tray says so beforehand. The fix has unit tests but no live re-test yet.

* Receive: images (thumbnail first, then the full picture), stickers, video
  (download on request, then inline playback), audio and voice notes, and
  documents (Open, Save as).
* Send: the native file chooser or a drop onto the window, a tray with
  caption, and "send pictures and videos as files". Image dimensions and
  thumbnails come from gdk-pixbuf off the main thread. Files are limited to
  100 MB for now.
* Voice notes: GStreamer `pipewiresrc` to Opus in Ogg, with a level meter, a
  15-minute cap, cancel, and send as a voice note (`ptt`).
* Cache: `$XDG_CACHE_HOME/courier/media` (tmpfs for a session that is not
  saved). Least recently used files go when it passes 1 GiB, down to 80 %.
  Settings shows the cache size and offers Clear.
* `courier-media://media/<chat>/<id>/thumb|file` is served through the core,
  which downloads on demand. Only image, video and audio types are served as
  themselves; everything else is `application/octet-stream`. The CSP gains
  `media-src courier-media:`.

Image, video, document, audio and voice note send/receive. Thumbnails. Media
cache with eviction. `courier-media://` scheme. Downloads to XDG folder through
the native file chooser.

## Phase 5: Calling (step A verified 2026-11-06; step B verified with limits 2026-11-12)

Step A live test with the owner's spare number, 2026-11-06. Three problems
were found and fixed:
1. Placing a call blocked the core actor. Setup now runs in a task with a
   30 s timeout.
2. Stopping GStreamer pipelines on the GTK thread froze the window. Stops now
   happen on a worker thread.
3. An idle `pipewiresink` blocked the microphone's `pipewiresrc`. Playout now
   uses `pulsesink`.
After the fixes the owner reports that calls work in both directions. The log
shows about 83 microphone frames per 5 s with none dropped (60 ms frames)
and steady playout over a call of more than three minutes.

Step A, voice calls:
* whatsapp-rust `voip` feature (MLOW/PCM with libopus). One-to-one voice
  calls in and out. Ringing, with an urgent notification carrying Answer and
  Decline. A 60 s answer timeout, busy-decline of a second call, and
  "answered elsewhere".
* Audio: PipeWire capture, then WebRTC echo cancellation, noise suppression
  and gain control (`webrtcdsp`/`webrtcechoprobe`), then 16 kHz frames of 960
  samples into the engine. Playout goes through the echo probe. Standard Opus
  that the peer sends through the escape path is decoded and played.
* Call screen with mute and hang-up, collapsible to a bar while chatting. A
  call button in one-to-one chats. Calls history view with call-back.
  Microphone and speaker choice in Settings. Suspend and idle are inhibited
  during a call. Ringtones come from the freedesktop sound theme.
* Video offers ring as voice; the caller sees an audio answer. Group call
  invitations are recorded as missed.

StepStep B, video calls and screen share. Built and tested live on 2026-11-12
with two Android phones (WhatsApp 2.26.43.76). One limit remains, below.

* Video calls in and out. A video offer from the phone rings as a video call
  and is answered with video. A video call from Courier goes out as a voice
  call and asks to switch to video when answered (see the limits). Either
  side can ask to switch a voice call to video; the phone's request shows
  as "wants to switch to video" with Switch and Not now.
* Media: GStreamer in the shell (TD-014). H.264 Constrained Baseline, 15
  frames per second, an IDR every 2 s with SPS and PPS repeated, and an IDR
  at once (at most one a second) when the other side reports picture loss.
  Camera 640x480 at 600 kbit/s; screen 1280x720 at 1200 kbit/s.
* Picture: a native GTK layer under the web view, which is transparent
  during a video call. The other side's picture fills the window, turned by
  the orientation it reports; this side's sits top right.
* Screen share: xdg-desktop-portal ScreenCast; the desktop's own picker. In
  a one-to-one call the screen replaces the camera picture.
* No camera: this side sends a black frame, because the library cannot
  receive video without sending.
* Call audio is now standard Opus for every call, not MLOW (see below).
* Verified live on 2026-11-12:
  * Video call from the phone, answered in Courier: both pictures, audio
    both ways, and screen share shown on the phone.
  * The phone switching a voice call to video, accepted in Courier: same.
  * Video call from Courier: it rings (as voice), switches to video, and
    Courier shows the phone's picture with audio both ways.
* Fixed during the live test:
  1. Answering a video call crashed the app (segfault in the library's
     engine setup): a stack overflow. The core threads now get 16 MiB.
  2. The phone's picture was upside down: its orientation (1 when upright)
     means a quarter turn left, not right. Our own picture is sent turned
     half a turn, because phones showed it upside down.
  3. The library's video offer never rang the phone (it was delivered). Video
     calls from Courier go out as voice and switch once answered.
  4. No sound from the phone once video was on: the phone then sends MLOW at
     a low rate the library cannot decode. Calls now carry standard Opus
     (`AudioFormat::OPUS_16KHZ_60MS`), converted in the core with the
     library's libopus wrappers; mute moved into the core with it.
  5. Keyframe requests did not reach the encoder (wrong pad), so the phone's
     picture of us stalled up to 2 s after each loss.
* **Limit: video that Courier turns on is not shown on the phone.** When
  Courier asks to switch to video (a video call from Courier, or Camera or
  Share screen during a voice call), the phone receives and authenticates
  our video packets but decodes none and asks for a keyframe about twice a
  second for the whole call. Video the phone turns on works both ways. Not
  the cause, tested by patching the library: the relay in the server's ack
  (same allocation), or the SRTP rollover counter (0 or 1, end to end or
  hop by hop). The phone's own request carries a large `<voip_settings>`
  blob that whatsapp-rust does not send; that difference is unexplored.
  Until it is solved, Camera and Share screen are enabled only on video the
  other side turned on, the call screen says so, and a video call from
  Courier shows "They can't see your video".
* Still unverified: a real camera (this machine has none), picture
  orientation with the phone sideways, and behaviour on a poor network
  (the phone's picture paused for a few seconds at times).

eamer/PipeWire audio to PCM (`call_pcm`/`accept_pcm`), incoming call
notification, call controls, device selection, H.264 video, call history.
Screen share through the xdg-desktop-portal ScreenCast. Each item stays
"unverified" until tested live.

Not in step B: group calls, camera choice in Settings (the first camera is
used), bitrate adaptation, and telling the other side that the picture is a
screen.

## Phase 6: Production polish

Baseline (2026-11-06, release build, idle on the onboarding view):
* Binary size: 3.2 MB stripped.
* Memory: 304.5 MiB total PSS. That splits into courier 124.1 MiB,
  WebKitWebProcess 144.9 MiB, WebKitNetworkProcess 34.2 MiB, and about 1 MiB
  for the sandbox helpers.
* Most of this is the GTK/WebKit/GL baseline. Measure the effect of
  `HardwareAccelerationPolicy::Never` and of a shared web process before
  setting a target.

Profiling (heap, idle CPU), security review, fuzzing IPC decode, crash
recovery, Flatpak manifest plus `.desktop`/metainfo, documentation.
