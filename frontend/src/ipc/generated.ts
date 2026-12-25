// Generated from crates/courier-ipc by `COURIER_BLESS=1 cargo test -p courier-ipc`.
// Do not edit by hand.

export const PROTOCOL_VERSION = 6;

export type ColorScheme = "system" | "light" | "dark";

export type Settings = { run_in_background: boolean, start_at_login: boolean, message_previews: boolean, color_scheme: ColorScheme, zoom: number, spell_check: boolean, 
/**
 * Look for a newer release in the background.
 */
check_updates: boolean, 
/**
 * False when no tray host was found; `run_in_background` then has no effect.
 */
tray_available: boolean, };

export type SettingsPatch = { run_in_background?: boolean, start_at_login?: boolean, message_previews?: boolean, color_scheme?: ColorScheme, zoom?: number, spell_check?: boolean, check_updates?: boolean, };

export type AppInfo = { version: string, gtk: string, adwaita: string, webkit: string, protocol: number, };

export type Request = { "method": "app.info" } | { "method": "settings.get" } | { "method": "settings.update", "params": SettingsPatch } | { "method": "link.open", "params": { url: string, } } | { "method": "session.get" } | { "method": "session.create_passphrase", "params": { passphrase: string, } } | { "method": "session.unlock", "params": { passphrase: string, } } | { "method": "session.use_ephemeral" } | { "method": "session.pair_with_phone", "params": { phone: string, } } | { "method": "session.retry" } | { "method": "session.logout" } | { "method": "session.reset" } | { "method": "chats.list" } | { "method": "chats.mark_read", "params": { chat: string, } } | { "method": "messages.list", "params": { chat: string, before?: number, limit: number, } } | { "method": "messages.send_text", "params": { chat: string, text: string, reply_to?: string, } } | { "method": "messages.react", "params": { chat: string, id: string, emoji: string, } } | { "method": "messages.edit", "params": { chat: string, id: string, text: string, } } | { "method": "messages.delete", "params": { chat: string, id: string, for_everyone: boolean, } } | { "method": "messages.forward", "params": { chat: string, id: string, to: Array<string>, } } | { "method": "chats.set_typing", "params": { chat: string, composing: boolean, } } | { "method": "chats.update", "params": ChatPatch } | { "method": "search.messages", "params": { query: string, limit: number, } } | { "method": "contacts.list" } | { "method": "media.download", "params": { chat: string, id: string, } } | { "method": "media.save", "params": { chat: string, id: string, } } | { "method": "media.open", "params": { chat: string, id: string, } } | { "method": "media.pick" } | { "method": "media.paste" } | { "method": "media.discard", "params": { tokens: Array<string>, } } | { "method": "media.send", "params": { chat: string, token: string, caption?: string, 
/**
 * Send pictures and videos as files, uncompressed.
 */
as_document: boolean, } } | { "method": "media.cache_info" } | { "method": "media.clear_cache" } | { "method": "voice.start", "params": { chat: string, } } | { "method": "voice.stop", "params": { cancel: boolean, } } | { "method": "call.get" } | { "method": "call.start", "params": { chat: string, video: boolean, } } | { "method": "call.accept" } | { "method": "call.decline" } | { "method": "call.hangup" } | { "method": "call.mute", "params": { muted: boolean, } } | { "method": "call.video", "params": { source: VideoSource, } } | { "method": "call.video_answer", "params": { accept: boolean, } } | { "method": "calls.list", "params": { limit: number, } } | { "method": "audio.devices" } | { "method": "audio.select", "params": { input?: string, output?: string, } } | { "method": "update.get" } | { "method": "update.check" } | { "method": "update.install" } | { "method": "update.restart" };

export type RequestEnvelope = { v: number, id: number, } & ({ "method": "app.info" } | { "method": "settings.get" } | { "method": "settings.update", "params": SettingsPatch } | { "method": "link.open", "params": { url: string, } } | { "method": "session.get" } | { "method": "session.create_passphrase", "params": { passphrase: string, } } | { "method": "session.unlock", "params": { passphrase: string, } } | { "method": "session.use_ephemeral" } | { "method": "session.pair_with_phone", "params": { phone: string, } } | { "method": "session.retry" } | { "method": "session.logout" } | { "method": "session.reset" } | { "method": "chats.list" } | { "method": "chats.mark_read", "params": { chat: string, } } | { "method": "messages.list", "params": { chat: string, before?: number, limit: number, } } | { "method": "messages.send_text", "params": { chat: string, text: string, reply_to?: string, } } | { "method": "messages.react", "params": { chat: string, id: string, emoji: string, } } | { "method": "messages.edit", "params": { chat: string, id: string, text: string, } } | { "method": "messages.delete", "params": { chat: string, id: string, for_everyone: boolean, } } | { "method": "messages.forward", "params": { chat: string, id: string, to: Array<string>, } } | { "method": "chats.set_typing", "params": { chat: string, composing: boolean, } } | { "method": "chats.update", "params": ChatPatch } | { "method": "search.messages", "params": { query: string, limit: number, } } | { "method": "contacts.list" } | { "method": "media.download", "params": { chat: string, id: string, } } | { "method": "media.save", "params": { chat: string, id: string, } } | { "method": "media.open", "params": { chat: string, id: string, } } | { "method": "media.pick" } | { "method": "media.paste" } | { "method": "media.discard", "params": { tokens: Array<string>, } } | { "method": "media.send", "params": { chat: string, token: string, caption?: string, 
/**
 * Send pictures and videos as files, uncompressed.
 */
as_document: boolean, } } | { "method": "media.cache_info" } | { "method": "media.clear_cache" } | { "method": "voice.start", "params": { chat: string, } } | { "method": "voice.stop", "params": { cancel: boolean, } } | { "method": "call.get" } | { "method": "call.start", "params": { chat: string, video: boolean, } } | { "method": "call.accept" } | { "method": "call.decline" } | { "method": "call.hangup" } | { "method": "call.mute", "params": { muted: boolean, } } | { "method": "call.video", "params": { source: VideoSource, } } | { "method": "call.video_answer", "params": { accept: boolean, } } | { "method": "calls.list", "params": { limit: number, } } | { "method": "audio.devices" } | { "method": "audio.select", "params": { input?: string, output?: string, } } | { "method": "update.get" } | { "method": "update.check" } | { "method": "update.install" } | { "method": "update.restart" });

export type Response = { "kind": "app.info", "data": AppInfo } | { "kind": "settings", "data": Settings } | { "kind": "done" } | { "kind": "session", "data": SessionState } | { "kind": "chats", "data": Array<ChatSummary> } | { "kind": "messages", "data": Array<ChatMessage> } | { "kind": "message", "data": ChatMessage } | { "kind": "search", "data": Array<SearchHit> } | { "kind": "contacts", "data": Array<Contact> } | { "kind": "picked", "data": Array<PickedFile> } | { "kind": "cache", "data": MediaCache } | { "kind": "call", "data": CallInfo | null } | { "kind": "calls", "data": Array<CallRecord> } | { "kind": "devices", "data": AudioDevices } | { "kind": "update", "data": UpdateInfo };

export type ResponseEnvelope = { v: number, id: number, ok?: Response, error?: IpcError, };

export type Event = { "event": "theme.changed", "data": { dark: boolean, high_contrast: boolean, 
/**
 * The desktop's accent colour as `#rrggbb`.
 */
accent: string, } } | { "event": "settings.changed", "data": Settings } | { "event": "window.focus", "data": { focused: boolean, } } | { "event": "session.changed", "data": SessionState } | { "event": "chats.updated", "data": { chats: Array<ChatSummary>, } } | { "event": "chats.reset" } | { "event": "messages.added", "data": { messages: Array<ChatMessage>, } } | { "event": "messages.status", "data": { chat: string, ids: Array<string>, status: MessageStatus, } } | { "event": "messages.updated", "data": { messages: Array<ChatMessage>, } } | { "event": "messages.removed", "data": { chat: string, ids: Array<string>, } } | { "event": "chat.typing", "data": { chat: string, sender: string, sender_name?: string, composing: boolean, } } | { "event": "chat.open", "data": { chat: string, } } | { "event": "media.dragging", "data": { over: boolean, } } | { "event": "media.dropped", "data": { files: Array<PickedFile>, } } | { "event": "call.changed", "data": { call?: CallInfo, } } | { "event": "calls.updated" } | { "event": "update.changed", "data": UpdateInfo } | { "event": "voice.state", "data": { recording: boolean, seconds: number, 
/**
 * 0 to 1, for the level meter.
 */
level: number, } };

export type EventEnvelope = { v: number, } & ({ "event": "theme.changed", "data": { dark: boolean, high_contrast: boolean, 
/**
 * The desktop's accent colour as `#rrggbb`.
 */
accent: string, } } | { "event": "settings.changed", "data": Settings } | { "event": "window.focus", "data": { focused: boolean, } } | { "event": "session.changed", "data": SessionState } | { "event": "chats.updated", "data": { chats: Array<ChatSummary>, } } | { "event": "chats.reset" } | { "event": "messages.added", "data": { messages: Array<ChatMessage>, } } | { "event": "messages.status", "data": { chat: string, ids: Array<string>, status: MessageStatus, } } | { "event": "messages.updated", "data": { messages: Array<ChatMessage>, } } | { "event": "messages.removed", "data": { chat: string, ids: Array<string>, } } | { "event": "chat.typing", "data": { chat: string, sender: string, sender_name?: string, composing: boolean, } } | { "event": "chat.open", "data": { chat: string, } } | { "event": "media.dragging", "data": { over: boolean, } } | { "event": "media.dropped", "data": { files: Array<PickedFile>, } } | { "event": "call.changed", "data": { call?: CallInfo, } } | { "event": "calls.updated" } | { "event": "update.changed", "data": UpdateInfo } | { "event": "voice.state", "data": { recording: boolean, seconds: number, 
/**
 * 0 to 1, for the level meter.
 */
level: number, } });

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
last_ts: number, last_preview?: string, last_from_me: boolean, unread: number, archived: boolean, pinned: boolean, 
/**
 * Unix seconds; `0` not muted, `-1` muted until unmuted.
 */
muted_until: number, 
/**
 * `courier-media://avatar/...` when a profile photo is cached.
 */
avatar?: string, };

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
text?: string, status: MessageStatus, quote?: Quote, edited: boolean, 
/**
 * Deleted for everyone; `text` is gone.
 */
revoked: boolean, reactions: Array<Reaction>, media?: MediaInfo, };

export type ChatPatch = { chat: string, archived?: boolean, pinned?: boolean, 
/**
 * Seconds from now; `0` unmutes and `-1` mutes until unmuted.
 */
mute_for?: number, };

export type Quote = { id: string, sender?: string, sender_name?: string, preview?: string, from_me: boolean, };

export type Reaction = { emoji: string, count: number, 
/**
 * This account is among the reactors.
 */
mine: boolean, };

export type SearchHit = { chat: string, chat_name: string, id: string, ts: number, from_me: boolean, 
/**
 * Excerpt; matched terms sit between U+0001 and U+0002.
 */
snippet: string, };

export type Contact = { id: string, name: string, };

export type PickedFile = { token: string, name: string, size: number, kind: MessageKind, preview?: string, };

export type MediaCache = { bytes: number, limit: number, };

export type MediaInfo = { 
/**
 * `courier-media://media/...` for the full file; loading it downloads it.
 */
url: string, thumb_url?: string, mime?: string, file_name?: string, size?: number, width?: number, height?: number, 
/**
 * Seconds.
 */
duration?: number, voice: boolean, 
/**
 * The file is in the media cache now.
 */
downloaded: boolean, };

export type CallPhase = "ringing" | "calling" | "connecting" | "active" | "ended";

export type VideoSource = "off" | "camera" | "screen";

export type CallInfo = { id: string, 
/**
 * The other person's chat JID.
 */
peer: string, name: string, avatar?: string, incoming: boolean, 
/**
 * The call carries video (offered as video, or switched to it).
 */
video: boolean, 
/**
 * What this side sends while `video` is set.
 */
local_video: VideoSource, 
/**
 * The other side's picture is arriving.
 */
remote_video: boolean, 
/**
 * The other side asked to switch this voice call to video.
 */
video_request: boolean, 
/**
 * This side asked to switch to video and waits for the answer.
 */
video_pending: boolean, 
/**
 * This side turned the video on. The other side then shows the call's
 * video but not this side's picture: whatsapp-rust 0.7.0's upgrade
 * leaves our stream undecodable on the phone (live test, 2026-11-12).
 */
video_started_here: boolean, phase: CallPhase, 
/**
 * Unix seconds when audio started flowing.
 */
since?: number, muted: boolean, 
/**
 * Why it ended, for the closing screen.
 */
end_reason?: string, };

export type CallOutcome = "answered" | "missed" | "declined" | "cancelled" | "elsewhere" | "failed";

export type CallRecord = { id: string, peer: string, name: string, incoming: boolean, video: boolean, ts: number, 
/**
 * Seconds of conversation; 0 if never answered.
 */
duration: number, outcome: CallOutcome, };

export type AudioDevice = { id: string, name: string, };

export type AudioDevices = { inputs: Array<AudioDevice>, outputs: Array<AudioDevice>, 
/**
 * Chosen ids; absent means the system default.
 */
input?: string, output?: string, };

export type UpdatePhase = "off" | "idle" | "checking" | "current" | "available" | "downloading" | "installing" | "ready" | "failed";

export type UpdateInfo = { phase: UpdatePhase, 
/**
 * The newer version.
 */
version?: string, 
/**
 * Download progress.
 */
percent: number, message?: string, 
/**
 * False when this copy came from elsewhere; `page` has the downloads.
 */
can_install: boolean, page?: string, };

