//! Courier messaging core: WhatsApp session, pairing and encrypted stores.
//!
//! No GTK here (TD-003). The core runs its own Tokio runtime on a dedicated
//! thread. Callers send commands through [`Core`] and receive [`CoreEvent`]s
//! on an `async-channel`, which any executor (the GLib main loop included)
//! can drain.

pub mod extract;
pub mod keys;
pub mod paths;
mod session;
pub mod store;

use courier_ipc::{ChatMessage, ChatSummary, MessageStatus, SessionState};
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
    /// Sum of unread counts over all chats, for the tray and launcher badge.
    Unread(u32),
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
        reply: Reply<ChatMessage>,
    },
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

/// Start the core thread. Storage is resolved immediately; watch the events.
pub fn start(paths: Paths) -> std::io::Result<(CoreThread, async_channel::Receiver<CoreEvent>)> {
    let (tx, rx) = mpsc::unbounded_channel();
    let (events_tx, events_rx) = async_channel::unbounded();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name("courier-core")
        .enable_all()
        .build()?;
    let thread = std::thread::Builder::new()
        .name("courier-core".into())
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

    pub async fn send_text(&self, chat: String, text: String) -> Result<ChatMessage, CoreError> {
        self.ask(|reply| Cmd::SendText { chat, text, reply }).await
    }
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
