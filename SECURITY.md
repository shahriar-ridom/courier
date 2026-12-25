# Security

## Threat model

| Asset | Threat | Mitigation | Phase |
| --- | --- | --- | --- |
| Signal identity and session keys (`session.db`) | Theft from disk or backups | SQLCipher, key held in Secret Service, file mode 0600, data dir 0700 | 2 |
| Chat history (`chats.db`) | Same | Same key scheme | 2 |
| Media cache | Same | Cache dir 0700, files 0600, LRU-capped at 1 GiB, Clear in Settings, on tmpfs for a session that is not saved; plaintext at rest (encryption later) | 4 |
| Attachments from others | Content-type confusion; path traversal on save | Served only as image, video or audio types, else octet-stream with `nosniff` and `default-src 'none'`; save names reduced to a basename; unknown types open through the app chooser | 4 |
| UI web process | Script injection from message content | Text rendered with `textContent` only; no `innerHTML` with remote data; strict CSP; `connect-src 'none'` | 1 |
| IPC handler | Hostile page calling Rust | Navigation locked to `courier-app://app`; closed request enum; field-level validation; no generic "invoke" method | 1 |
| Camera and screen | Capture without the user knowing | Capture runs in the shell, never in the page (WebKit media capture stays off). The camera starts only on Camera, on placing a video call, or on answering one. The screen is reachable only through the desktop portal's own picker, per share; the session is closed when sharing stops or the call ends | 5 |
| Links in messages | Phishing, drive-by navigation | Never navigate in-app; open externally through the portal-aware `GtkUriLauncher` after a user click | 3 |
| Logs | PII leakage | No bodies, keys, QR data or phone numbers; JIDs redacted | 1 |
| TLS | MITM | rustls with webpki roots; `danger-*` features forbidden, checked in CI | 2 |
| Updates | Tampered download | HTTPS only; addresses built from the repository baked into the build, never taken from the reply; checked against the release's SHA256SUMS; installed only after the user presses Update, through polkit for packages. See "Updates" | 6 |
| Account | ToS enforcement / ban | Owner decision; use a test number during development | 2 |

## Rules

1. No custom cryptography. Signal, Noise and media crypto come from
   whatsapp-rust/wacore; storage encryption from SQLCipher.
2. WebKit security stays on. No `allow-file-access-from-file-urls`, no
   `allow-universal-access-from-file-urls`, no disabled web security.
   Developer extras only with `COURIER_DEVTOOLS=1` in debug builds.
3. Every IPC request is validated before dispatch: length limits on strings,
   ranges on numbers, ID formats checked.
4. No secrets in `config.toml`.
5. A failed Secret Service lookup never falls back to plaintext silently.

## No Secret Service (decided 2026-11-06)

When no Secret Service provider is available, the user chooses one option. A
passphrase protects the stores (Argon2id, see TD-007). Alternatively the
session is not saved: it lives in `$XDG_RUNTIME_DIR` under a random key held
in memory, and is deleted on quit. There is no plaintext option. If saved data
exists but its key is gone, Courier says so and offers to retry or to delete
the data.

## Updates

The checksum file comes from the same GitHub release as the packages. It
catches broken and incomplete downloads, not a taken-over GitHub account or
repository: whoever can publish a release can ship code to everyone who
presses Update. Releases are not signed with a separate key. Protect the
account with two-factor authentication, and be careful who gets write access.

For AppImages and archives, the new program must start and report the expected
version before it replaces the old one.

## Reporting

Report a vulnerability privately to the maintainer. Do not open a public issue.
