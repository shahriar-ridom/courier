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
| Links in messages | Phishing, drive-by navigation | Never navigate in-app; open externally through the portal-aware `GtkUriLauncher` after a user click | 3 |
| Logs | PII leakage | No bodies, keys, QR data or phone numbers; JIDs redacted | 1 |
| TLS | MITM | rustls with webpki roots; `danger-*` features forbidden, checked in CI | 2 |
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

## Reporting

Report a vulnerability privately to the maintainer. Do not open a public issue.
