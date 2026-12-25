//! Courier messaging core: WhatsApp session, pairing and encrypted stores.
//!
//! No GTK here (TD-003). The core runs its own Tokio runtime on a dedicated
//! thread. Callers send commands through [`Core`] and receive [`CoreEvent`]s
//! on an `async-channel`, which any executor (the GLib main loop included)
//! can drain.

// The library's large instrumented futures nest deeply inside ours.
#![recursion_limit = "512"]

mod actions;
mod background;
mod calls;
pub mod extract;
pub mod keys;
mod media;
pub mod paths;
mod session;
pub mod store;

use courier_ipc::{
    CallInfo, CallRecord, ChatMessage, ChatPatch, ChatSummary, Contact, MediaCache, MessageStatus,
    SearchHit, SessionState,
};

pub use calls::{AudioIo, VideoIo};
pub use whatsapp_rust::voip::VideoFrame;

pub use media::{CACHE_LIMIT, MAX_SEND_BYTES, MediaFile, SendMedia};
use std::{thread::JoinHandle, time::Duration};
use tokio::sync::{mpsc, oneshot};

pub use paths::Paths;

/// What the core reports to the shell.
#[derive(Debug, Clone)]
pub enum CoreEvent {
    Session(SessionState),
    ChatsUpdated(Vec<ChatSummary>),
    ChatsReset,
    MessagesAdded(Vec<ChatMessage>),
    MessagesStatus {
        chat: String,
        ids: Vec<String>,
        status: MessageStatus,
    },
    /// Sum of unread counts over chats that are neither muted nor archived,
    /// for the tray and launcher badge.
    Unread(u32),
    MessagesUpdated(Vec<ChatMessage>),
    MessagesRemoved {
        chat: String,
        ids: Vec<String>,
    },
    Typing {
        chat: String,
        sender: String,
        sender_name: Option<String>,
        composing: bool,
    },
    /// New incoming messages, or a reaction to one of ours, in a chat that is
    /// neither muted nor archived.
    Notify(Notification),
    /// The call changed; `None` once it is over.
    Call(Option<CallInfo>),
    /// A call was added to the history.
    CallsUpdated,
}

/// What a desktop notification needs. The shell decides whether to show it
/// and how much of it (message previews can be turned off).
#[derive(Debug, Clone)]
pub struct Notification {
    pub chat: String,
    pub chat_name: String,
    pub is_group: bool,
    pub sender_name: Option<String>,
    /// Text of the newest message, or a media label. For a reaction, of the
    /// message reacted to.
    pub preview: String,
    /// New messages in this batch for the chat.
    pub count: usize,
    /// Set when someone reacted to a message of this account.
    pub reaction: Option<String>,
}

#[derive(Debug, Clone, thiserror::Error)]
pub enum CoreError {
    /// Not possible in the current session state.
    #[error("{0}")]
    NotReady(String),
    #[error("{0}")]
    Invalid(String),
    /// WhatsApp or the network refused.
    #[error("{0}")]
    Failed(String),
    #[error("{0}")]
    Internal(String),
}

type Reply<T> = oneshot::Sender<Result<T, CoreError>>;

pub(crate) enum Cmd {
    Session(Reply<SessionState>),
    CreatePassphrase(zeroize::Zeroizing<String>, Reply<()>),
    Unlock(zeroize::Zeroizing<String>, Reply<()>),
    UseEphemeral(Reply<()>),
    PairWithPhone(String, Reply<()>),
    Retry(Reply<()>),
    Logout(Reply<()>),
    Reset(Reply<()>),
    Chats(Reply<Vec<ChatSummary>>),
    MarkRead(String, Reply<()>),
    Messages {
        chat: String,
        before: Option<i64>,
        limit: u32,
        reply: Reply<Vec<ChatMessage>>,
    },
    SendText {
        chat: String,
        text: String,
        reply_to: Option<String>,
        reply: Reply<ChatMessage>,
    },
    React {
        chat: String,
        id: String,
        emoji: String,
        reply: Reply<()>,
    },
    Edit {
        chat: String,
        id: String,
        text: String,
        reply: Reply<()>,
    },
    Delete {
        chat: String,
        id: String,
        for_everyone: bool,
        reply: Reply<()>,
    },
    Forward {
        chat: String,
        id: String,
        to: Vec<String>,
        reply: Reply<()>,
    },
    SetTyping {
        chat: String,
        composing: bool,
    },
    UpdateChat(ChatPatch, Reply<()>),
    Search {
        query: String,
        limit: u32,
        reply: Reply<Vec<SearchHit>>,
    },
    Contacts(Reply<Vec<Contact>>),
    MediaThumb {
        chat: String,
        id: String,
        reply: Reply<Option<Vec<u8>>>,
    },
    MediaFile {
        chat: String,
        id: String,
        reply: Reply<MediaFile>,
    },
    SendMedia(Box<SendMedia>, Reply<ChatMessage>),
    CacheInfo(Reply<MediaCache>),
    ClearCache(Reply<()>),
    CallGet(Reply<Option<CallInfo>>),
    CallStart {
        chat: String,
        io: AudioIo,
        video: Option<VideoIo>,
        reply: Reply<CallInfo>,
    },
    CallAccept(AudioIo, Option<VideoIo>, Reply<()>),
    CallVideoStart(VideoIo, Reply<()>),
    CallVideoAnswer(Option<VideoIo>, Reply<()>),
    CallVideoSource(courier_ipc::VideoSource, bool, Reply<()>),
    CallDecline(Reply<()>),
    CallHangup(Reply<()>),
    CallMute(bool),
    CallsList(u32, Reply<Vec<CallRecord>>),
    Shutdown(oneshot::Sender<()>),
}

/// Handle to the running core. Cheap to clone.
#[derive(Clone)]
pub struct Core {
    tx: mpsc::UnboundedSender<Cmd>,
}

/// Owns the core thread; keep it until the process exits.
pub struct CoreThread {
    core: Core,
    thread: Option<JoinHandle<()>>,
}

impl CoreThread {
    /// Graceful stop: flushes the session store, then joins the thread.
    /// Gives up after `timeout` so quitting never hangs.
    pub fn shutdown(mut self, timeout: Duration) {
        let (tx, rx) = oneshot::channel();
        if self.core.tx.send(Cmd::Shutdown(tx)).is_ok() {
            let deadline = std::time::Instant::now() + timeout;
            let mut rx = rx;
            loop {
                match rx.try_recv() {
                    Ok(()) | Err(oneshot::error::TryRecvError::Closed) => break,
                    Err(oneshot::error::TryRecvError::Empty) => {
                        if std::time::Instant::now() >= deadline {
                            tracing::warn!("core did not stop in time");
                            return;
                        }
                        std::thread::sleep(Duration::from_millis(20));
                    }
                }
            }
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }

    pub fn handle(&self) -> Core {
        self.core.clone()
    }
}

/// Stack for the core's threads. The library builds a call's media engine
/// on the stack, at the end of a long chain of futures; with video that
/// overran the default 2 MiB and killed the process when a video call was
/// answered (live test, 2026-11-12). The pages are only touched when used.
const CORE_STACK: usize = 16 * 1024 * 1024;

/// Start the core thread. Storage is resolved immediately; watch the events.
pub fn start(paths: Paths) -> std::io::Result<(CoreThread, async_channel::Receiver<CoreEvent>)> {
    let (tx, rx) = mpsc::unbounded_channel();
    let (events_tx, events_rx) = async_channel::unbounded();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name("courier-core")
        .thread_stack_size(CORE_STACK)
        .enable_all()
        .build()?;
    let thread = std::thread::Builder::new()
        .name("courier-core".into())
        .stack_size(CORE_STACK)
        .spawn(move || {
            runtime.block_on(session::Actor::new(paths, events_tx).run(rx));
            // Background tasks (store flushes) get a moment to finish.
            runtime.shutdown_timeout(Duration::from_secs(2));
        })?;
    let core = Core { tx };
    Ok((
        CoreThread {
            core,
            thread: Some(thread),
        },
        events_rx,
    ))
}

impl Core {
    async fn ask<T>(&self, make: impl FnOnce(Reply<T>) -> Cmd) -> Result<T, CoreError> {
        let (tx, rx) = oneshot::channel();
        self.tx
            .send(make(tx))
            .map_err(|_| CoreError::Internal("the messaging core has stopped".into()))?;
        rx.await
            .map_err(|_| CoreError::Internal("the messaging core has stopped".into()))?
    }

    pub async fn session(&self) -> Result<SessionState, CoreError> {
        self.ask(Cmd::Session).await
    }

    pub async fn create_passphrase(&self, passphrase: String) -> Result<(), CoreError> {
        let p = zeroize::Zeroizing::new(passphrase);
        self.ask(|r| Cmd::CreatePassphrase(p, r)).await
    }

    pub async fn unlock(&self, passphrase: String) -> Result<(), CoreError> {
        let p = zeroize::Zeroizing::new(passphrase);
        self.ask(|r| Cmd::Unlock(p, r)).await
    }

    pub async fn use_ephemeral(&self) -> Result<(), CoreError> {
        self.ask(Cmd::UseEphemeral).await
    }

    pub async fn pair_with_phone(&self, phone: String) -> Result<(), CoreError> {
        self.ask(|r| Cmd::PairWithPhone(phone, r)).await
    }

    pub async fn retry(&self) -> Result<(), CoreError> {
        self.ask(Cmd::Retry).await
    }

    pub async fn logout(&self) -> Result<(), CoreError> {
        self.ask(Cmd::Logout).await
    }

    pub async fn reset(&self) -> Result<(), CoreError> {
        self.ask(Cmd::Reset).await
    }

    pub async fn chats(&self) -> Result<Vec<ChatSummary>, CoreError> {
        self.ask(Cmd::Chats).await
    }

    pub async fn mark_read(&self, chat: String) -> Result<(), CoreError> {
        self.ask(|r| Cmd::MarkRead(chat, r)).await
    }

    pub async fn messages(
        &self,
        chat: String,
        before: Option<i64>,
        limit: u32,
    ) -> Result<Vec<ChatMessage>, CoreError> {
        self.ask(|reply| Cmd::Messages {
            chat,
            before,
            limit,
            reply,
        })
        .await
    }

    pub async fn send_text(
        &self,
        chat: String,
        text: String,
        reply_to: Option<String>,
    ) -> Result<ChatMessage, CoreError> {
        self.ask(|reply| Cmd::SendText {
            chat,
            text,
            reply_to,
            reply,
        })
        .await
    }

    pub async fn react(&self, chat: String, id: String, emoji: String) -> Result<(), CoreError> {
        self.ask(|reply| Cmd::React {
            chat,
            id,
            emoji,
            reply,
        })
        .await
    }

    pub async fn edit(&self, chat: String, id: String, text: String) -> Result<(), CoreError> {
        self.ask(|reply| Cmd::Edit {
            chat,
            id,
            text,
            reply,
        })
        .await
    }

    pub async fn delete(
        &self,
        chat: String,
        id: String,
        for_everyone: bool,
    ) -> Result<(), CoreError> {
        self.ask(|reply| Cmd::Delete {
            chat,
            id,
            for_everyone,
            reply,
        })
        .await
    }

    pub async fn forward(
        &self,
        chat: String,
        id: String,
        to: Vec<String>,
    ) -> Result<(), CoreError> {
        self.ask(|reply| Cmd::Forward {
            chat,
            id,
            to,
            reply,
        })
        .await
    }

    /// Fire and forget: typing state is advisory.
    pub fn set_typing(&self, chat: String, composing: bool) {
        let _ = self.tx.send(Cmd::SetTyping { chat, composing });
    }

    pub async fn update_chat(&self, patch: ChatPatch) -> Result<(), CoreError> {
        self.ask(|reply| Cmd::UpdateChat(patch, reply)).await
    }

    pub async fn search(&self, query: String, limit: u32) -> Result<Vec<SearchHit>, CoreError> {
        self.ask(|reply| Cmd::Search {
            query,
            limit,
            reply,
        })
        .await
    }

    pub async fn contacts(&self) -> Result<Vec<Contact>, CoreError> {
        self.ask(Cmd::Contacts).await
    }

    /// The preview image an attachment carried, if any.
    pub async fn media_thumb(
        &self,
        chat: String,
        id: String,
    ) -> Result<Option<Vec<u8>>, CoreError> {
        self.ask(|reply| Cmd::MediaThumb { chat, id, reply }).await
    }

    /// The decrypted file, downloading it if needed.
    pub async fn media_file(&self, chat: String, id: String) -> Result<MediaFile, CoreError> {
        self.ask(|reply| Cmd::MediaFile { chat, id, reply }).await
    }

    pub async fn send_media(&self, req: SendMedia) -> Result<ChatMessage, CoreError> {
        self.ask(|reply| Cmd::SendMedia(Box::new(req), reply)).await
    }

    pub async fn cache_info(&self) -> Result<MediaCache, CoreError> {
        self.ask(Cmd::CacheInfo).await
    }

    pub async fn clear_cache(&self) -> Result<(), CoreError> {
        self.ask(Cmd::ClearCache).await
    }

    pub async fn call(&self) -> Result<Option<CallInfo>, CoreError> {
        self.ask(Cmd::CallGet).await
    }

    /// Place a call; with `video`, a video call.
    pub async fn call_start(
        &self,
        chat: String,
        io: AudioIo,
        video: Option<VideoIo>,
    ) -> Result<CallInfo, CoreError> {
        self.ask(|reply| Cmd::CallStart {
            chat,
            io,
            video,
            reply,
        })
        .await
    }

    /// Answer the ringing call. Without `video`, a video offer is answered
    /// as a voice call.
    pub async fn call_accept(&self, io: AudioIo, video: Option<VideoIo>) -> Result<(), CoreError> {
        self.ask(|reply| Cmd::CallAccept(io, video, reply)).await
    }

    /// Ask the other side to switch the voice call to video.
    pub async fn call_video_start(&self, io: VideoIo) -> Result<(), CoreError> {
        self.ask(|reply| Cmd::CallVideoStart(io, reply)).await
    }

    /// Accept (`Some`) or pass over (`None`) the other side's request for video.
    pub async fn call_video_answer(&self, io: Option<VideoIo>) -> Result<(), CoreError> {
        self.ask(|reply| Cmd::CallVideoAnswer(io, reply)).await
    }

    /// Tell the core what the shell now feeds into the video source, and
    /// whether the other side's picture is arriving (`watching`).
    pub async fn call_video_source(
        &self,
        source: courier_ipc::VideoSource,
        watching: bool,
    ) -> Result<(), CoreError> {
        self.ask(|reply| Cmd::CallVideoSource(source, watching, reply))
            .await
    }

    pub async fn call_decline(&self) -> Result<(), CoreError> {
        self.ask(Cmd::CallDecline).await
    }

    pub async fn call_hangup(&self) -> Result<(), CoreError> {
        self.ask(Cmd::CallHangup).await
    }

    pub fn call_mute(&self, muted: bool) {
        let _ = self.tx.send(Cmd::CallMute(muted));
    }

    pub async fn calls(&self, limit: u32) -> Result<Vec<CallRecord>, CoreError> {
        self.ask(|reply| Cmd::CallsList(limit, reply)).await
    }
}

/// Unix seconds now.
pub(crate) fn now() -> i64 {
    whatsapp_rust::wacore::time::now_secs_u64()
        .try_into()
        .unwrap_or(i64::MAX)
}

/// JIDs carry phone numbers: logs get a short, non-reversible tag instead (TD-008).
pub struct Redacted<'a>(pub &'a str);

impl std::fmt::Display for Redacted<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.0.hash(&mut h);
        let server = self.0.split_once('@').map_or("?", |(_, s)| s);
        write!(f, "#{:06x}@{server}", h.finish() & 0xff_ffff)
    }
}
