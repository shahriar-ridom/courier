//! Typed contract between the Rust shell and the web UI.
//!
//! The UI may only send [`Request`] values; the closed enum is the whole attack
//! surface. Every request passes [`Request::validate`] before a handler runs.
//! Rust is the source of truth: `frontend/src/ipc/generated.ts` is produced
//! from these types by the `typescript_bindings_are_current` test.

use serde::{Deserialize, Serialize};

#[cfg(test)]
use ts_rs::TS;

/// Bumped on any breaking change to the envelope or a payload.
pub const PROTOCOL_VERSION: u32 = 6;

/// Hard cap on one inbound message, checked before JSON parsing.
pub const MAX_MESSAGE_BYTES: usize = 64 * 1024;

pub const MAX_URL_LEN: usize = 2048;
pub const ZOOM_MIN: f64 = 0.5;
pub const ZOOM_MAX: f64 = 3.0;
/// Passphrase bounds, in characters.
pub const PASSPHRASE_MIN: usize = 8;
pub const PASSPHRASE_MAX: usize = 256;
/// Upper bound for one outgoing text, in bytes. Well under the envelope cap.
pub const MAX_TEXT_BYTES: usize = 32 * 1024;
pub const MAX_JID_LEN: usize = 128;
pub const MAX_PAGE: u32 = 200;
pub const MAX_MESSAGE_ID_LEN: usize = 128;
/// An emoji sequence (with skin tone and ZWJ joins) fits comfortably.
pub const MAX_EMOJI_BYTES: usize = 64;
/// WhatsApp's own limit on forwarding one message.
pub const MAX_FORWARD_TARGETS: usize = 5;
pub const MAX_QUERY_CHARS: usize = 200;
/// Captions follow the text limit; tokens are what `media.pick` returned.
pub const MAX_TOKEN_LEN: usize = 64;
/// Audio device ids are PipeWire node names.
pub const MAX_DEVICE_ID_LEN: usize = 256;
/// A year, in seconds: the longest mute WhatsApp offers short of "always".
pub const MAX_MUTE_SECS: i64 = 366 * 24 * 3600;

// ---------------------------------------------------------------------------
// Envelopes
// ---------------------------------------------------------------------------

/// What the UI posts: `{"v":1,"id":7,"method":"settings.get"}`.
/// Type-only mirror used for TypeScript generation; decoding goes through
/// [`RawEnvelope`] because serde ignores `deny_unknown_fields` with `flatten`.
#[cfg(test)]
#[derive(Debug, Serialize, TS)]
pub struct RequestEnvelope {
    pub v: u32,
    pub id: u32,
    #[serde(flatten)]
    pub request: Request,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawEnvelope {
    v: u32,
    id: u32,
    method: String,
    #[serde(default)]
    params: Option<serde_json::Value>,
}

/// What Rust replies with. Exactly one of `ok` / `error` is present.
#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(TS))]
pub struct ResponseEnvelope {
    pub v: u32,
    pub id: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, ts(optional))]
    pub ok: Option<Response>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, ts(optional))]
    pub error: Option<IpcError>,
}

impl ResponseEnvelope {
    pub fn ok(id: u32, response: Response) -> Self {
        Self {
            v: PROTOCOL_VERSION,
            id,
            ok: Some(response),
            error: None,
        }
    }

    pub fn err(id: u32, error: IpcError) -> Self {
        Self {
            v: PROTOCOL_VERSION,
            id,
            ok: None,
            error: Some(error),
        }
    }
}

/// Pushed from Rust to the UI at any time.
#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(TS))]
pub struct EventEnvelope {
    pub v: u32,
    #[serde(flatten)]
    pub event: Event,
}

impl From<Event> for EventEnvelope {
    fn from(event: Event) -> Self {
        Self {
            v: PROTOCOL_VERSION,
            event,
        }
    }
}

// ---------------------------------------------------------------------------
// Requests and responses
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize, PartialEq)]
#[cfg_attr(test, derive(Serialize, TS))]
#[serde(tag = "method", content = "params", deny_unknown_fields)]
pub enum Request {
    /// Versions of the running stack, for the About and diagnostics views.
    #[serde(rename = "app.info")]
    AppInfo,
    #[serde(rename = "settings.get")]
    SettingsGet,
    /// Apply a partial update; omitted fields stay as they are.
    #[serde(rename = "settings.update")]
    SettingsUpdate(SettingsPatch),
    /// Open an http(s) or mailto link in the user's default handler.
    #[serde(rename = "link.open")]
    LinkOpen { url: String },
    /// Current session state; the UI calls this on boot and after a reload.
    #[serde(rename = "session.get")]
    SessionGet,
    /// No Secret Service: protect the stores with a new passphrase.
    #[serde(rename = "session.create_passphrase")]
    SessionCreatePassphrase { passphrase: String },
    /// Unlock stores created with a passphrase.
    #[serde(rename = "session.unlock")]
    SessionUnlock { passphrase: String },
    /// No Secret Service: keep this session in memory only.
    #[serde(rename = "session.use_ephemeral")]
    SessionUseEphemeral,
    /// Ask for an 8-character code to type on the phone instead of scanning.
    #[serde(rename = "session.pair_with_phone")]
    SessionPairWithPhone { phone: String },
    /// Reconnect after QR codes ran out or the connection was replaced.
    #[serde(rename = "session.retry")]
    SessionRetry,
    /// Unlink this computer and delete its local data.
    #[serde(rename = "session.logout")]
    SessionLogout,
    /// Delete local data that can no longer be decrypted, then pair again.
    #[serde(rename = "session.reset")]
    SessionReset,
    #[serde(rename = "chats.list")]
    ChatsList,
    /// Send read receipts for the chat's unread messages and clear its count.
    #[serde(rename = "chats.mark_read")]
    ChatsMarkRead { chat: String },
    /// Newest first, strictly older than `before` (unix seconds) when given.
    #[serde(rename = "messages.list")]
    MessagesList {
        chat: String,
        #[serde(default)]
        #[cfg_attr(test, ts(optional))]
        #[serde(skip_serializing_if = "Option::is_none")]
        before: Option<i64>,
        limit: u32,
    },
    #[serde(rename = "messages.send_text")]
    MessagesSendText {
        chat: String,
        text: String,
        #[serde(default)]
        #[cfg_attr(test, ts(optional))]
        #[serde(skip_serializing_if = "Option::is_none")]
        reply_to: Option<String>,
    },
    /// React to a message; an empty `emoji` removes this account's reaction.
    #[serde(rename = "messages.react")]
    MessagesReact {
        chat: String,
        id: String,
        emoji: String,
    },
    /// Replace the text of a message this account sent.
    #[serde(rename = "messages.edit")]
    MessagesEdit {
        chat: String,
        id: String,
        text: String,
    },
    #[serde(rename = "messages.delete")]
    MessagesDelete {
        chat: String,
        id: String,
        for_everyone: bool,
    },
    #[serde(rename = "messages.forward")]
    MessagesForward {
        chat: String,
        id: String,
        to: Vec<String>,
    },
    /// Tell the chat this account is typing (or stopped).
    #[serde(rename = "chats.set_typing")]
    ChatsSetTyping { chat: String, composing: bool },
    /// Archive, pin or mute; omitted fields stay as they are.
    #[serde(rename = "chats.update")]
    ChatsUpdate(ChatPatch),
    /// Full-text search over stored message text, newest first.
    #[serde(rename = "search.messages")]
    SearchMessages { query: String, limit: u32 },
    /// Saved contacts, for starting a new chat.
    #[serde(rename = "contacts.list")]
    ContactsList,
    /// Fetch a message's file into the media cache (videos and documents
    /// wait for this; images, stickers and voice notes load on display).
    #[serde(rename = "media.download")]
    MediaDownload { chat: String, id: String },
    /// Save a message's file through the system file chooser.
    #[serde(rename = "media.save")]
    MediaSave { chat: String, id: String },
    /// Open a message's file in the default application.
    #[serde(rename = "media.open")]
    MediaOpen { chat: String, id: String },
    /// Show the system file chooser; the page never sees file paths.
    #[serde(rename = "media.pick")]
    MediaPick,
    /// Take the files or the picture on the clipboard. Text is left to the
    /// page: the answer is then empty.
    #[serde(rename = "media.paste")]
    MediaPaste,
    /// Forget files picked or dropped but not sent.
    #[serde(rename = "media.discard")]
    MediaDiscard { tokens: Vec<String> },
    #[serde(rename = "media.send")]
    MediaSend {
        chat: String,
        token: String,
        #[serde(default)]
        #[cfg_attr(test, ts(optional))]
        #[serde(skip_serializing_if = "Option::is_none")]
        caption: Option<String>,
        /// Send pictures and videos as files, uncompressed.
        #[serde(default)]
        as_document: bool,
    },
    #[serde(rename = "media.cache_info")]
    MediaCacheInfo,
    #[serde(rename = "media.clear_cache")]
    MediaClearCache,
    /// Start recording a voice note from the default microphone.
    #[serde(rename = "voice.start")]
    VoiceStart { chat: String },
    /// Stop recording; send it unless `cancel`.
    #[serde(rename = "voice.stop")]
    VoiceStop { cancel: bool },
    /// The current call, if any (after a reload).
    #[serde(rename = "call.get")]
    CallGet,
    /// Start a voice or video call with a one-to-one chat.
    #[serde(rename = "call.start")]
    CallStart {
        chat: String,
        #[serde(default)]
        video: bool,
    },
    #[serde(rename = "call.accept")]
    CallAccept,
    #[serde(rename = "call.decline")]
    CallDecline,
    /// End the call, or cancel it while it rings.
    #[serde(rename = "call.hangup")]
    CallHangup,
    #[serde(rename = "call.mute")]
    CallMute { muted: bool },
    /// Choose what this side sends as video: nothing, the camera or the
    /// screen. On a voice call, anything but `off` asks the other side to
    /// switch to video.
    #[serde(rename = "call.video")]
    CallVideo { source: VideoSource },
    /// Answer the other side's request to switch to video.
    #[serde(rename = "call.video_answer")]
    CallVideoAnswer { accept: bool },
    /// Newest first.
    #[serde(rename = "calls.list")]
    CallsList { limit: u32 },
    #[serde(rename = "audio.devices")]
    AudioDevices,
    /// Choose microphone and speaker; an empty string means the system default.
    #[serde(rename = "audio.select")]
    AudioSelect {
        #[serde(default)]
        #[cfg_attr(test, ts(optional))]
        #[serde(skip_serializing_if = "Option::is_none")]
        input: Option<String>,
        #[serde(default)]
        #[cfg_attr(test, ts(optional))]
        #[serde(skip_serializing_if = "Option::is_none")]
        output: Option<String>,
    },
    #[serde(rename = "update.get")]
    UpdateGet,
    /// Look for a newer release now.
    #[serde(rename = "update.check")]
    UpdateCheck,
    /// Download and install the release found last; `update.changed` reports
    /// how it goes.
    #[serde(rename = "update.install")]
    UpdateInstall,
    /// Quit and start the installed update.
    #[serde(rename = "update.restart")]
    UpdateRestart,
}

#[derive(Debug, Default, Clone, Deserialize, PartialEq)]
#[cfg_attr(test, derive(Serialize, TS))]
#[serde(deny_unknown_fields)]
pub struct ChatPatch {
    pub chat: String,
    #[serde(default)]
    #[cfg_attr(test, ts(optional))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub archived: Option<bool>,
    #[serde(default)]
    #[cfg_attr(test, ts(optional))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pinned: Option<bool>,
    /// Seconds from now; `0` unmutes and `-1` mutes until unmuted.
    #[serde(default)]
    #[cfg_attr(test, ts(optional))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mute_for: Option<i64>,
}

#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(TS))]
#[serde(tag = "kind", content = "data")]
pub enum Response {
    #[serde(rename = "app.info")]
    AppInfo(AppInfo),
    #[serde(rename = "settings")]
    Settings(Settings),
    #[serde(rename = "done")]
    Done,
    #[serde(rename = "session")]
    Session(SessionState),
    #[serde(rename = "chats")]
    Chats(Vec<ChatSummary>),
    #[serde(rename = "messages")]
    Messages(Vec<ChatMessage>),
    #[serde(rename = "message")]
    Message(Box<ChatMessage>),
    #[serde(rename = "search")]
    Search(Vec<SearchHit>),
    #[serde(rename = "contacts")]
    Contacts(Vec<Contact>),
    #[serde(rename = "picked")]
    Picked(Vec<PickedFile>),
    #[serde(rename = "cache")]
    Cache(MediaCache),
    #[serde(rename = "call")]
    Call(Option<CallInfo>),
    #[serde(rename = "calls")]
    Calls(Vec<CallRecord>),
    #[serde(rename = "devices")]
    Devices(AudioDevices),
    #[serde(rename = "update")]
    Update(UpdateInfo),
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[cfg_attr(test, derive(TS))]
#[serde(rename_all = "snake_case")]
pub enum UpdatePhase {
    /// Built from source: Courier does not update itself.
    Off,
    /// Not checked yet.
    Idle,
    Checking,
    /// This is the newest version.
    Current,
    Available,
    Downloading,
    Installing,
    /// Installed; it takes over after a restart.
    Ready,
    /// The check failed, or with a `version` set, the install.
    Failed,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[cfg_attr(test, derive(TS))]
pub struct UpdateInfo {
    pub phase: UpdatePhase,
    /// The newer version.
    #[cfg_attr(test, ts(optional))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// Download progress.
    pub percent: u8,
    #[cfg_attr(test, ts(optional))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// False when this copy came from elsewhere; `page` has the downloads.
    pub can_install: bool,
    #[cfg_attr(test, ts(optional))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[cfg_attr(test, derive(TS))]
#[serde(rename_all = "snake_case")]
pub enum CallPhase {
    /// Incoming, waiting for this account to answer.
    Ringing,
    /// Outgoing, waiting for the other side.
    Calling,
    /// Answered; the media path is being set up.
    Connecting,
    Active,
    Ended,
}

/// What this side sends as video.
#[derive(Debug, Clone, Copy, Default, Deserialize, Serialize, PartialEq, Eq)]
#[cfg_attr(test, derive(TS))]
#[serde(rename_all = "snake_case")]
pub enum VideoSource {
    /// Nothing of ours; the other side's video still shows.
    #[default]
    Off,
    Camera,
    Screen,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[cfg_attr(test, derive(TS))]
pub struct CallInfo {
    pub id: String,
    /// The other person's chat JID.
    pub peer: String,
    pub name: String,
    #[cfg_attr(test, ts(optional))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub avatar: Option<String>,
    pub incoming: bool,
    /// The call carries video (offered as video, or switched to it).
    pub video: bool,
    /// What this side sends while `video` is set.
    pub local_video: VideoSource,
    /// The other side's picture is arriving.
    pub remote_video: bool,
    /// The other side asked to switch this voice call to video.
    pub video_request: bool,
    /// This side asked to switch to video and waits for the answer.
    pub video_pending: bool,
    /// This side turned the video on. The other side then shows the call's
    /// video but not this side's picture: whatsapp-rust 0.7.0's upgrade
    /// leaves our stream undecodable on the phone (live test, 2026-11-12).
    pub video_started_here: bool,
    pub phase: CallPhase,
    /// Unix seconds when audio started flowing.
    #[cfg_attr(test, ts(optional))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub since: Option<i64>,
    pub muted: bool,
    /// Why it ended, for the closing screen.
    #[cfg_attr(test, ts(optional))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub end_reason: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[cfg_attr(test, derive(TS))]
#[serde(rename_all = "snake_case")]
pub enum CallOutcome {
    Answered,
    Missed,
    Declined,
    /// Outgoing call ended before the other side answered.
    Cancelled,
    /// Answered on another of this account's devices.
    Elsewhere,
    Failed,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[cfg_attr(test, derive(TS))]
pub struct CallRecord {
    pub id: String,
    pub peer: String,
    pub name: String,
    pub incoming: bool,
    pub video: bool,
    pub ts: i64,
    /// Seconds of conversation; 0 if never answered.
    pub duration: u32,
    pub outcome: CallOutcome,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[cfg_attr(test, derive(TS))]
pub struct AudioDevice {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[cfg_attr(test, derive(TS))]
pub struct AudioDevices {
    pub inputs: Vec<AudioDevice>,
    pub outputs: Vec<AudioDevice>,
    /// Chosen ids; absent means the system default.
    #[cfg_attr(test, ts(optional))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input: Option<String>,
    #[cfg_attr(test, ts(optional))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
}

/// A file chosen for sending. `preview` is set for pictures.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[cfg_attr(test, derive(TS))]
pub struct PickedFile {
    pub token: String,
    pub name: String,
    pub size: u64,
    pub kind: MessageKind,
    #[cfg_attr(test, ts(optional))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preview: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[cfg_attr(test, derive(TS))]
pub struct MediaCache {
    pub bytes: u64,
    pub limit: u64,
}

/// What the page needs to show an attachment.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[cfg_attr(test, derive(TS))]
pub struct MediaInfo {
    /// `courier-media://media/...` for the full file; loading it downloads it.
    pub url: String,
    #[cfg_attr(test, ts(optional))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thumb_url: Option<String>,
    #[cfg_attr(test, ts(optional))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mime: Option<String>,
    #[cfg_attr(test, ts(optional))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_name: Option<String>,
    #[cfg_attr(test, ts(optional))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    #[cfg_attr(test, ts(optional))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[cfg_attr(test, ts(optional))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    /// Seconds.
    #[cfg_attr(test, ts(optional))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration: Option<u32>,
    pub voice: bool,
    /// The file is in the media cache now.
    pub downloaded: bool,
}

// ---------------------------------------------------------------------------
// Session
// ---------------------------------------------------------------------------

/// Where the database key lives.
#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[cfg_attr(test, derive(TS))]
#[serde(rename_all = "snake_case")]
pub enum Storage {
    /// Random key held in the Secret Service.
    Keyring,
    /// Key derived from the user's passphrase (Argon2id).
    Passphrase,
    /// Random key held in memory; data is deleted when Courier quits.
    Ephemeral,
}

/// A QR code as a square grid: `modules` holds `size * size` characters,
/// row by row, `1` for dark. The payload itself never reaches the page.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[cfg_attr(test, derive(TS))]
pub struct QrCode {
    pub size: u32,
    pub modules: String,
    /// Seconds until the phone stops accepting this code.
    pub expires_in: u32,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[cfg_attr(test, derive(TS))]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum SessionState {
    /// Resolving storage and opening the databases.
    Starting,
    /// No Secret Service was found. The user picks a passphrase or a session
    /// that is not saved.
    NeedsStorage,
    /// Stores are protected by a passphrase.
    Locked {
        #[cfg_attr(test, ts(optional))]
        #[serde(skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    /// Saved data exists but its key is gone (keyring reset, or keyring absent).
    KeyUnavailable {
        keyring_reachable: bool,
    },
    /// Waiting for the phone. `qr` is absent when codes ran out.
    Pairing {
        storage: Storage,
        #[cfg_attr(test, ts(optional))]
        #[serde(skip_serializing_if = "Option::is_none")]
        qr: Option<QrCode>,
        #[cfg_attr(test, ts(optional))]
        #[serde(skip_serializing_if = "Option::is_none")]
        phone_code: Option<String>,
        #[cfg_attr(test, ts(optional))]
        #[serde(skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    Connecting {
        storage: Storage,
        syncing: bool,
    },
    Online {
        storage: Storage,
        syncing: bool,
    },
    /// Lost the connection. `retrying` means the client reconnects on its own.
    Offline {
        storage: Storage,
        retrying: bool,
        reason: String,
    },
    /// WhatsApp temporarily blocked this account.
    Banned {
        reason: String,
        #[cfg_attr(test, ts(optional))]
        #[serde(skip_serializing_if = "Option::is_none")]
        expires_in: Option<u32>,
    },
    /// WhatsApp rejects this client version; an update is needed.
    Outdated,
    Failed {
        message: String,
    },
}

// ---------------------------------------------------------------------------
// Chats and messages
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, PartialEq)]
#[cfg_attr(test, derive(TS))]
pub struct ChatSummary {
    /// The chat JID, e.g. `15551234567@s.whatsapp.net` or `...@g.us`.
    pub id: String,
    pub name: String,
    pub is_group: bool,
    /// Unix seconds of the newest message, 0 if none is stored.
    pub last_ts: i64,
    #[cfg_attr(test, ts(optional))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_preview: Option<String>,
    pub last_from_me: bool,
    pub unread: u32,
    pub archived: bool,
    pub pinned: bool,
    /// Unix seconds; `0` not muted, `-1` muted until unmuted.
    pub muted_until: i64,
    /// `courier-media://avatar/...` when a profile photo is cached.
    #[cfg_attr(test, ts(optional))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub avatar: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[cfg_attr(test, derive(TS))]
pub struct Quote {
    pub id: String,
    #[cfg_attr(test, ts(optional))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sender: Option<String>,
    #[cfg_attr(test, ts(optional))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sender_name: Option<String>,
    #[cfg_attr(test, ts(optional))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preview: Option<String>,
    pub from_me: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[cfg_attr(test, derive(TS))]
pub struct Reaction {
    pub emoji: String,
    pub count: u32,
    /// This account is among the reactors.
    pub mine: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[cfg_attr(test, derive(TS))]
pub struct SearchHit {
    pub chat: String,
    pub chat_name: String,
    pub id: String,
    pub ts: i64,
    pub from_me: bool,
    /// Excerpt; matched terms sit between U+0001 and U+0002.
    pub snippet: String,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[cfg_attr(test, derive(TS))]
pub struct Contact {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[cfg_attr(test, derive(TS))]
#[serde(rename_all = "snake_case")]
pub enum MessageKind {
    Text,
    Image,
    Video,
    Audio,
    Document,
    Sticker,
    Location,
    Contact,
    Poll,
}

/// Delivery state of a message this account sent. `none` for received ones.
#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[cfg_attr(test, derive(TS))]
#[serde(rename_all = "snake_case")]
pub enum MessageStatus {
    None,
    Sent,
    Delivered,
    Read,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[cfg_attr(test, derive(TS))]
pub struct ChatMessage {
    pub chat: String,
    pub id: String,
    pub sender: String,
    #[cfg_attr(test, ts(optional))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sender_name: Option<String>,
    pub from_me: bool,
    /// Unix seconds.
    pub ts: i64,
    pub kind: MessageKind,
    /// Body for text; caption or file name for media.
    #[cfg_attr(test, ts(optional))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    pub status: MessageStatus,
    #[cfg_attr(test, ts(optional))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quote: Option<Quote>,
    pub edited: bool,
    /// Deleted for everyone; `text` is gone.
    pub revoked: bool,
    pub reactions: Vec<Reaction>,
    #[cfg_attr(test, ts(optional))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub media: Option<MediaInfo>,
}

#[derive(Debug, Clone, Serialize)]
#[cfg_attr(test, derive(TS))]
pub struct AppInfo {
    pub version: String,
    pub gtk: String,
    pub adwaita: String,
    pub webkit: String,
    pub protocol: u32,
}

// ---------------------------------------------------------------------------
// Settings
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, Default, Deserialize, Serialize, PartialEq, Eq)]
#[cfg_attr(test, derive(TS))]
#[serde(rename_all = "kebab-case")]
pub enum ColorScheme {
    #[default]
    System,
    Light,
    Dark,
}

/// The user-facing subset of the shell's configuration.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[cfg_attr(test, derive(TS))]
pub struct Settings {
    pub run_in_background: bool,
    pub start_at_login: bool,
    pub message_previews: bool,
    pub color_scheme: ColorScheme,
    pub zoom: f64,
    pub spell_check: bool,
    /// Look for a newer release in the background.
    pub check_updates: bool,
    /// False when no tray host was found; `run_in_background` then has no effect.
    pub tray_available: bool,
}

#[derive(Debug, Default, Clone, Deserialize, PartialEq)]
#[cfg_attr(test, derive(Serialize, TS))]
#[serde(deny_unknown_fields)]
pub struct SettingsPatch {
    #[serde(default)]
    #[cfg_attr(test, ts(optional))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run_in_background: Option<bool>,
    #[serde(default)]
    #[cfg_attr(test, ts(optional))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start_at_login: Option<bool>,
    #[serde(default)]
    #[cfg_attr(test, ts(optional))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message_previews: Option<bool>,
    #[serde(default)]
    #[cfg_attr(test, ts(optional))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color_scheme: Option<ColorScheme>,
    #[serde(default)]
    #[cfg_attr(test, ts(optional))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub zoom: Option<f64>,
    #[serde(default)]
    #[cfg_attr(test, ts(optional))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spell_check: Option<bool>,
    #[serde(default)]
    #[cfg_attr(test, ts(optional))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub check_updates: Option<bool>,
}

// ---------------------------------------------------------------------------
// Events
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
#[cfg_attr(test, derive(TS))]
#[serde(tag = "event", content = "data")]
pub enum Event {
    /// Effective appearance after applying the user's color scheme to the system's.
    #[serde(rename = "theme.changed")]
    ThemeChanged {
        dark: bool,
        high_contrast: bool,
        /// The desktop's accent colour as `#rrggbb`.
        accent: String,
    },
    #[serde(rename = "settings.changed")]
    SettingsChanged(Settings),
    #[serde(rename = "window.focus")]
    WindowFocus { focused: bool },
    #[serde(rename = "session.changed")]
    SessionChanged(SessionState),
    /// Changed or new chats; merge by `id`.
    #[serde(rename = "chats.updated")]
    ChatsUpdated { chats: Vec<ChatSummary> },
    /// A bulk import (history sync, logout) replaced many rows; refetch.
    #[serde(rename = "chats.reset")]
    ChatsReset,
    #[serde(rename = "messages.added")]
    MessagesAdded { messages: Vec<ChatMessage> },
    #[serde(rename = "messages.status")]
    MessagesStatus {
        chat: String,
        ids: Vec<String>,
        status: MessageStatus,
    },
    /// Edited, deleted for everyone, or reactions changed: replace by `id`.
    #[serde(rename = "messages.updated")]
    MessagesUpdated { messages: Vec<ChatMessage> },
    /// Deleted for me (here or on another device).
    #[serde(rename = "messages.removed")]
    MessagesRemoved { chat: String, ids: Vec<String> },
    #[serde(rename = "chat.typing")]
    ChatTyping {
        chat: String,
        sender: String,
        #[cfg_attr(test, ts(optional))]
        #[serde(skip_serializing_if = "Option::is_none")]
        sender_name: Option<String>,
        composing: bool,
    },
    /// Open this chat (a notification was clicked).
    #[serde(rename = "chat.open")]
    ChatOpen { chat: String },
    /// Something that can be attached is being dragged over the window.
    #[serde(rename = "media.dragging")]
    MediaDragging { over: bool },
    /// Files dropped on the window, ready to send. Empty when what was dropped
    /// held no file or picture.
    #[serde(rename = "media.dropped")]
    MediaDropped { files: Vec<PickedFile> },
    /// The call changed; `None` when there is no call any more.
    #[serde(rename = "call.changed")]
    CallChanged {
        #[cfg_attr(test, ts(optional))]
        #[serde(skip_serializing_if = "Option::is_none")]
        call: Option<CallInfo>,
    },
    /// A call ended and was added to the history.
    #[serde(rename = "calls.updated")]
    CallsUpdated,
    #[serde(rename = "update.changed")]
    UpdateChanged(UpdateInfo),
    /// Voice recording progress; `seconds` counts up while recording.
    #[serde(rename = "voice.state")]
    VoiceState {
        recording: bool,
        seconds: u32,
        /// 0 to 1, for the level meter.
        level: f32,
    },
}

// ---------------------------------------------------------------------------
// Errors and validation
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[cfg_attr(test, derive(TS))]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    /// Not JSON, wrong shape, unknown method or unknown field.
    Malformed,
    /// Envelope `v` differs from [`PROTOCOL_VERSION`].
    VersionMismatch,
    /// Well-formed but a value is out of range or not allowed.
    InvalidArgument,
    TooLarge,
    /// The request arrived from a page that is not the app's own.
    Forbidden,
    /// The session is not in a state that allows this request.
    NotReady,
    /// WhatsApp or the network refused the operation.
    Failed,
    Internal,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[cfg_attr(test, derive(TS))]
pub struct IpcError {
    pub code: ErrorCode,
    /// Safe to show; never contains internal paths or user data.
    pub message: String,
}

impl IpcError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

/// Decode and validate one inbound message.
/// On failure, returns the request id when it could be recovered so the UI's
/// pending promise is still settled.
pub fn decode_request(raw: &str) -> Result<(u32, Request), (Option<u32>, IpcError)> {
    if raw.len() > MAX_MESSAGE_BYTES {
        return Err((
            None,
            IpcError::new(ErrorCode::TooLarge, "message exceeds 64 KiB"),
        ));
    }
    let raw_env: RawEnvelope = serde_json::from_str(raw).map_err(|_| {
        let id = serde_json::from_str::<serde_json::Value>(raw)
            .ok()
            .and_then(|v| v.get("id")?.as_u64())
            .and_then(|id| u32::try_from(id).ok());
        (id, malformed())
    })?;
    let id = raw_env.id;
    if raw_env.v != PROTOCOL_VERSION {
        return Err((
            Some(id),
            IpcError::new(
                ErrorCode::VersionMismatch,
                format!("expected protocol v{PROTOCOL_VERSION}"),
            ),
        ));
    }
    let mut tagged = serde_json::Map::new();
    tagged.insert("method".into(), raw_env.method.into());
    if let Some(params) = raw_env.params {
        tagged.insert("params".into(), params);
    }
    let request: Request =
        serde_json::from_value(tagged.into()).map_err(|_| (Some(id), malformed()))?;
    request.validate().map_err(|e| (Some(id), e))?;
    Ok((id, request))
}

fn malformed() -> IpcError {
    IpcError::new(
        ErrorCode::Malformed,
        "request does not match the IPC schema",
    )
}

impl Request {
    /// Wire name, for logs.
    pub fn method(&self) -> &'static str {
        match self {
            Request::AppInfo => "app.info",
            Request::SettingsGet => "settings.get",
            Request::SettingsUpdate(_) => "settings.update",
            Request::LinkOpen { .. } => "link.open",
            Request::SessionGet => "session.get",
            Request::SessionCreatePassphrase { .. } => "session.create_passphrase",
            Request::SessionUnlock { .. } => "session.unlock",
            Request::SessionUseEphemeral => "session.use_ephemeral",
            Request::SessionPairWithPhone { .. } => "session.pair_with_phone",
            Request::SessionRetry => "session.retry",
            Request::SessionLogout => "session.logout",
            Request::SessionReset => "session.reset",
            Request::ChatsList => "chats.list",
            Request::ChatsMarkRead { .. } => "chats.mark_read",
            Request::MessagesList { .. } => "messages.list",
            Request::MessagesSendText { .. } => "messages.send_text",
            Request::MessagesReact { .. } => "messages.react",
            Request::MessagesEdit { .. } => "messages.edit",
            Request::MessagesDelete { .. } => "messages.delete",
            Request::MessagesForward { .. } => "messages.forward",
            Request::ChatsSetTyping { .. } => "chats.set_typing",
            Request::ChatsUpdate(_) => "chats.update",
            Request::SearchMessages { .. } => "search.messages",
            Request::ContactsList => "contacts.list",
            Request::MediaDownload { .. } => "media.download",
            Request::MediaSave { .. } => "media.save",
            Request::MediaOpen { .. } => "media.open",
            Request::MediaPick => "media.pick",
            Request::MediaPaste => "media.paste",
            Request::MediaDiscard { .. } => "media.discard",
            Request::MediaSend { .. } => "media.send",
            Request::MediaCacheInfo => "media.cache_info",
            Request::MediaClearCache => "media.clear_cache",
            Request::VoiceStart { .. } => "voice.start",
            Request::VoiceStop { .. } => "voice.stop",
            Request::CallGet => "call.get",
            Request::CallStart { .. } => "call.start",
            Request::CallVideo { .. } => "call.video",
            Request::CallVideoAnswer { .. } => "call.video_answer",
            Request::CallAccept => "call.accept",
            Request::CallDecline => "call.decline",
            Request::CallHangup => "call.hangup",
            Request::CallMute { .. } => "call.mute",
            Request::CallsList { .. } => "calls.list",
            Request::AudioDevices => "audio.devices",
            Request::AudioSelect { .. } => "audio.select",
            Request::UpdateGet => "update.get",
            Request::UpdateCheck => "update.check",
            Request::UpdateInstall => "update.install",
            Request::UpdateRestart => "update.restart",
        }
    }

    /// Answered asynchronously: by the messaging core, or by the shell after
    /// a native dialog or the audio pipeline. The rest answer on the spot.
    pub fn is_async(&self) -> bool {
        !matches!(
            self,
            Request::AppInfo
                | Request::SettingsGet
                | Request::SettingsUpdate(_)
                | Request::LinkOpen { .. }
        )
    }

    pub fn validate(&self) -> Result<(), IpcError> {
        match self {
            Request::AppInfo | Request::SettingsGet => Ok(()),
            Request::SettingsUpdate(patch) => {
                if let Some(zoom) = patch.zoom
                    && !(zoom.is_finite() && (ZOOM_MIN..=ZOOM_MAX).contains(&zoom))
                {
                    return Err(IpcError::new(
                        ErrorCode::InvalidArgument,
                        format!("zoom must be between {ZOOM_MIN} and {ZOOM_MAX}"),
                    ));
                }
                Ok(())
            }
            Request::LinkOpen { url } => validate_external_url(url),
            Request::SessionGet
            | Request::SessionUseEphemeral
            | Request::SessionRetry
            | Request::SessionLogout
            | Request::SessionReset
            | Request::ChatsList => Ok(()),
            Request::SessionCreatePassphrase { passphrase } => {
                let n = passphrase.chars().count();
                if n < PASSPHRASE_MIN {
                    return Err(IpcError::new(
                        ErrorCode::InvalidArgument,
                        format!("use at least {PASSPHRASE_MIN} characters"),
                    ));
                }
                if n > PASSPHRASE_MAX {
                    return Err(IpcError::new(
                        ErrorCode::InvalidArgument,
                        format!("use at most {PASSPHRASE_MAX} characters"),
                    ));
                }
                Ok(())
            }
            Request::SessionUnlock { passphrase } => {
                if passphrase.is_empty() || passphrase.chars().count() > PASSPHRASE_MAX {
                    return Err(IpcError::new(
                        ErrorCode::InvalidArgument,
                        "enter your passphrase",
                    ));
                }
                Ok(())
            }
            Request::SessionPairWithPhone { phone } => validate_phone(phone),
            Request::ChatsMarkRead { chat } => validate_jid(chat),
            Request::MessagesList { chat, limit, .. } => {
                validate_jid(chat)?;
                if !(1..=MAX_PAGE).contains(limit) {
                    return Err(IpcError::new(
                        ErrorCode::InvalidArgument,
                        format!("limit must be between 1 and {MAX_PAGE}"),
                    ));
                }
                Ok(())
            }
            Request::MessagesSendText {
                chat,
                text,
                reply_to,
            } => {
                validate_jid(chat)?;
                validate_text(text)?;
                if let Some(id) = reply_to {
                    validate_message_id(id)?;
                }
                Ok(())
            }
            Request::MessagesReact { chat, id, emoji } => {
                validate_jid(chat)?;
                validate_message_id(id)?;
                // Keycaps (1️⃣) are the only emoji built on an ASCII character.
                let symbols = match emoji.strip_suffix("\u{fe0f}\u{20e3}") {
                    Some("#" | "*") => "",
                    Some(d) if d.len() == 1 && d.as_bytes()[0].is_ascii_digit() => "",
                    _ => emoji,
                };
                if emoji.len() > MAX_EMOJI_BYTES
                    || symbols.chars().any(|c| c.is_ascii() || c.is_control())
                {
                    return Err(IpcError::new(ErrorCode::InvalidArgument, "not an emoji"));
                }
                Ok(())
            }
            Request::MessagesEdit { chat, id, text } => {
                validate_jid(chat)?;
                validate_message_id(id)?;
                validate_text(text)
            }
            Request::MessagesDelete { chat, id, .. } => {
                validate_jid(chat)?;
                validate_message_id(id)
            }
            Request::MessagesForward { chat, id, to } => {
                validate_jid(chat)?;
                validate_message_id(id)?;
                if to.is_empty() || to.len() > MAX_FORWARD_TARGETS {
                    return Err(IpcError::new(
                        ErrorCode::InvalidArgument,
                        format!("forward to 1 to {MAX_FORWARD_TARGETS} chats"),
                    ));
                }
                to.iter().try_for_each(|t| validate_jid(t))
            }
            Request::ChatsSetTyping { chat, .. } => validate_jid(chat),
            Request::ChatsUpdate(patch) => {
                validate_jid(&patch.chat)?;
                if let Some(secs) = patch.mute_for
                    && !(secs == -1 || (0..=MAX_MUTE_SECS).contains(&secs))
                {
                    return Err(IpcError::new(
                        ErrorCode::InvalidArgument,
                        "mute length out of range",
                    ));
                }
                Ok(())
            }
            Request::SearchMessages { query, limit } => {
                let n = query.trim().chars().count();
                if n == 0 || n > MAX_QUERY_CHARS {
                    return Err(IpcError::new(
                        ErrorCode::InvalidArgument,
                        format!("search for 1 to {MAX_QUERY_CHARS} characters"),
                    ));
                }
                if !(1..=MAX_PAGE).contains(limit) {
                    return Err(IpcError::new(
                        ErrorCode::InvalidArgument,
                        format!("limit must be between 1 and {MAX_PAGE}"),
                    ));
                }
                Ok(())
            }
            Request::ContactsList
            | Request::MediaPick
            | Request::MediaPaste
            | Request::MediaCacheInfo
            | Request::MediaClearCache
            | Request::VoiceStop { .. } => Ok(()),
            Request::MediaDownload { chat, id }
            | Request::MediaSave { chat, id }
            | Request::MediaOpen { chat, id } => {
                validate_jid(chat)?;
                validate_message_id(id)
            }
            Request::MediaDiscard { tokens } => {
                if tokens.len() > 64 {
                    return Err(IpcError::new(ErrorCode::TooLarge, "too many files"));
                }
                tokens.iter().try_for_each(|t| validate_token(t))
            }
            Request::MediaSend {
                chat,
                token,
                caption,
                ..
            } => {
                validate_jid(chat)?;
                validate_token(token)?;
                match caption {
                    Some(c) if c.len() > MAX_TEXT_BYTES => {
                        Err(IpcError::new(ErrorCode::TooLarge, "caption is too long"))
                    }
                    _ => Ok(()),
                }
            }
            Request::VoiceStart { chat } => validate_jid(chat),
            Request::CallStart { chat, .. } => {
                validate_jid(chat)?;
                if chat.ends_with("@g.us") {
                    return Err(IpcError::new(
                        ErrorCode::InvalidArgument,
                        "group calls aren't supported yet",
                    ));
                }
                Ok(())
            }
            Request::CallGet
            | Request::CallAccept
            | Request::CallDecline
            | Request::CallHangup
            | Request::CallMute { .. }
            | Request::CallVideo { .. }
            | Request::CallVideoAnswer { .. }
            | Request::AudioDevices
            | Request::UpdateGet
            | Request::UpdateCheck
            | Request::UpdateInstall
            | Request::UpdateRestart => Ok(()),
            Request::CallsList { limit } => {
                if (1..=MAX_PAGE).contains(limit) {
                    Ok(())
                } else {
                    Err(IpcError::new(
                        ErrorCode::InvalidArgument,
                        format!("limit must be between 1 and {MAX_PAGE}"),
                    ))
                }
            }
            Request::AudioSelect { input, output } => [input, output]
                .into_iter()
                .flatten()
                .try_for_each(|d| validate_device(d)),
        }
    }
}

fn validate_text(text: &str) -> Result<(), IpcError> {
    if text.trim().is_empty() {
        return Err(IpcError::new(
            ErrorCode::InvalidArgument,
            "message is empty",
        ));
    }
    if text.len() > MAX_TEXT_BYTES {
        return Err(IpcError::new(ErrorCode::TooLarge, "message is too long"));
    }
    Ok(())
}

/// PipeWire node names: printable ASCII without quotes or control characters.
pub fn validate_device(id: &str) -> Result<(), IpcError> {
    if id.len() <= MAX_DEVICE_ID_LEN
        && id
            .bytes()
            .all(|b| b.is_ascii_graphic() && !matches!(b, b'"' | b'\\' | b'\''))
    {
        Ok(())
    } else {
        Err(IpcError::new(
            ErrorCode::InvalidArgument,
            "unknown audio device",
        ))
    }
}

/// File tokens are lowercase hex handed out by the shell.
pub fn validate_token(token: &str) -> Result<(), IpcError> {
    if !token.is_empty()
        && token.len() <= MAX_TOKEN_LEN
        && token
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        Ok(())
    } else {
        Err(IpcError::new(ErrorCode::InvalidArgument, "unknown file"))
    }
}

/// Message ids are opaque but plain: letters, digits and `-_.:`.
pub fn validate_message_id(id: &str) -> Result<(), IpcError> {
    let ok = !id.is_empty()
        && id.len() <= MAX_MESSAGE_ID_LEN
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':'));
    if ok {
        Ok(())
    } else {
        Err(IpcError::new(ErrorCode::InvalidArgument, "unknown message"))
    }
}

/// International number, digits only after an optional `+`: 7 to 15 digits (E.164).
pub fn validate_phone(phone: &str) -> Result<(), IpcError> {
    let digits = phone.strip_prefix('+').unwrap_or(phone);
    if (7..=15).contains(&digits.len()) && digits.bytes().all(|b| b.is_ascii_digit()) {
        Ok(())
    } else {
        Err(IpcError::new(
            ErrorCode::InvalidArgument,
            "enter the number with its country code, digits only",
        ))
    }
}

/// `user@server` with a known server and a conservative character set.
pub fn validate_jid(jid: &str) -> Result<(), IpcError> {
    let invalid = || Err(IpcError::new(ErrorCode::InvalidArgument, "unknown chat"));
    if jid.len() > MAX_JID_LEN {
        return invalid();
    }
    let Some((user, server)) = jid.split_once('@') else {
        return invalid();
    };
    let user_ok = !user.is_empty()
        && user
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b':' | b'_' | b'-'));
    let server_ok = matches!(server, "s.whatsapp.net" | "g.us" | "lid" | "c.us");
    if user_ok && server_ok {
        Ok(())
    } else {
        invalid()
    }
}

/// Only web and mail links may leave the app. No `file:`, custom schemes,
/// credentials in the authority, or control characters.
pub fn validate_external_url(url: &str) -> Result<(), IpcError> {
    let invalid = |m: &str| Err(IpcError::new(ErrorCode::InvalidArgument, m));
    if url.len() > MAX_URL_LEN {
        return invalid("link is too long");
    }
    if url.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return invalid("link contains whitespace or control characters");
    }
    let lower = url.to_ascii_lowercase();
    if let Some(rest) = lower.strip_prefix("mailto:") {
        return if rest.is_empty() {
            invalid("empty mail link")
        } else {
            Ok(())
        };
    }
    let Some(rest) = lower
        .strip_prefix("https://")
        .or_else(|| lower.strip_prefix("http://"))
    else {
        return invalid("only http, https and mailto links can be opened");
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.is_empty() {
        return invalid("link has no host");
    }
    if authority.contains('@') {
        return invalid("links with embedded credentials are blocked");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode(raw: &str) -> Result<(u32, Request), (Option<u32>, IpcError)> {
        decode_request(raw)
    }

    #[test]
    fn decodes_unit_and_param_requests() {
        assert_eq!(
            decode(r#"{"v":6,"id":1,"method":"app.info"}"#).unwrap(),
            (1, Request::AppInfo)
        );
        let (_, req) =
            decode(r#"{"v":6,"id":2,"method":"settings.update","params":{"zoom":1.25}}"#).unwrap();
        assert_eq!(
            req,
            Request::SettingsUpdate(SettingsPatch {
                zoom: Some(1.25),
                ..Default::default()
            })
        );
    }

    #[test]
    fn rejects_unknown_method_and_fields() {
        let (id, err) =
            decode(r#"{"v":6,"id":3,"method":"fs.read","params":{"path":"/etc/passwd"}}"#)
                .unwrap_err();
        assert_eq!((id, err.code), (Some(3), ErrorCode::Malformed));
        let (_, err) =
            decode(r#"{"v":6,"id":4,"method":"settings.update","params":{"evil":true}}"#)
                .unwrap_err();
        assert_eq!(err.code, ErrorCode::Malformed);
        let (_, err) = decode(r#"{"v":6,"id":5,"method":"app.info","extra":1}"#).unwrap_err();
        assert_eq!(err.code, ErrorCode::Malformed);
    }

    #[test]
    fn rejects_version_size_and_ranges() {
        let (_, err) = decode(r#"{"v":1,"id":6,"method":"app.info"}"#).unwrap_err();
        assert_eq!(err.code, ErrorCode::VersionMismatch);
        let huge = format!(
            r#"{{"v":6,"id":7,"method":"link.open","params":{{"url":"{}"}}}}"#,
            "a".repeat(MAX_MESSAGE_BYTES)
        );
        assert_eq!(decode(&huge).unwrap_err().1.code, ErrorCode::TooLarge);
        let (_, err) = decode(r#"{"v":6,"id":8,"method":"settings.update","params":{"zoom":40}}"#)
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::InvalidArgument);
        assert_eq!(
            decode("not json").unwrap_err(),
            (
                None,
                IpcError::new(
                    ErrorCode::Malformed,
                    "request does not match the IPC schema"
                )
            )
        );
    }

    #[test]
    fn external_url_policy() {
        for ok in [
            "https://example.org/a?b#c",
            "http://example.org",
            "mailto:a@b.c",
            "HTTPS://EXAMPLE.ORG",
        ] {
            assert!(validate_external_url(ok).is_ok(), "{ok}");
        }
        for bad in [
            "file:///etc/passwd",
            "javascript:alert(1)",
            "courier-app://app/",
            "https://user:pw@example.org",
            "https://",
            "https://exa mple.org",
            "https://example.org/\n",
            "mailto:",
        ] {
            assert!(validate_external_url(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn session_and_chat_validation() {
        let ok = [
            r#"{"v":6,"id":1,"method":"session.pair_with_phone","params":{"phone":"+15551234567"}}"#,
            r#"{"v":6,"id":1,"method":"messages.list","params":{"chat":"1555@s.whatsapp.net","limit":50}}"#,
            r#"{"v":6,"id":1,"method":"messages.list","params":{"chat":"1203-1@g.us","before":17,"limit":1}}"#,
            r#"{"v":6,"id":1,"method":"messages.send_text","params":{"chat":"99:1@lid","text":"hi"}}"#,
            r#"{"v":6,"id":1,"method":"session.create_passphrase","params":{"passphrase":"correct horse"}}"#,
        ];
        for raw in ok {
            assert!(decode(raw).is_ok(), "{raw}");
        }
        let bad = [
            r#"{"v":6,"id":1,"method":"session.pair_with_phone","params":{"phone":"555-1234"}}"#,
            r#"{"v":6,"id":1,"method":"session.pair_with_phone","params":{"phone":"123"}}"#,
            r#"{"v":6,"id":1,"method":"messages.list","params":{"chat":"1555@s.whatsapp.net","limit":0}}"#,
            r#"{"v":6,"id":1,"method":"messages.list","params":{"chat":"1555@evil.com","limit":5}}"#,
            r#"{"v":6,"id":1,"method":"messages.list","params":{"chat":"a b@g.us","limit":5}}"#,
            r#"{"v":6,"id":1,"method":"messages.send_text","params":{"chat":"1@g.us","text":"   "}}"#,
            r#"{"v":6,"id":1,"method":"session.create_passphrase","params":{"passphrase":"short"}}"#,
            r#"{"v":6,"id":1,"method":"session.unlock","params":{"passphrase":""}}"#,
        ];
        for raw in bad {
            assert_eq!(
                decode(raw).unwrap_err().1.code,
                ErrorCode::InvalidArgument,
                "{raw}"
            );
        }
        for raw in [
            r#"{"v":6,"id":1,"method":"messages.react","params":{"chat":"1@g.us","id":"3EB0A1","emoji":"👍🏽"}}"#,
            r#"{"v":6,"id":1,"method":"messages.react","params":{"chat":"1@g.us","id":"3EB0A1","emoji":""}}"#,
            r#"{"v":6,"id":1,"method":"messages.react","params":{"chat":"1@g.us","id":"3EB0A1","emoji":"1️⃣"}}"#,
            r#"{"v":6,"id":1,"method":"chats.update","params":{"chat":"1@g.us","mute_for":-1}}"#,
            r#"{"v":6,"id":1,"method":"messages.forward","params":{"chat":"1@g.us","id":"A","to":["2@g.us"]}}"#,
        ] {
            assert!(decode(raw).is_ok(), "{raw}");
        }
        for raw in [
            r#"{"v":6,"id":1,"method":"messages.react","params":{"chat":"1@g.us","id":"3EB0A1","emoji":"lol"}}"#,
            r#"{"v":6,"id":1,"method":"messages.edit","params":{"chat":"1@g.us","id":"../x","text":"a"}}"#,
            r#"{"v":6,"id":1,"method":"chats.update","params":{"chat":"1@g.us","mute_for":-5}}"#,
            r#"{"v":6,"id":1,"method":"messages.forward","params":{"chat":"1@g.us","id":"A","to":[]}}"#,
            r#"{"v":6,"id":1,"method":"search.messages","params":{"query":"  ","limit":20}}"#,
        ] {
            assert_eq!(
                decode(raw).unwrap_err().1.code,
                ErrorCode::InvalidArgument,
                "{raw}"
            );
        }
        assert!(decode(r#"{"v":6,"id":1,"method":"media.send","params":{"chat":"1@g.us","token":"0af3","caption":"hi"}}"#).is_ok());
        for raw in [
            r#"{"v":6,"id":1,"method":"media.send","params":{"chat":"1@g.us","token":"/etc/passwd"}}"#,
            r#"{"v":6,"id":1,"method":"media.save","params":{"chat":"1@g.us","id":"a/b"}}"#,
            r#"{"v":6,"id":1,"method":"media.discard","params":{"tokens":["XYZ"]}}"#,
        ] {
            assert_eq!(
                decode(raw).unwrap_err().1.code,
                ErrorCode::InvalidArgument,
                "{raw}"
            );
        }
        assert!(decode(r#"{"v":6,"id":1,"method":"audio.select","params":{"input":"alsa_input.usb-Blue_Yeti-00.analog-stereo","output":""}}"#).is_ok());
        assert_eq!(
            decode(r#"{"v":6,"id":1,"method":"call.start","params":{"chat":"1@s.whatsapp.net"}}"#)
                .unwrap()
                .1,
            Request::CallStart {
                chat: "1@s.whatsapp.net".into(),
                video: false
            }
        );
        assert_eq!(
            decode(r#"{"v":6,"id":1,"method":"call.video","params":{"source":"screen"}}"#)
                .unwrap()
                .1,
            Request::CallVideo {
                source: VideoSource::Screen
            }
        );
        // Only the three known sources decode.
        assert_eq!(
            decode(r#"{"v":6,"id":1,"method":"call.video","params":{"source":"window"}}"#)
                .unwrap_err()
                .1
                .code,
            ErrorCode::Malformed
        );
        for raw in [
            r#"{"v":6,"id":1,"method":"call.start","params":{"chat":"1203@g.us"}}"#,
            r#"{"v":6,"id":1,"method":"audio.select","params":{"input":"a b"}}"#,
            r#"{"v":6,"id":1,"method":"audio.select","params":{"input":"x\"y"}}"#,
            r#"{"v":6,"id":1,"method":"calls.list","params":{"limit":0}}"#,
            r#"{"v":6,"id":1,"method":"call.start","params":{"chat":"1203@g.us","video":true}}"#,
        ] {
            assert_eq!(
                decode(raw).unwrap_err().1.code,
                ErrorCode::InvalidArgument,
                "{raw}"
            );
        }
        let long = format!(
            r#"{{"v":6,"id":1,"method":"messages.send_text","params":{{"chat":"1@g.us","text":"{}"}}}}"#,
            "a".repeat(MAX_TEXT_BYTES + 1)
        );
        assert_eq!(decode(&long).unwrap_err().1.code, ErrorCode::TooLarge);
    }

    #[test]
    fn event_wire_shape() {
        let json =
            serde_json::to_string(&EventEnvelope::from(Event::WindowFocus { focused: true }))
                .unwrap();
        assert_eq!(
            json,
            r#"{"v":6,"event":"window.focus","data":{"focused":true}}"#
        );
        let json = serde_json::to_string(&ResponseEnvelope::ok(9, Response::Done)).unwrap();
        assert_eq!(json, r#"{"v":6,"id":9,"ok":{"kind":"done"}}"#);
    }

    /// Regenerate with `COURIER_BLESS=1 cargo test -p courier-ipc`.
    #[test]
    fn typescript_bindings_are_current() {
        let cfg = ts_rs::Config::new().with_large_int("number");
        let decls = [
            ColorScheme::decl(&cfg),
            Settings::decl(&cfg),
            SettingsPatch::decl(&cfg),
            AppInfo::decl(&cfg),
            Request::decl(&cfg),
            RequestEnvelope::decl(&cfg),
            Response::decl(&cfg),
            ResponseEnvelope::decl(&cfg),
            Event::decl(&cfg),
            EventEnvelope::decl(&cfg),
            ErrorCode::decl(&cfg),
            IpcError::decl(&cfg),
            Storage::decl(&cfg),
            QrCode::decl(&cfg),
            SessionState::decl(&cfg),
            ChatSummary::decl(&cfg),
            MessageKind::decl(&cfg),
            MessageStatus::decl(&cfg),
            ChatMessage::decl(&cfg),
            ChatPatch::decl(&cfg),
            Quote::decl(&cfg),
            Reaction::decl(&cfg),
            SearchHit::decl(&cfg),
            Contact::decl(&cfg),
            PickedFile::decl(&cfg),
            MediaCache::decl(&cfg),
            MediaInfo::decl(&cfg),
            CallPhase::decl(&cfg),
            VideoSource::decl(&cfg),
            CallInfo::decl(&cfg),
            CallOutcome::decl(&cfg),
            CallRecord::decl(&cfg),
            AudioDevice::decl(&cfg),
            AudioDevices::decl(&cfg),
            UpdatePhase::decl(&cfg),
            UpdateInfo::decl(&cfg),
        ];
        let mut out = String::from(
            "// Generated from crates/courier-ipc by `COURIER_BLESS=1 cargo test -p courier-ipc`.\n// Do not edit by hand.\n\n",
        );
        out.push_str(&format!(
            "export const PROTOCOL_VERSION = {PROTOCOL_VERSION};\n\n"
        ));
        for decl in decls {
            out.push_str("export ");
            out.push_str(decl.trim());
            out.push_str("\n\n");
        }
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../frontend/src/ipc/generated.ts");
        if std::env::var_os("COURIER_BLESS").is_some() {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, &out).unwrap();
        }
        let current = std::fs::read_to_string(&path).unwrap_or_default();
        assert_eq!(
            current, out,
            "generated.ts is stale; rerun with COURIER_BLESS=1"
        );
    }
}
