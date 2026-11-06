# Architecture

Courier is a native Linux WhatsApp client. Rust owns all application logic;
WebKitGTK 6 renders an original TypeScript interface. The WhatsApp Web UI is
never loaded.

## Process model

```
┌──────────────────────── courier (UI process) ─────────────────────────┐
│  GTK main thread                         Tokio runtime (worker pool)  │
│  ┌──────────────────────────┐   mpsc    ┌───────────────────────────┐ │
│  │ courier-app              │ ────────▶ │ courier-core              │ │
│  │  Adw window, tray,       │  Command  │  session (whatsapp-rust)  │ │
│  │  notifications, dialogs, │ ◀──────── │  store (sqlx/SQLite)      │ │
│  │  IPC bridge              │   Event   │  media cache, calls       │ │
│  └────────────┬─────────────┘           └───────────────────────────┘ │
└───────────────┼───────────────────────────────────────────────────────┘
                │ WebKit IPC (script message handler / JS function call)
┌───────────────▼─────────── WebKit web process (sandboxed) ────────────┐
│  courier-app://app/  →  Vite-built TypeScript UI (frontend/)          │
└───────────────────────────────────────────────────────────────────────┘
```

* **Core independence.** The Tokio runtime and WhatsApp session live in the UI
  process, outside WebKit. WebKit renders in its own sandboxed web process.
  A page reload or web-process crash (`web-process-terminated`) does not touch
  the session. The shell reloads the page, and the UI rehydrates through
  `state.snapshot`.
* **No GTK in core.** `courier-core` has no GTK dependency. The core can later
  move into a daemon (as oxidezap does) without rewriting it. See
  TECHNICAL_DECISIONS.md TD-003.
* **Main-thread rule.** The GTK thread never awaits network or disk. Commands
  go to core over a channel. Events come back over an `async-channel` drained
  by `glib::spawn_future_local`.

## Crates

| Crate | Owns | Depends on |
| --- | --- | --- |
| `courier-ipc` | Typed IPC envelopes: `Request`, `Response`, `Event`, error codes, validation limits. Exports TypeScript types. | serde |
| `courier-core` | Session lifecycle, storage keys, pairing, sync, sends, receipts, SQLCipher stores. Later: media cache, call orchestration. | whatsapp-rust, sqlx, diesel (hook only), oo7, argon2, tokio, courier-ipc (DTOs) |
| `courier-app` | Binary. GTK/Adw shell, WebKit host, custom URI scheme, IPC bridge, tray, launcher badge, config, logging. | gtk4, libadwaita, webkit6, ksni, courier-ipc, courier-core |
| `frontend/` | TypeScript UI, built by Vite into `frontend/dist`, embedded into the binary at compile time. | vite, typescript (dev only) |

## IPC bridge

* **Transport, JS to Rust.** `window.webkit.messageHandlers.courier.postMessage(json)`
  goes through a handler registered with
  `UserContentManager::register_script_message_handler_with_reply`. Each call
  returns a Promise resolved with a typed `Response`.
* **Transport, Rust to JS.** `WebView::call_async_javascript_function("window.__courier.emit(e)", {e: <json string>})`.
  The payload is passed as a function *argument*, never concatenated into
  source, so event data cannot inject script.
* **Shape.** `{v: 1, id, method, params}`, deserialized into a closed
  `Request` enum (`#[serde(tag = "method", content = "params", deny_unknown_fields)]`).
  Unknown methods, extra fields, oversized strings and out-of-range numbers are
  rejected with typed `IpcError` codes before any handler runs.
* **Origin check.** The handler accepts messages only while the main frame is on
  `courier-app://app`. Navigation anywhere else is denied by policy, so remote
  content can never reach the handler.
* **Types.** Rust is the source of truth. `courier-ipc` generates
  `frontend/src/ipc/generated.ts` (test `export_bindings`). CI fails if the
  file drifts.

## Frontend serving

* Custom scheme `courier-app://` serves embedded `frontend/dist` with an exact
  MIME type, `nosniff`, and this CSP:
  `default-src 'self'; script-src 'self'; style-src 'self'; img-src 'self' data: blob:; font-src 'self'; connect-src 'none'; object-src 'none'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'`.
  Phase 4 adds `courier-media:` to `img-src`/`media-src`.
* Routes are URL fragments (`#settings`). The shell opens a view by loading
  `courier-app://app/#<route>`, with no extra IPC message.
* The scheme is registered as secure and CORS-enabled through `SecurityManager`.
* `courier-media://` *(Phase 4)* streams decrypted media from the local cache.
  It never proxies remote URLs.

## Data locations (XDG)

| Path | Contents |
| --- | --- |
| `$XDG_CONFIG_HOME/courier/config.toml` | Preferences only, no secrets |
| `$XDG_DATA_HOME/courier/session.db` | whatsapp-rust session store (SQLCipher) |
| `$XDG_DATA_HOME/courier/chats.db` | Chat and message index (sqlx, SQLCipher); FTS5 in Phase 3 |
| `$XDG_DATA_HOME/courier/key.salt` | Argon2id salt, only in passphrase mode |
| `$XDG_RUNTIME_DIR/courier/` | Stores of a session that is not saved; deleted on quit |
| `$XDG_CACHE_HOME/courier/media/` | Media cache, evictable |
| `$XDG_DATA_HOME/courier/webkit/` | WebKit storage for our own origin only |
| Secret Service item (`application=io.github.courier.Courier`, `purpose=db-key`) | Database encryption key |

## Event flow example (Phase 2 target)

1. whatsapp-rust emits `Event::Messages(batch)` on a Tokio task.
2. Core writes the messages to `chats.db` in one transaction, then publishes
   `CoreEvent::MessagesAdded { chat_id, ids }`.
3. The app bridge maps that to `ipc::Event::MessagesAdded` and forwards it to
   the page. If the window is unfocused, it also raises a GNotification.
4. The UI fetches the rows it needs through `messages.page`, so large payloads
   never ride on events.
