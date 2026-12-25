# Protocol compatibility report

Library under evaluation: **whatsapp-rust 0.7.0** (crates.io), source
`github.com/jlucaso1/whatsapp-rust` (redirects to `oxidezap/whatsapp-rust`),
inspected at commit `70c0d712ff07bab7914e17625af4e9e141c9c14c` (2026-11-05).
Report date: 2026-11-06.

## How to read this report

Every row states the evidence it rests on. Nothing here has been run against a
real WhatsApp account yet, so no feature was "Supported and verified" at first.
That classification is only granted after a Phase 2 live test on a dedicated
test account, recorded in the "Verification log" below.

| Evidence tag | Meaning |
| --- | --- |
| `SRC` | Public API or event type observed in library source at the commit above. |
| `DOC` | Claim made in the library README or `agent_docs/`. Not independently checked. |
| `EXT` | Claim made by a third-party client (oxidezap/client README). Not independently checked. |
| `BUILD` | Compiled in this repository's dependency graph on stable rustc 1.99.0. |
| `REA` | Observed through REA tooling; Evidence ID given. |

Status vocabulary (from the project brief): Supported and verified · Partially
supported · Requires additional implementation · Unsupported · Unknown.
Where only static evidence exists, the status is written as
**"API present, unverified"**. It is a sub-case of Unknown at runtime, but it
is far stronger than having no evidence.

## Build feasibility

| Finding | Evidence |
| --- | --- |
| Default features fail on stable: `wacore-binary` enables `#![feature(portable_simd)]` under the `simd` feature (E0554). | `BUILD` |
| With `default-features = false` and `sqlite-storage, tokio-transport, tokio-runtime, ureq-client, tokio-native, tracing`, the library compiles on stable 1.99.0 together with gtk4 0.11, libadwaita 0.9, webkit6 0.6 and sqlx 0.9. | `BUILD` |
| sqlx 0.9 and the library's diesel-based store resolve to one shared `libsqlite3-sys 0.37.0`. There is no `links` conflict. | `BUILD` (Cargo.lock) |
| Upstream pins `nightly-2026-06-16` for its own CI; the supported MSRV for published crates is 1.95.0. | `SRC` rust-toolchain.toml, `DOC` agent_docs/support.md |
| Upstream qualifies only `x86_64-unknown-linux-gnu`, with synthetic tests. "Account/server compatibility is separate." | `DOC` agent_docs/support.md |
| Features `danger-skip-tls-verify` and `danger-skip-cert-chain-verify` exist. **This project must never enable them**; a CI check enforces it. | `SRC` Cargo.toml |

## Feature matrix

| Feature | Status | Evidence |
| --- | --- | --- |
| QR pairing | Supported and verified (2026-11-06) | `SRC` events `PairingQrCode`, `PairSuccess`, `PairError`, `PairingQrCodesExhausted` |
| Pairing code (phone number) | API present, unverified | `SRC` events `PairingCode`, `PairingCodeRefresh`, `PairingCodeError` |
| Multi-device (linked device) | API present, unverified | `SRC` `DeviceListUpdate`, `QrScannedWithoutMultidevice`; library is a linked-device client by design |
| Session persistence | Supported and verified (2026-11-06) | `SRC` `whatsapp-rust-sqlite-storage` (diesel + SQLite) |
| Session store encryption | Supported and verified (2026-11-06): SQLCipher via `ConnectionInitHook`, raw key | `SRC` `ConnectionInitHook` documented for SQLCipher `PRAGMA key`; needs `libsqlite3-sys/bundled-sqlcipher` and a key from Secret Service |
| End-to-end encryption (Signal) | API present, unverified | `SRC` `wacore/libsignal`, `UndecryptableMessage`, `EncDecryptFailed`, `IdentityChange` |
| History / message sync | Supported and verified (2026-11-06, small account) | `SRC` `HistorySync`, `OfflineSyncPreview`, `OfflineSyncCompleted`, `OfflineSyncInterrupted` |
| Send / receive text | Supported and verified (2026-11-06) | `SRC` `send`, event `Messages(MessageBatch)` |
| Delivery and read receipts | Supported and verified (2026-11-06) | `SRC` event `Receipt`, `mark_as_read`, `mark_message_read`, `mark_chat_as_read` |
| Replies (quoted) | API present, unverified | `DOC`; reply context is a protobuf field on send. Exact builder API to be confirmed in Phase 3 |
| Reactions | API present, unverified | `SRC` `send_reaction` |
| Edit message | API present, unverified | `SRC` `edit_message` |
| Delete for everyone / for me | API present, unverified | `SRC` `revoke_message`, `delete_message_for_me` |
| Forwarding | API present, unverified | `SRC` `forward_message` (sync builder) |
| Typing indicators | API present, unverified | `SRC` `send_composing`, `send_paused`, `send_recording`, event `ChatPresence` |
| Presence | API present, unverified | `SRC` event `Presence` |
| Archive / pin / mute / star | API present, unverified | `SRC` `archive_chat`, `pin_chat`, `mute_chat`, `star_message` + matching app-state events |
| Groups | API present, unverified | `SRC` `features/groups.rs`, event `GroupUpdate` |
| Contacts | API present, unverified | `SRC` `features/contacts.rs`, `save_contact`, `ContactUpdated` |
| Media upload | API present, unverified | `SRC` `upload`, `upload_stream` |
| Media download | API present, unverified | `SRC` `download`, `download_to_writer`, `media_reupload.rs` |
| Thumbnails | Requires additional implementation | Library carries the bytes; generation and decoding are the app's job (GStreamer / gdk-pixbuf) |
| Message search | Requires additional implementation | Not a protocol feature; local FTS5 index over our own store |
| Reconnection / network failure | API present, unverified | `SRC` `keepalive`, events `Connected`, `Disconnected`, `StreamError`, `ConnectFailure`, `StreamReplaced` |
| Logout / ban signals | API present, unverified | `SRC` `LoggedOut`, `TemporaryBan`, `ClientOutdated` |

## Calling feasibility

| Item | Status | Evidence |
| --- | --- | --- |
| 1:1 voice call signalling | Supported and verified (2026-11-06) | `SRC` `src/voip`, events `IncomingCall`, `MissedCall`, `CallEndedElsewhere` |
| Audio media path | Supported and verified (2026-11-06): PCM frames over MLOW, peer Opus escape decoded | `SRC` `call_pcm`, `accept_pcm`; feature `voip` = `voip-mlow` + `voip-libopus`. The app supplies and consumes PCM |
| 1:1 video | Verified 2026-11-12 for video the phone turns on. Video Courier turns on is not decoded by the phone | `SRC` `start_video`, `accept_video`, `stop_video`. `DOC`: "Video takes application-supplied H.264 frames". Encoder and decoder are ours |
| Group calls | Unknown | `DOC` claims support; `EXT` oxidezap: "Group calls … drawn but disabled" |
| Screen sharing | Verified 2026-11-12 for 1:1 as a source swap, on video the phone turned on. `SRC`: `start_screen_share` requires a group call | `SRC` `start_screen_share`, `stop_screen_share`. Capture on Wayland needs xdg-desktop-portal ScreenCast via PipeWire |
| Call history | API present, unverified | `SRC` `features/call_log.rs`, events `CallLogSync`, `CallLogHistory` |
| Browser WebRTC in WebKit | **Not applicable** | The library runs its own relay transport (`webrtc-dtls`, `webrtc-sctp`, UDP relay dialer) in Rust. WebKit's `RTCPeerConnection` cannot speak it. Call media therefore stays in Rust; the frontend only shows call UI |
| A shipping client doing calls | `EXT` + `REA` | oxidezap claims 1:1 voice and video work. REA plus strings on `oxidezapd` (sha256 `f8b9ff83…e866a`, Evidence `ev_0a0f0fd3…`) found `cpal-0.18.2`, `opus-0.4.0`, `openh264-0.9.9` and only `libasound.so.2` linked. No cargo-auditable metadata, so string hits are observations, not provenance |

Calling conclusion: feasible in principle, with the media pipeline written in
Rust. Proposed path: GStreamer `pipewiresrc`/`pipewiresink` to PCM for audio,
and GStreamer or openh264 for H.264. Audio-device selection maps to PipeWire
node selection. This is Phase 5 work and stays "unverified" until tested live.

## Alternatives considered

| Option | Verdict |
| --- | --- |
| `wa-rs` 0.2 (fork with stable-Rust support) | Not needed: upstream already builds on stable with `simd` off. Smaller community, lags upstream |
| whatsmeow (Go) through FFI | Mature, but adds a Go runtime and cgo boundary. Rejected unless whatsapp-rust proves unworkable |
| Baileys (Node) sidecar | Adds Node at runtime and a second process for no gain over a native Rust library |
| Custom protocol implementation | Rejected. It duplicates audited work, and the brief forbids custom cryptography |
| Embedding WhatsApp Web | Excluded by the brief. REA probe (Evidence `ev_f3148f8c…`) confirmed the login page structure. Not pursued |

## Terms-of-service risk (requires owner decision)

The library's own disclaimer: *"This is an unofficial client, not affiliated
with WhatsApp or Meta. Using it may violate Meta's Terms of Service and could
result in account suspension."* Connecting a real account is a decision for the
project owner. Recommendation: do all Phase 2 development against a secondary
test number.

## Verification log

| Date | Feature | Account type | Result |
| --- | --- | --- | --- |
| 2026-11-06 | QR pairing: code issued by WhatsApp and rendered | none linked | Works. Fresh codes arrive about every 20 s |
| 2026-11-06 | QR pairing, link and first login | owner's spare number | Supported and verified. Online about 3 s after the scan |
| 2026-11-06 | Session persistence across restart | owner's spare number | Supported and verified. A passphrase-unlocked SQLCipher store reconnected with no new QR |
| 2026-11-06 | History sync | owner's spare number | Supported and verified. 2 chats and 8 messages; `progress=100` reached |
| 2026-11-06 | Send and receive text | owner's spare number | Supported and verified |
| 2026-11-06 | Delivery and read receipts | owner's spare number | Supported and verified. Ticks moved from sent to delivered to read |
| 2026-11-06 | Contact names (app state `ContactAction`) | owner's spare number | Events were ignored in the first build. Handling added; re-verification pending |
| 2026-11-06 | Media send: JPEG, MP3, voice note (Opus/Ogg `ptt`), files | owner's spare number | Supported and verified |
| 2026-11-06 | Media send: 26 MB FLAC as `AudioMessage` | owner's spare number | Not delivered. Such files are now sent as documents |
| 2026-11-06 | 1:1 voice call, outgoing and incoming (MLOW/PCM, relay) | owner's spare number | Supported and verified. About 0.1 s from offer to relay; two-way audio with echo cancellation |
| 2026-11-12 | 1:1 video call from the phone, answered in Courier | owner's spare number | Supported and verified, both pictures and screen share. Crash on answer fixed (stack size) |
| 2026-11-12 | 1:1 video offer from Courier (`.video()` builder) | owner's spare number | Delivered (receipt) but never rings. Placed as voice, then switched |
| 2026-11-12 | Switch to video started by Courier (`start_video`) | owner's spare number | Phone accepts and sends its video; our video is received but never decoded |
| 2026-11-12 | Call audio with video on, MLOW/PCM | owner's spare number | Phone sends low-rate MLOW the library drops: silence. Standard Opus works both ways |
| 2026-11-06 | QR pairing: link and reconnect (earlier UI test) | unconfirmed (QR scanned during a UI test) | `PairSuccess` and history-sync events arrived. On the next launch the server answered `LoggedOut`. Likely cause: the test closed the app about 6 s after pairing, before the first login finished. Retest pending |
