// Generated from crates/courier-ipc by `COURIER_BLESS=1 cargo test -p courier-ipc`.
// Do not edit by hand.

export const PROTOCOL_VERSION = 2;

export type ColorScheme = "system" | "light" | "dark";

export type Settings = { run_in_background: boolean, start_at_login: boolean, message_previews: boolean, color_scheme: ColorScheme, zoom: number, spell_check: boolean, 
/**
 * False when no tray host was found; `run_in_background` then has no effect.
 */
tray_available: boolean, };

export type SettingsPatch = { run_in_background?: boolean, start_at_login?: boolean, message_previews?: boolean, color_scheme?: ColorScheme, zoom?: number, spell_check?: boolean, };

export type AppInfo = { version: string, gtk: string, adwaita: string, webkit: string, protocol: number, };

export type Request = { "method": "app.info" } | { "method": "settings.get" } | { "method": "settings.update", "params": SettingsPatch } | { "method": "link.open", "params": { url: string, } } | { "method": "session.get" } | { "method": "session.create_passphrase", "params": { passphrase: string, } } | { "method": "session.unlock", "params": { passphrase: string, } } | { "method": "session.use_ephemeral" } | { "method": "session.pair_with_phone", "params": { phone: string, } } | { "method": "session.retry" } | { "method": "session.logout" } | { "method": "session.reset" } | { "method": "chats.list" } | { "method": "chats.mark_read", "params": { chat: string, } } | { "method": "messages.list", "params": { chat: string, before?: number, limit: number, } } | { "method": "messages.send_text", "params": { chat: string, text: string, } };

export type RequestEnvelope = { v: number, id: number, } & ({ "method": "app.info" } | { "method": "settings.get" } | { "method": "settings.update", "params": SettingsPatch } | { "method": "link.open", "params": { url: string, } } | { "method": "session.get" } | { "method": "session.create_passphrase", "params": { passphrase: string, } } | { "method": "session.unlock", "params": { passphrase: string, } } | { "method": "session.use_ephemeral" } | { "method": "session.pair_with_phone", "params": { phone: string, } } | { "method": "session.retry" } | { "method": "session.logout" } | { "method": "session.reset" } | { "method": "chats.list" } | { "method": "chats.mark_read", "params": { chat: string, } } | { "method": "messages.list", "params": { chat: string, before?: number, limit: number, } } | { "method": "messages.send_text", "params": { chat: string, text: string, } });

export type Response = { "kind": "app.info", "data": AppInfo } | { "kind": "settings", "data": Settings } | { "kind": "done" } | { "kind": "session", "data": SessionState } | { "kind": "chats", "data": Array<ChatSummary> } | { "kind": "messages", "data": Array<ChatMessage> } | { "kind": "message", "data": ChatMessage };

export type ResponseEnvelope = { v: number, id: number, ok?: Response, error?: IpcError, };

export type Event = { "event": "theme.changed", "data": { dark: boolean, high_contrast: boolean, } } | { "event": "settings.changed", "data": Settings } | { "event": "window.focus", "data": { focused: boolean, } } | { "event": "session.changed", "data": SessionState } | { "event": "chats.updated", "data": { chats: Array<ChatSummary>, } } | { "event": "chats.reset" } | { "event": "messages.added", "data": { messages: Array<ChatMessage>, } } | { "event": "messages.status", "data": { chat: string, ids: Array<string>, status: MessageStatus, } };

export type EventEnvelope = { v: number, } & ({ "event": "theme.changed", "data": { dark: boolean, high_contrast: boolean, } } | { "event": "settings.changed", "data": Settings } | { "event": "window.focus", "data": { focused: boolean, } } | { "event": "session.changed", "data": SessionState } | { "event": "chats.updated", "data": { chats: Array<ChatSummary>, } } | { "event": "chats.reset" } | { "event": "messages.added", "data": { messages: Array<ChatMessage>, } } | { "event": "messages.status", "data": { chat: string, ids: Array<string>, status: MessageStatus, } });

export type ErrorCode = "malformed" | "version_mismatch" | "invalid_argument" | "too_large" | "forbidden" | "not_ready" | "failed" | "internal";

export type IpcError = { code: ErrorCode, 
/**
 * Safe to show; never contains internal paths or user data.
 */
message: string, };

export type Storage = "keyring" | "passphrase" | "ephemeral";

export type QrCode = { size: number, modules: string, 
/**
 * Seconds until the phone stops accepting this code.
 */
expires_in: number, };

export type SessionState = { "state": "starting" } | { "state": "needs_storage" } | { "state": "locked", error?: string, } | { "state": "key_unavailable", keyring_reachable: boolean, } | { "state": "pairing", storage: Storage, qr?: QrCode, phone_code?: string, error?: string, } | { "state": "connecting", storage: Storage, syncing: boolean, } | { "state": "online", storage: Storage, syncing: boolean, } | { "state": "offline", storage: Storage, retrying: boolean, reason: string, } | { "state": "banned", reason: string, expires_in?: number, } | { "state": "outdated" } | { "state": "failed", message: string, };

export type ChatSummary = { 
/**
 * The chat JID, e.g. `15551234567@s.whatsapp.net` or `...@g.us`.
 */
id: string, name: string, is_group: boolean, 
/**
 * Unix seconds of the newest message, 0 if none is stored.
 */
last_ts: number, last_preview?: string, last_from_me: boolean, unread: number, };

export type MessageKind = "text" | "image" | "video" | "audio" | "document" | "sticker" | "location" | "contact" | "poll";

export type MessageStatus = "none" | "sent" | "delivered" | "read";

export type ChatMessage = { chat: string, id: string, sender: string, sender_name?: string, from_me: boolean, 
/**
 * Unix seconds.
 */
ts: number, kind: MessageKind, 
/**
 * Body for text; caption or file name for media.
 */
text?: string, status: MessageStatus, };

