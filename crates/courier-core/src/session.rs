//! The core actor: one task owns the session state, the stores and the bot.
//! Commands and protocol events are handled strictly in order, so store
//! writes see events in the order the library delivered them.

use courier_ipc::{ChatMessage, MessageKind, MessageStatus, QrCode, SessionState, Storage};
use std::{sync::Arc, time::Duration};
use tokio::sync::{mpsc, oneshot};
use whatsapp_rust::{
    Client, Jid,
    bot::{Bot, BotHandle, EventDelivery},
    pair_code::PairCodeOptions,
    store::{SqliteStore, SqliteStoreConfig},
    types::events::Event,
    types::presence::ReceiptType,
    wacore::store::device::DevicePropsOverride,
};
use zeroize::Zeroizing;

use crate::{
    Cmd, CoreError, CoreEvent, Notification,
    actions::{self, Ctx},
    background,
    calls::{self, CallCtx, Calls},
    extract,
    extract::Inbound,
    keys::{self, DbKey, KeyringError},
    media::{self, Downloads, Locks, MediaCtx, Reuploads},
    now,
    paths::{self, Paths, StoreFiles},
    store::{NewMessage, Store, StoreError, kind_label},
};

/// Device name shown in the phone's Linked devices list.
const DEVICE_OS: &str = "Courier (Linux)";
const SHUTDOWN_GRACE: Duration = Duration::from_secs(5);

struct Live {
    storage: Storage,
    files: StoreFiles,
    key: DbKey,
    store: Store,
    bot: Option<BotHandle>,
    client: Option<Arc<Client>>,
    /// Group names and profile photos; started once online.
    background: Option<tokio::task::JoinHandle<()>>,
}

pub(crate) struct Actor {
    paths: Paths,
    events: async_channel::Sender<CoreEvent>,
    state: SessionState,
    live: Option<Live>,
    /// Protocol events tagged with the bot generation that produced them.
    wa_tx: mpsc::UnboundedSender<(u64, Arc<Event>)>,
    wa_rx: mpsc::UnboundedReceiver<(u64, Arc<Event>)>,
    generation: u64,
    /// This account's bare JIDs: phone number first, then LID.
    own: Vec<String>,
    syncing: bool,
    pending_notice: Option<String>,
    media_locks: Locks,
    reuploads: Reuploads,
    downloads: Downloads,
    calls: Calls,
}

fn preview_text(kind: MessageKind, body: Option<String>) -> String {
    match (kind_label(kind), body) {
        (None, Some(text)) => text,
        (Some(label), Some(c)) if !c.is_empty() => format!("{label}: {c}"),
        (Some(label), _) => label.to_owned(),
        (None, None) => String::new(),
    }
}

async fn reaction_notification(
    store: &Store,
    chat: &str,
    target: &str,
    sender: &str,
    emoji: String,
    now: i64,
) -> Option<Notification> {
    let message = store.message(chat, target).await.ok().flatten()?;
    if !message.from_me || message.revoked {
        return None;
    }
    let meta = store.chat_meta(chat, now).await.ok().flatten()?;
    if meta.muted || meta.archived {
        return None;
    }
    let sender_name = if meta.is_group {
        let name = store.display(sender).await.ok().map(|(name, _)| name);
        Some(name.unwrap_or_else(|| crate::store::fallback_name(sender)))
    } else {
        None
    };
    Some(Notification {
        chat: chat.to_owned(),
        chat_name: meta.name,
        is_group: meta.is_group,
        sender_name,
        preview: preview_text(message.kind, message.text),
        count: 1,
        reaction: Some(emoji),
    })
}

fn not_ready(what: &str) -> CoreError {
    CoreError::NotReady(what.into())
}

fn internal(e: impl std::fmt::Display) -> CoreError {
    CoreError::Internal(e.to_string())
}

impl Actor {
    pub(crate) fn new(paths: Paths, events: async_channel::Sender<CoreEvent>) -> Self {
        let (wa_tx, wa_rx) = mpsc::unbounded_channel();
        Self {
            paths,
            events,
            state: SessionState::Starting,
            live: None,
            wa_tx,
            wa_rx,
            generation: 0,
            own: Vec::new(),
            syncing: false,
            pending_notice: None,
            media_locks: Locks::default(),
            reuploads: Reuploads::default(),
            downloads: Downloads::default(),
            calls: Calls::new(),
        }
    }

    fn emit(&self, event: CoreEvent) {
        let _ = self.events.try_send(event);
    }

    fn set_state(&mut self, state: SessionState) {
        if self.state != state {
            tracing::info!(state = state_name(&state), "session state");
            self.state = state.clone();
            self.emit(CoreEvent::Session(state));
        }
    }

    fn storage(&self) -> Option<Storage> {
        self.live.as_ref().map(|l| l.storage)
    }

    pub(crate) async fn run(mut self, mut cmds: mpsc::UnboundedReceiver<Cmd>) {
        // An ephemeral session from a crashed run must not linger.
        self.paths.ephemeral().wipe();
        self.boot().await;
        loop {
            tokio::select! {
                cmd = cmds.recv() => match cmd {
                    Some(Cmd::Shutdown(done)) => {
                        self.teardown(true).await;
                        let _ = done.send(());
                        break;
                    }
                    Some(cmd) => self.command(cmd).await,
                    None => {
                        self.teardown(true).await;
                        break;
                    }
                },
                Some((generation, event)) = self.wa_rx.recv() => {
                    if generation == self.generation {
                        self.protocol_event(&event).await;
                    }
                }
                Some(note) = self.calls.rx.recv() => {
                    if let Some(ctx) = self.call_ctx() {
                        self.calls.note(&ctx, note).await;
                    }
                }
            }
        }
    }

    // ---- Storage ---------------------------------------------------------

    /// Find the key and open the stores, or stop at the state that needs the user.
    async fn boot(&mut self) {
        self.set_state(SessionState::Starting);
        let saved = self.paths.saved();
        if keys::salt_exists(&self.paths.salt()) {
            self.set_state(SessionState::Locked { error: None });
            return;
        }
        match keys::keyring_load().await {
            Ok(Some(key)) => self.open(Storage::Keyring, saved, key).await,
            Ok(None) if saved.exist() => self.set_state(SessionState::KeyUnavailable {
                keyring_reachable: true,
            }),
            Ok(None) => match keys::keyring_create().await {
                Ok(key) => self.open(Storage::Keyring, saved, key).await,
                Err(e) => self.set_state(SessionState::Failed {
                    message: format!("Couldn't save a key in the keyring: {e}."),
                }),
            },
            Err(KeyringError::Unavailable) if saved.exist() => {
                self.set_state(SessionState::KeyUnavailable {
                    keyring_reachable: false,
                })
            }
            Err(KeyringError::Unavailable) => self.set_state(SessionState::NeedsStorage),
            Err(e @ KeyringError::Refused(_)) => self.set_state(SessionState::Failed {
                message: format!("Couldn't open the keyring: {e}. Unlock it, then try again."),
            }),
        }
    }

    async fn open(&mut self, storage: Storage, files: StoreFiles, key: DbKey) {
        if let Err(e) = paths::ensure_private_dir(&files.dir) {
            self.set_state(SessionState::Failed {
                message: format!("Couldn't create the data folder: {e}."),
            });
            return;
        }
        let store = match Store::open(&files.chats_db, &key).await {
            Ok(store) => store,
            Err(StoreError::WrongKey) if storage == Storage::Passphrase => {
                self.set_state(SessionState::Locked {
                    error: Some("That passphrase doesn't unlock your data.".into()),
                });
                return;
            }
            Err(StoreError::WrongKey) => {
                self.set_state(SessionState::KeyUnavailable {
                    keyring_reachable: true,
                });
                return;
            }
            Err(e) => {
                tracing::error!(error = %e, "chat store failed to open");
                self.set_state(SessionState::Failed {
                    message: "Couldn't open the chat database.".into(),
                });
                return;
            }
        };
        match store.cipher_version().await {
            Ok(v) if !v.is_empty() => {}
            _ => {
                // Never write chats unencrypted (SECURITY.md rule 5).
                self.set_state(SessionState::Failed {
                    message: "This build lacks database encryption (SQLCipher).".into(),
                });
                return;
            }
        }
        self.live = Some(Live {
            storage,
            files,
            key,
            store,
            bot: None,
            client: None,
            background: None,
        });
        self.emit(CoreEvent::ChatsReset);
        self.emit_unread().await;
        self.start_bot().await;
    }

    async fn start_bot(&mut self) {
        let Some(live) = self.live.as_mut() else {
            return;
        };
        let pragma = live.key.pragma_value();
        let config = SqliteStoreConfig::default().with_connection_init(move |conn| {
            use diesel::RunQueryDsl;
            diesel::sql_query(format!("PRAGMA key = {};", pragma.as_str())).execute(conn)?;
            diesel::sql_query("SELECT count(*) FROM sqlite_master;").execute(conn)?;
            Ok(())
        });
        let path = live.files.session_db.to_string_lossy().into_owned();
        let backend = match SqliteStore::with_config(&path, config).await {
            Ok(backend) => backend,
            Err(e) => {
                tracing::error!(error = %e, "session store failed to open");
                let message = if live.storage == Storage::Passphrase {
                    "Couldn't open the session database with this passphrase."
                } else {
                    "Couldn't open the session database."
                };
                self.set_state(SessionState::Failed {
                    message: message.into(),
                });
                return;
            }
        };
        paths::restrict_files(&live.files);

        self.generation += 1;
        let generation = self.generation;
        let tx = self.wa_tx.clone();
        let mut props = DevicePropsOverride::new();
        props.os = Some(DEVICE_OS.into());
        let built = Bot::builder()
            .with_backend(backend)
            .with_device_props(props)
            // In-order delivery; the forwarder never blocks, so the mailbox never fills.
            .with_event_delivery(EventDelivery::Ordered { capacity: 8192 })
            .on_event(move |event, _client| {
                let tx = tx.clone();
                async move {
                    let _ = tx.send((generation, event));
                }
            })
            .build()
            .await;
        let bot = match built {
            Ok(bot) => bot,
            Err(e) => {
                tracing::error!(error = %e, "client failed to start");
                self.set_state(SessionState::Failed {
                    message: "The WhatsApp client failed to start.".into(),
                });
                return;
            }
        };
        let storage = live.storage;
        let handle = bot.spawn();
        live.client = Some(handle.client());
        live.bot = Some(handle);
        self.set_state(SessionState::Connecting {
            storage,
            syncing: false,
        });
    }

    /// Stop the bot and close the stores. `final_` also wipes an ephemeral session.
    async fn teardown(&mut self, final_: bool) {
        self.generation += 1;
        let ctx = self.call_ctx();
        self.calls.shutdown(ctx.as_ref()).await;
        let Some(mut live) = self.live.take() else {
            return;
        };
        if let Some(task) = live.background.take() {
            task.abort();
        }
        if let Some(bot) = live.bot.take()
            && tokio::time::timeout(SHUTDOWN_GRACE, bot.shutdown())
                .await
                .is_err()
        {
            tracing::warn!("client did not stop in time");
        }
        live.store.close().await;
        if final_ && live.storage == Storage::Ephemeral {
            live.files.wipe();
        }
    }

    /// Unlinked (by the user or the phone): delete local data, pair again.
    async fn relink(&mut self, notice: Option<String>) {
        let Some(live) = self.live.as_mut() else {
            return;
        };
        let storage = live.storage;
        let files = live.files.clone();
        // Keyring and passphrase keep their key: the keyring item and the salt
        // stay valid. An ephemeral session starts over with a fresh one.
        let key = std::mem::replace(&mut live.key, DbKey::random());
        let key = if storage == Storage::Ephemeral {
            DbKey::random()
        } else {
            key
        };
        self.teardown(false).await;
        files.wipe();
        self.own.clear();
        self.syncing = false;
        self.emit(CoreEvent::ChatsReset);
        self.emit(CoreEvent::Unread(0));
        // Shown with the first QR code of the new pairing.
        self.pending_notice = notice;
        self.open(storage, files, key).await;
    }

    async fn emit_unread(&self) {
        if let Some(live) = &self.live
            && let Ok(n) = live.store.total_unread(now()).await
        {
            self.emit(CoreEvent::Unread(n));
        }
    }

    async fn emit_chats(&self, jids: &[String]) {
        if jids.is_empty() {
            return;
        }
        if let Some(live) = &self.live {
            match live.store.chats(Some(jids)).await {
                Ok(chats) => self.emit(CoreEvent::ChatsUpdated(chats)),
                Err(e) => tracing::warn!(error = %e, "could not read chats"),
            }
        }
    }

    // ---- Commands --------------------------------------------------------

    async fn command(&mut self, cmd: Cmd) {
        match cmd {
            Cmd::Session(reply) => {
                let _ = reply.send(Ok(self.state.clone()));
            }
            Cmd::CreatePassphrase(passphrase, reply) => {
                let result = self.create_passphrase(passphrase).await;
                let _ = reply.send(result);
            }
            Cmd::Unlock(passphrase, reply) => {
                let result = self.unlock(passphrase).await;
                let _ = reply.send(result);
            }
            Cmd::UseEphemeral(reply) => {
                let result = if matches!(
                    self.state,
                    SessionState::NeedsStorage | SessionState::KeyUnavailable { .. }
                ) {
                    let files = self.paths.ephemeral();
                    files.wipe();
                    self.open(Storage::Ephemeral, files, DbKey::random()).await;
                    Ok(())
                } else {
                    Err(not_ready("Storage is already set up."))
                };
                let _ = reply.send(result);
            }
            Cmd::PairWithPhone(phone, reply) => {
                let result = self.pair_with_phone(phone).await;
                let _ = reply.send(result);
            }
            Cmd::Retry(reply) => {
                let result = self.retry().await;
                let _ = reply.send(result);
            }
            Cmd::Logout(reply) => {
                let result = self.logout().await;
                let _ = reply.send(result);
            }
            Cmd::Reset(reply) => {
                let result = if matches!(
                    self.state,
                    SessionState::KeyUnavailable { .. }
                        | SessionState::Failed { .. }
                        | SessionState::Locked { .. }
                ) {
                    self.teardown(false).await;
                    self.paths.saved().wipe();
                    let _ = std::fs::remove_file(self.paths.salt());
                    keys::keyring_delete().await;
                    self.emit(CoreEvent::ChatsReset);
                    self.emit(CoreEvent::Unread(0));
                    self.boot().await;
                    Ok(())
                } else {
                    Err(not_ready("There is nothing to reset."))
                };
                let _ = reply.send(result);
            }
            Cmd::Chats(reply) => {
                let result = match &self.live {
                    Some(live) => live.store.chats(None).await.map_err(internal),
                    None => Ok(Vec::new()),
                };
                let _ = reply.send(result);
            }
            Cmd::Messages {
                chat,
                before,
                limit,
                reply,
            } => {
                let result = match &self.live {
                    Some(live) => live
                        .store
                        .messages(&chat, before, limit)
                        .await
                        .map_err(internal),
                    None => Ok(Vec::new()),
                };
                let _ = reply.send(result);
            }
            Cmd::MarkRead(chat, reply) => {
                let Some(live) = &self.live else {
                    let _ = reply.send(Err(not_ready("Courier is not linked.")));
                    return;
                };
                let (store, client, events) =
                    (live.store.clone(), live.client.clone(), self.events.clone());
                tokio::spawn(async move {
                    let _ = reply.send(actions::mark_read(store, client, events, chat).await);
                });
            }
            Cmd::SendText {
                chat,
                text,
                reply_to,
                reply,
            } => self.spawn(reply, move |ctx| {
                actions::send_text(ctx, chat, text, reply_to)
            }),
            Cmd::React {
                chat,
                id,
                emoji,
                reply,
            } => self.spawn(reply, move |ctx| actions::react(ctx, chat, id, emoji)),
            Cmd::Edit {
                chat,
                id,
                text,
                reply,
            } => self.spawn(reply, move |ctx| actions::edit(ctx, chat, id, text)),
            Cmd::Delete {
                chat,
                id,
                for_everyone,
                reply,
            } => self.spawn(reply, move |ctx| {
                actions::delete(ctx, chat, id, for_everyone)
            }),
            Cmd::Forward {
                chat,
                id,
                to,
                reply,
            } => self.spawn(reply, move |ctx| actions::forward(ctx, chat, id, to)),
            Cmd::UpdateChat(patch, reply) => {
                self.spawn(reply, move |ctx| actions::update_chat(ctx, patch))
            }
            Cmd::SetTyping { chat, composing } => {
                if let Ok(ctx) = self.ctx() {
                    tokio::spawn(actions::set_typing(ctx.client, chat, composing));
                }
            }
            Cmd::Search {
                query,
                limit,
                reply,
            } => {
                let result = match &self.live {
                    Some(live) => live.store.search(&query, limit).await.map_err(internal),
                    None => Ok(Vec::new()),
                };
                let _ = reply.send(result);
            }
            Cmd::MediaThumb { chat, id, reply } => {
                let result = match &self.live {
                    Some(live) => Ok(media::thumb(&live.store, &chat, &id).await),
                    None => Ok(None),
                };
                let _ = reply.send(result);
            }
            Cmd::MediaFile { chat, id, reply } => match self.media_ctx() {
                Ok(ctx) => {
                    tokio::spawn(async move {
                        let _ = reply.send(media::file(ctx, chat, id).await);
                    });
                }
                Err(e) => {
                    let _ = reply.send(Err(e));
                }
            },
            Cmd::SendMedia(req, reply) => match (self.ctx(), self.media_ctx()) {
                (Ok(_), Ok(ctx)) => {
                    tokio::spawn(async move {
                        let _ = reply.send(media::send(ctx, *req).await);
                    });
                }
                (Err(e), _) | (_, Err(e)) => {
                    let _ = reply.send(Err(e));
                }
            },
            Cmd::CacheInfo(reply) => {
                let result = self.media_ctx().map(|ctx| media::usage(&ctx.dir));
                let _ = reply.send(result);
            }
            Cmd::ClearCache(reply) => {
                let result = match self.media_ctx() {
                    Ok(ctx) => media::clear(&ctx).await,
                    Err(e) => Err(e),
                };
                let _ = reply.send(result);
            }
            Cmd::CallGet(reply) => {
                let _ = reply.send(Ok(self.calls.info()));
            }
            Cmd::CallStart {
                chat,
                io,
                video,
                reply,
            } => {
                let result = match (self.ctx(), self.call_ctx()) {
                    (Ok(_), Some(ctx)) => self.calls.start(&ctx, chat, io, video).await,
                    (Err(e), _) => Err(e),
                    (_, None) => Err(not_ready("Courier is not connected.")),
                };
                let _ = reply.send(result);
            }
            Cmd::CallAccept(io, video, reply) => {
                let result = match self.call_ctx() {
                    Some(ctx) => self.calls.accept(&ctx, io, video).await,
                    None => Err(not_ready("Courier is not connected.")),
                };
                let _ = reply.send(result);
            }
            Cmd::CallVideoStart(io, reply) => {
                let result = match self.call_ctx() {
                    Some(ctx) => self.calls.video_start(&ctx, io).await,
                    None => Err(not_ready("Courier is not connected.")),
                };
                let _ = reply.send(result);
            }
            Cmd::CallVideoAnswer(io, reply) => {
                let result = match self.call_ctx() {
                    Some(ctx) => self.calls.video_answer(&ctx, io).await,
                    None => Err(not_ready("Courier is not connected.")),
                };
                let _ = reply.send(result);
            }
            Cmd::CallVideoSource(source, watching, reply) => {
                let result = match self.call_ctx() {
                    Some(ctx) => self.calls.video_source(&ctx, source, watching).await,
                    None => Err(not_ready("Courier is not connected.")),
                };
                let _ = reply.send(result);
            }
            Cmd::CallDecline(reply) => {
                let result = match self.call_ctx() {
                    Some(ctx) => self.calls.decline(&ctx).await,
                    None => Err(not_ready("Courier is not connected.")),
                };
                let _ = reply.send(result);
            }
            Cmd::CallHangup(reply) => {
                let result = match self.call_ctx() {
                    Some(ctx) => self.calls.hangup(&ctx).await,
                    None => Ok(()),
                };
                let _ = reply.send(result);
            }
            Cmd::CallMute(muted) => self.calls.mute(muted, &self.events),
            Cmd::CallsList(limit, reply) => {
                let result = match &self.live {
                    Some(live) => live.store.calls(limit).await.map_err(internal),
                    None => Ok(Vec::new()),
                };
                let _ = reply.send(result);
            }
            Cmd::Contacts(reply) => {
                let result = match &self.live {
                    Some(live) => live.store.contacts().await.map_err(internal),
                    None => Ok(Vec::new()),
                };
                let _ = reply.send(result);
            }
            Cmd::Shutdown(_) => unreachable!("handled in run"),
        }
    }

    async fn create_passphrase(&mut self, passphrase: Zeroizing<String>) -> Result<(), CoreError> {
        if self.state != SessionState::NeedsStorage {
            return Err(not_ready("A passphrase can only be set on first start."));
        }
        let salt = self.paths.salt();
        let key = tokio::task::spawn_blocking(move || keys::passphrase_create(&salt, &passphrase))
            .await
            .map_err(internal)?
            .map_err(|e| CoreError::Internal(format!("Couldn't save the passphrase salt: {e}")))?;
        self.open(Storage::Passphrase, self.paths.saved(), key)
            .await;
        Ok(())
    }

    async fn unlock(&mut self, passphrase: Zeroizing<String>) -> Result<(), CoreError> {
        if !matches!(self.state, SessionState::Locked { .. }) {
            return Err(not_ready("Courier is already unlocked."));
        }
        let salt = self.paths.salt();
        let key = tokio::task::spawn_blocking(move || keys::passphrase_derive(&salt, &passphrase))
            .await
            .map_err(internal)?
            .map_err(|e| CoreError::Internal(format!("Couldn't read the passphrase salt: {e}")))?;
        self.open(Storage::Passphrase, self.paths.saved(), key)
            .await;
        match &self.state {
            SessionState::Locked { error: Some(e) } => Err(CoreError::Invalid(e.clone())),
            _ => Ok(()),
        }
    }

    async fn pair_with_phone(&mut self, phone: String) -> Result<(), CoreError> {
        let SessionState::Pairing { .. } = self.state else {
            return Err(not_ready("Courier is not waiting to be linked."));
        };
        let Some(client) = self.live.as_ref().and_then(|l| l.client.clone()) else {
            return Err(not_ready("The client is not running."));
        };
        let options = PairCodeOptions {
            phone_number: phone.trim_start_matches('+').to_owned(),
            ..Default::default()
        };
        // The code itself arrives as a PairingCode event.
        match client.pair_with_code(options).await {
            Ok(_) => Ok(()),
            Err(e) => {
                tracing::warn!(error = %e, "pair code request failed");
                Err(CoreError::Failed(
                    "WhatsApp didn't issue a code for that number. Check the country code and try again."
                        .into(),
                ))
            }
        }
    }

    async fn retry(&mut self) -> Result<(), CoreError> {
        match &self.state {
            SessionState::Failed { .. } | SessionState::KeyUnavailable { .. } => {
                self.teardown(false).await;
                self.boot().await;
                Ok(())
            }
            SessionState::Pairing { qr: None, .. } | SessionState::Offline { .. } => {
                let Some(client) = self.live.as_ref().and_then(|l| l.client.clone()) else {
                    return Err(not_ready("The client is not running."));
                };
                client
                    .enable_auto_reconnect
                    .store(true, std::sync::atomic::Ordering::Relaxed);
                client.reconnect().await;
                Ok(())
            }
            _ => Err(not_ready("Nothing to retry right now.")),
        }
    }

    async fn logout(&mut self) -> Result<(), CoreError> {
        match self.live.as_ref().and_then(|l| l.client.clone()) {
            // The library dispatches LoggedOut, which relinks.
            Some(client) => {
                client.logout().await;
                Ok(())
            }
            None => Err(not_ready("Courier is not linked.")),
        }
    }

    /// Context for a network action; only while connected (or reconnecting).
    fn ctx(&self) -> Result<Ctx, CoreError> {
        let ready = matches!(
            self.state,
            SessionState::Online { .. } | SessionState::Offline { retrying: true, .. }
        );
        match (&self.live, ready) {
            (Some(live), true) => match &live.client {
                Some(client) => Ok(Ctx {
                    store: live.store.clone(),
                    client: client.clone(),
                    events: self.events.clone(),
                    own: self.own.clone(),
                }),
                None => Err(not_ready("Courier is not connected.")),
            },
            _ => Err(not_ready("Courier is not connected.")),
        }
    }

    fn call_ctx(&self) -> Option<CallCtx> {
        let live = self.live.as_ref()?;
        Some(CallCtx {
            client: live.client.clone()?,
            store: live.store.clone(),
            events: self.events.clone(),
        })
    }

    /// Media work needs the stores, and the client only to download.
    fn media_ctx(&self) -> Result<MediaCtx, CoreError> {
        let live = self
            .live
            .as_ref()
            .ok_or_else(|| not_ready("Courier is not linked."))?;
        Ok(MediaCtx {
            store: live.store.clone(),
            client: live.client.clone(),
            events: self.events.clone(),
            dir: self.paths.media(live.storage == Storage::Ephemeral),
            locks: self.media_locks.clone(),
            reuploads: self.reuploads.clone(),
            downloads: self.downloads.clone(),
        })
    }

    /// Run an action in its own task and answer when it finishes.
    fn spawn<T, F, Fut>(&self, reply: oneshot::Sender<Result<T, CoreError>>, f: F)
    where
        T: Send + 'static,
        F: FnOnce(Ctx) -> Fut,
        Fut: std::future::Future<Output = Result<T, CoreError>> + Send + 'static,
    {
        match self.ctx() {
            Ok(ctx) => {
                let fut = f(ctx);
                tokio::spawn(async move {
                    let _ = reply.send(fut.await);
                });
            }
            Err(e) => {
                let _ = reply.send(Err(e));
            }
        }
    }

    fn own_from_client(&mut self) {
        let Some(client) = self.live.as_ref().and_then(|l| l.client.clone()) else {
            return;
        };
        let own: Vec<String> = [client.pn(), client.lid()]
            .into_iter()
            .flatten()
            .map(|j| extract::bare(&j))
            .collect();
        if !own.is_empty() {
            self.own = own;
        }
    }

    fn start_background(&mut self) {
        let ephemeral = self.storage() == Some(Storage::Ephemeral);
        let dir = self.paths.avatars(ephemeral);
        let events = self.events.clone();
        let Some(live) = self.live.as_mut() else {
            return;
        };
        if live.background.is_some() {
            return;
        }
        let Some(client) = live.client.clone() else {
            return;
        };
        live.background = Some(tokio::spawn(background::run(
            live.store.clone(),
            client,
            events,
            dir,
        )));
    }

    // ---- Protocol events ---------------------------------------------------

    async fn protocol_event(&mut self, event: &Event) {
        let Some(storage) = self.storage() else {
            return;
        };
        match event {
            Event::PairingQrCode(qr) => {
                // A fresh code keeps the notice (unlinked, failed attempt) on screen.
                let (phone_code, error) = match &self.state {
                    SessionState::Pairing {
                        phone_code, error, ..
                    } => (phone_code.clone(), error.clone()),
                    _ => (None, self.pending_notice.take()),
                };
                self.set_state(SessionState::Pairing {
                    storage,
                    qr: render_qr(&qr.code, qr.timeout),
                    phone_code,
                    error,
                });
            }
            Event::PairingCode(code) => {
                let qr = match &self.state {
                    SessionState::Pairing { qr, .. } => qr.clone(),
                    _ => None,
                };
                self.set_state(SessionState::Pairing {
                    storage,
                    qr,
                    phone_code: Some(code.code.clone()),
                    error: None,
                });
            }
            Event::PairingCodeError(e) => {
                tracing::warn!(error = %e.error, "pair code rejected");
                self.pairing_error(
                    "WhatsApp rejected the code request. Wait a moment, then try again.",
                );
            }
            Event::PairError(e) => {
                tracing::warn!(error = %e.error, "pairing failed");
                self.pairing_error("Linking failed. Scan a new code to try again.");
            }
            Event::QrScannedWithoutMultidevice(_) => {
                self.pairing_error(
                    "Your phone's WhatsApp needs an update before it can link devices.",
                );
            }
            Event::PairingQrCodesExhausted(_) => {
                self.set_state(SessionState::Pairing {
                    storage,
                    qr: None,
                    phone_code: None,
                    error: None,
                });
            }
            Event::PairSuccess(ok) => {
                self.pending_notice = None;
                self.own = vec![extract::bare(&ok.id), extract::bare(&ok.lid)];
                self.syncing = true;
                self.set_state(SessionState::Connecting {
                    storage,
                    syncing: true,
                });
            }
            Event::Connected(_) => {
                self.own_from_client();
                self.set_state(SessionState::Online {
                    storage,
                    syncing: self.syncing,
                });
                self.start_background();
            }
            Event::Disconnected(d) => {
                tracing::info!(reason = ?d.reason, "disconnected");
                if matches!(
                    self.state,
                    SessionState::Online { .. } | SessionState::Connecting { .. }
                ) {
                    self.set_state(SessionState::Offline {
                        storage,
                        retrying: true,
                        reason: "Connection lost. Reconnecting…".into(),
                    });
                }
            }
            Event::ConnectFailure(f) => {
                tracing::warn!(reason = ?f.reason, "connect failure");
                if !matches!(self.state, SessionState::Pairing { .. }) {
                    self.set_state(SessionState::Offline {
                        storage,
                        retrying: true,
                        reason: "Couldn't reach WhatsApp. Retrying…".into(),
                    });
                }
            }
            Event::StreamError(e) => {
                tracing::warn!(code = %e.code, "stream error");
            }
            Event::StreamReplaced(_) => {
                self.set_state(SessionState::Offline {
                    storage,
                    retrying: false,
                    reason: "This session was opened somewhere else.".into(),
                });
            }
            Event::LoggedOut(out) => {
                tracing::info!(reason = ?out.reason, "logged out");
                self.relink(Some(
                    "This computer was unlinked. Scan the code to link it again.".into(),
                ))
                .await;
            }
            Event::TemporaryBan(ban) => {
                self.set_state(SessionState::Banned {
                    reason: ban
                        .message
                        .clone()
                        .unwrap_or_else(|| format!("{:?}", ban.code)),
                    expires_in: u32::try_from(ban.expire.num_seconds()).ok(),
                });
            }
            Event::ClientOutdated(_) => self.set_state(SessionState::Outdated),
            // The library asks the sender to send it again. Its own log of this
            // is off, because it also reports repeats (see LOG_FILTER).
            Event::UndecryptableMessage(m) => {
                let chat = extract::bare(&m.info.source.chat);
                tracing::warn!(chat = %crate::Redacted(&chat), "a message couldn't be decrypted yet");
            }
            Event::Messages(batch) => self.ingest_live(batch).await,
            Event::Receipt(receipt) => self.receipt(receipt).await,
            Event::MarkChatAsReadUpdate(update) => {
                if update.action.read == Some(true) {
                    let chat = self.canonical(&extract::bare(&update.jid)).await;
                    self.clear_unread(&chat).await;
                }
            }
            Event::ArchiveUpdate(u) => {
                let chat = self.canonical(&extract::bare(&u.jid)).await;
                self.chat_flags(&chat, u.action.archived, None, None).await;
            }
            Event::PinUpdate(u) => {
                let chat = self.canonical(&extract::bare(&u.jid)).await;
                self.chat_flags(&chat, None, u.action.pinned, None).await;
            }
            Event::MuteUpdate(u) => {
                let chat = self.canonical(&extract::bare(&u.jid)).await;
                let until = match (u.action.muted, u.action.mute_end_timestamp) {
                    (Some(false), _) => 0,
                    (_, Some(ts)) => normalize_mute(ts),
                    (Some(true), None) => -1,
                    (None, None) => return,
                };
                self.chat_flags(&chat, None, None, Some(until)).await;
            }
            Event::DeleteMessageForMeUpdate(u) => {
                let chat = self.canonical(&extract::bare(&u.chat_jid)).await;
                if let Some(live) = &self.live
                    && live
                        .store
                        .delete_message(&chat, &u.message_id)
                        .await
                        .unwrap_or(false)
                {
                    self.emit(CoreEvent::MessagesRemoved {
                        chat: chat.clone(),
                        ids: vec![u.message_id.clone()],
                    });
                    self.emit_chats(&[chat]).await;
                }
            }
            Event::ChatPresence(p) => {
                let chat = self.canonical(&extract::bare(&p.source.chat)).await;
                let sender = self.canonical(&extract::bare(&p.source.sender)).await;
                if p.source.is_from_me {
                    return;
                }
                let sender_name = match &self.live {
                    Some(live) => live
                        .store
                        .chats(Some(std::slice::from_ref(&sender)))
                        .await
                        .ok()
                        .and_then(|c| c.into_iter().next())
                        .map(|c| c.name),
                    None => None,
                };
                self.emit(CoreEvent::Typing {
                    chat,
                    sender,
                    sender_name,
                    composing: matches!(
                        p.state,
                        whatsapp_rust::types::presence::ChatPresence::Composing
                    ),
                });
            }
            Event::GroupUpdate(g) => {
                // Subject changes and the like: refetch the name in the background.
                let jid = extract::bare(&g.group_jid);
                if let Ok(ctx) = self.ctx() {
                    tokio::spawn(async move {
                        let Ok(parsed) = jid.parse::<Jid>() else {
                            return;
                        };
                        if let Ok(meta) = ctx.client.groups().get_metadata(&parsed).await
                            && ctx
                                .store
                                .set_chat_name(&jid, &meta.subject)
                                .await
                                .unwrap_or(false)
                            && let Ok(chats) = ctx.store.chats(Some(&[jid])).await
                        {
                            let _ = ctx.events.try_send(CoreEvent::ChatsUpdated(chats));
                        }
                    });
                }
            }
            Event::ContactUpdate(update) => self.contact_name(update).await,
            Event::PushNameUpdate(update) => {
                if let Some(live) = &self.live {
                    let jid = extract::bare(&update.jid);
                    let _ = live.store.set_contact(&jid, &update.new_push_name).await;
                }
            }
            Event::HistorySync(sync) => self.ingest_history(sync).await,
            Event::IncomingCall(ic) => {
                let peer = self.canonical(&calls::peer_of(ic)).await;
                if let Some(ctx) = self.call_ctx() {
                    self.calls.signal(&ctx, ic, peer).await;
                }
            }
            Event::CallEndedElsewhere(e) => {
                if let Some(ctx) = self.call_ctx() {
                    self.calls.elsewhere(&ctx, &e.call_id).await;
                }
            }
            Event::OfflineSyncCompleted(_) => {
                self.syncing = false;
                if let SessionState::Online { storage, .. } = self.state {
                    self.set_state(SessionState::Online {
                        storage,
                        syncing: false,
                    });
                }
            }
            _ => {}
        }
    }

    fn pairing_error(&mut self, message: &str) {
        let Some(storage) = self.storage() else {
            return;
        };
        let (qr, phone_code) = match &self.state {
            SessionState::Pairing { qr, phone_code, .. } => (qr.clone(), phone_code.clone()),
            _ => (None, None),
        };
        self.set_state(SessionState::Pairing {
            storage,
            qr,
            phone_code,
            error: Some(message.into()),
        });
    }

    /// The phone-number JID for a LID when known.
    async fn canonical(&self, jid: &str) -> String {
        match &self.live {
            Some(live) => live
                .store
                .canonical(jid)
                .await
                .unwrap_or_else(|_| jid.to_owned()),
            None => jid.to_owned(),
        }
    }

    /// Learn a LID/phone-number pair; a merge reloads the chat list.
    async fn alias(&self, a: Option<&str>, b: Option<&str>) {
        let (Some(a), Some(b), Some(live)) = (a, b, &self.live) else {
            return;
        };
        let (lid, pn) = if a.ends_with("@lid") { (a, b) } else { (b, a) };
        if live.store.set_alias(lid, pn).await.unwrap_or(false) {
            self.emit(CoreEvent::ChatsReset);
        }
    }

    async fn chat_flags(
        &self,
        chat: &str,
        archived: Option<bool>,
        pinned: Option<bool>,
        muted_until: Option<i64>,
    ) {
        let Some(live) = &self.live else { return };
        if live
            .store
            .set_chat_flags(chat, archived, pinned, muted_until)
            .await
            .unwrap_or(false)
        {
            self.emit_chats(&[chat.to_owned()]).await;
            self.emit_unread().await;
        }
    }

    async fn ingest_live(&mut self, batch: &whatsapp_rust::types::events::MessageBatch) {
        if self.live.is_none() {
            return;
        }
        let mut ops = Vec::with_capacity(batch.messages.len());
        for inbound in batch.messages.iter() {
            let info = &inbound.info;
            let src = &info.source;
            // Addressing can name a person by LID with the phone number alongside.
            let sender_alt = src.sender_alt.as_ref().map(extract::bare);
            let recipient_alt = src.recipient_alt.as_ref().map(extract::bare);
            self.alias(Some(&extract::bare(&src.sender)), sender_alt.as_deref())
                .await;
            if !src.is_group {
                self.alias(Some(&extract::bare(&src.chat)), recipient_alt.as_deref())
                    .await;
            }
            let Some(live) = &self.live else { return };
            if !src.is_from_me && !info.push_name.is_empty() {
                let sender = self.canonical(&extract::bare(&src.sender)).await;
                let _ = live.store.set_contact(&sender, &info.push_name).await;
            }
            if let Some(op) = extract::from_live(&inbound.message, info, &self.own) {
                ops.push(op);
            }
        }
        self.apply(ops, true).await;
    }

    /// Apply inbound operations and announce what changed. `live` marks real-time
    /// traffic, which counts as unread and may notify.
    async fn apply(&mut self, ops: Vec<Inbound>, live_traffic: bool) {
        let Some(live) = &self.live else { return };
        let store = live.store.clone();
        let mut rows = Vec::new();
        let mut updated: Vec<(String, String)> = Vec::new();
        let mut touched: Vec<String> = Vec::new();
        for op in ops {
            match op {
                Inbound::Message(mut m) => {
                    m.chat = self.canonical(&m.chat).await;
                    m.sender = self.canonical(&m.sender).await;
                    if let Some(q) = m.quote.as_mut()
                        && let Some(s) = q.sender.as_mut()
                    {
                        *s = self.canonical(s).await;
                    }
                    rows.push(*m);
                }
                Inbound::Edit { chat, id, body } => {
                    let chat = self.canonical(&chat).await;
                    if store
                        .apply_edit(&chat, &id, body.as_deref())
                        .await
                        .unwrap_or(false)
                    {
                        touched.push(chat.clone());
                        updated.push((chat, id));
                    }
                }
                Inbound::Revoke { chat, id } => {
                    let chat = self.canonical(&chat).await;
                    if store.revoke(&chat, &id).await.unwrap_or(false) {
                        touched.push(chat.clone());
                        updated.push((chat, id));
                    }
                }
                Inbound::Reaction {
                    chat,
                    target,
                    sender,
                    emoji,
                    ts,
                } => {
                    let chat = self.canonical(&chat).await;
                    let sender = self.canonical(&sender).await;
                    if store
                        .set_reaction(&chat, &target, &sender, &emoji, ts)
                        .await
                        .unwrap_or(false)
                    {
                        if live_traffic && !emoji.is_empty() && sender != crate::store::ME {
                            self.notify_reaction(&store, &chat, &target, &sender, emoji)
                                .await;
                        }
                        updated.push((chat, target));
                    }
                }
            }
        }

        if !rows.is_empty() {
            match store.insert_messages(&rows, live_traffic).await {
                Ok((added, chats)) => {
                    let mut messages: Vec<ChatMessage> = Vec::with_capacity(added.len());
                    for m in &added {
                        if let Ok(Some(msg)) = store.message(&m.chat, &m.id).await {
                            messages.push(msg);
                        }
                    }
                    if live_traffic {
                        self.notify(&store, &added).await;
                    }
                    if !messages.is_empty() {
                        self.emit(CoreEvent::MessagesAdded(messages));
                    }
                    touched.extend(chats);
                }
                Err(e) => tracing::error!(error = %e, "could not store messages"),
            }
        }
        if !updated.is_empty() {
            let mut messages = Vec::new();
            for (chat, id) in updated {
                if let Ok(Some(m)) = store.message(&chat, &id).await
                    && !messages
                        .iter()
                        .any(|x: &ChatMessage| x.chat == m.chat && x.id == m.id)
                {
                    messages.push(m);
                }
            }
            self.emit(CoreEvent::MessagesUpdated(messages));
        }
        touched.sort();
        touched.dedup();
        self.emit_chats(&touched).await;
        self.emit_unread().await;
    }

    /// One notification per chat for new incoming messages, unless muted or archived.
    async fn notify(&self, store: &Store, added: &[NewMessage]) {
        let mut per_chat: Vec<(&str, Vec<&NewMessage>)> = Vec::new();
        for m in added.iter().filter(|m| !m.from_me) {
            match per_chat.iter_mut().find(|(c, _)| *c == m.chat) {
                Some((_, list)) => list.push(m),
                None => per_chat.push((&m.chat, vec![m])),
            }
        }
        let now = now();
        for (chat, list) in per_chat {
            let Ok(Some(meta)) = store.chat_meta(chat, now).await else {
                continue;
            };
            if meta.muted || meta.archived {
                continue;
            }
            let Some(last) = list.last() else { continue };
            let sender_name = if meta.is_group {
                store
                    .message(chat, &last.id)
                    .await
                    .ok()
                    .flatten()
                    .and_then(|m| m.sender_name)
                    .or_else(|| Some(crate::store::fallback_name(&last.sender)))
            } else {
                None
            };
            let preview = preview_text(last.kind, last.body.clone());
            self.emit(CoreEvent::Notify(Notification {
                chat: chat.to_owned(),
                chat_name: meta.name,
                is_group: meta.is_group,
                sender_name,
                preview,
                count: list.len(),
                reaction: None,
            }));
        }
    }

    /// Someone reacted to a message of ours. Reactions to other people's
    /// messages in a group stay quiet, as on the phone.
    async fn notify_reaction(
        &self,
        store: &Store,
        chat: &str,
        target: &str,
        sender: &str,
        emoji: String,
    ) {
        if let Some(n) = reaction_notification(store, chat, target, sender, emoji, now()).await {
            self.emit(CoreEvent::Notify(n));
        }
    }

    /// Address-book name from app-state sync. The same person can appear under
    /// a phone-number JID and a LID, so the name is stored for every alias.
    async fn contact_name(&mut self, update: &whatsapp_rust::types::events::ContactUpdate) {
        let action = &update.action;
        let Some(name) = action
            .full_name
            .as_deref()
            .or(action.first_name.as_deref())
            .filter(|n| !n.is_empty())
        else {
            return;
        };
        self.alias(action.lid_jid.as_deref(), action.pn_jid.as_deref())
            .await;
        let Some(live) = &self.live else { return };
        let mut jids = vec![extract::bare(&update.jid)];
        for alias in [&action.pn_jid, &action.lid_jid].into_iter().flatten() {
            let alias = extract::strip_device(alias);
            if !jids.contains(&alias) {
                jids.push(alias);
            }
        }
        let mut changed = Vec::new();
        for jid in jids {
            match live.store.set_full_name(&jid, name).await {
                Ok(true) => changed.push(jid),
                Ok(false) => {}
                Err(e) => tracing::warn!(error = %e, "could not store contact name"),
            }
        }
        self.emit_chats(&changed).await;
    }

    async fn receipt(&mut self, receipt: &whatsapp_rust::types::events::Receipt) {
        let chat = self.canonical(&extract::bare(&receipt.source.chat)).await;
        match receipt.r#type {
            ReceiptType::ReadSelf | ReceiptType::PlayedSelf => {
                self.clear_unread(&chat).await;
                return;
            }
            _ => {}
        }
        if receipt.source.is_from_me {
            return;
        }
        let status = match receipt.r#type {
            ReceiptType::Delivered => MessageStatus::Delivered,
            ReceiptType::Read | ReceiptType::Played => MessageStatus::Read,
            _ => return,
        };
        let Some(live) = &self.live else { return };
        let ids: Vec<String> = receipt
            .message_ids
            .iter()
            .map(|id| id.to_string())
            .collect();
        match live.store.raise_status(&chat, &ids, status).await {
            Ok(changed) if !changed.is_empty() => self.emit(CoreEvent::MessagesStatus {
                chat,
                ids: changed,
                status,
            }),
            Ok(_) => {}
            Err(e) => tracing::warn!(error = %e, "could not store receipt"),
        }
    }

    async fn clear_unread(&mut self, chat: &str) {
        let Some(live) = &self.live else { return };
        if live.store.clear_unread(chat).await.unwrap_or(false) {
            self.emit_chats(&[chat.to_owned()]).await;
            self.emit_unread().await;
        }
    }

    async fn ingest_history(
        &mut self,
        sync: &whatsapp_rust::wacore::types::events::LazyHistorySync,
    ) {
        let Some(live) = &self.live else { return };
        let Some(history) = sync.get() else {
            tracing::warn!("history sync chunk could not be decoded");
            return;
        };
        let own = self.own.clone();
        let mut messages = 0usize;
        for m in &history.phone_number_to_lid_mappings {
            if let (Some(pn), Some(lid)) = (&m.pn_jid, &m.lid_jid) {
                let _ = live
                    .store
                    .set_alias(&extract::strip_device(lid), &extract::strip_device(pn))
                    .await;
            }
        }
        for p in &history.pushnames {
            if let (Some(id), Some(name)) = (&p.id, &p.pushname) {
                let _ = live
                    .store
                    .set_contact(&extract::strip_device(id), name)
                    .await;
            }
        }
        let mut reactions = Vec::new();
        for conv in &history.conversations {
            let jid = extract::strip_device(&conv.id);
            let jid = live.store.canonical(&jid).await.unwrap_or(jid);
            if extract::is_hidden_chat(&jid) {
                continue;
            }
            let name = conv.name.as_deref().or(conv.display_name.as_deref());
            let ts = conv
                .conversation_timestamp
                .or(conv.last_msg_timestamp)
                .and_then(|t| i64::try_from(t).ok())
                .unwrap_or(0);
            let muted_until = conv
                .mute_end_time
                .and_then(|t| i64::try_from(t).ok())
                .map(normalize_mute)
                .unwrap_or(0);
            if let Err(e) = live
                .store
                .upsert_chat(
                    &jid,
                    name,
                    jid.ends_with("@g.us"),
                    conv.unread_count,
                    ts,
                    conv.archived.unwrap_or(false),
                    conv.pinned.unwrap_or(0) > 0,
                    muted_until,
                )
                .await
            {
                tracing::warn!(error = %e, "could not store chat");
                continue;
            }
            let webs: Vec<_> = conv
                .messages
                .iter()
                .filter_map(|m| m.message.as_option())
                .collect();
            for web in &webs {
                reactions.extend(extract::history_reactions(&jid, web));
            }
            let rows: Vec<NewMessage> = webs
                .iter()
                .filter_map(|web| extract::from_history(&jid, &own, web))
                .collect();
            match live.store.insert_messages(&rows, false).await {
                Ok((added, _)) => messages += added.len(),
                Err(e) => tracing::warn!(error = %e, "could not store history"),
            }
        }
        for r in reactions {
            if let Inbound::Reaction {
                chat,
                target,
                sender,
                emoji,
                ts,
            } = r
            {
                let _ = live
                    .store
                    .set_reaction(&chat, &target, &sender, &emoji, ts)
                    .await;
            }
        }
        tracing::info!(
            chats = history.conversations.len(),
            messages,
            progress = ?sync.progress(),
            "history sync chunk stored"
        );
        if sync.progress() == Some(100) {
            self.syncing = false;
        }
        self.emit(CoreEvent::ChatsReset);
        self.emit_unread().await;
        if let SessionState::Online { storage, .. } = self.state {
            self.set_state(SessionState::Online {
                storage,
                syncing: self.syncing,
            });
        }
    }
}

/// Mute ends arrive in seconds or milliseconds, and "always" as -1 or a far
/// future. Normalise to unix seconds, `-1` for always, `0` for not muted.
fn normalize_mute(ts: i64) -> i64 {
    let secs = if ts > 100_000_000_000 { ts / 1000 } else { ts };
    if ts < 0 || secs > now() + 20 * 365 * 24 * 3600 {
        -1
    } else if secs <= now() {
        0
    } else {
        secs
    }
}

fn render_qr(payload: &str, timeout: Duration) -> Option<QrCode> {
    let code = match qrcode::QrCode::new(payload.as_bytes()) {
        Ok(code) => code,
        Err(e) => {
            tracing::error!(error = ?e, "could not encode the pairing QR code");
            return None;
        }
    };
    let modules = code
        .to_colors()
        .into_iter()
        .map(|c| if c == qrcode::Color::Dark { '1' } else { '0' })
        .collect();
    Some(QrCode {
        size: u32::try_from(code.width()).ok()?,
        modules,
        expires_in: u32::try_from(timeout.as_secs()).unwrap_or(60),
    })
}

fn state_name(state: &SessionState) -> &'static str {
    match state {
        SessionState::Starting => "starting",
        SessionState::NeedsStorage => "needs_storage",
        SessionState::Locked { .. } => "locked",
        SessionState::KeyUnavailable { .. } => "key_unavailable",
        SessionState::Pairing { .. } => "pairing",
        SessionState::Connecting { .. } => "connecting",
        SessionState::Online { .. } => "online",
        SessionState::Offline { .. } => "offline",
        SessionState::Banned { .. } => "banned",
        SessionState::Outdated => "outdated",
        SessionState::Failed { .. } => "failed",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mute_normalisation() {
        let soon = now() + 3600;
        assert_eq!(normalize_mute(soon), soon);
        assert_eq!(normalize_mute(soon * 1000), soon);
        assert_eq!(normalize_mute(-1), -1);
        assert_eq!(normalize_mute(i64::MAX / 2), -1);
        assert_eq!(normalize_mute(5), 0);
    }

    #[test]
    fn qr_matrix_is_square() {
        let qr = render_qr("2@abc,def,ghi,jkl", Duration::from_secs(20)).unwrap();
        assert_eq!(qr.modules.len(), (qr.size * qr.size) as usize);
        assert!(qr.modules.chars().all(|c| c == '0' || c == '1'));
        assert_eq!(qr.expires_in, 20);
    }

    #[tokio::test]
    async fn only_reactions_to_own_messages_notify() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("c.db"), &DbKey::random())
            .await
            .unwrap();
        let (group, ada) = ("1@g.us", "2@s.whatsapp.net");
        let message = |id: &str, from_me: bool| NewMessage {
            chat: group.into(),
            id: id.into(),
            sender: if from_me { crate::store::ME } else { ada }.into(),
            from_me,
            ts: 10,
            kind: MessageKind::Text,
            body: Some("See you at eight".into()),
            status: MessageStatus::None,
            quote: None,
            media: None,
        };
        store
            .insert_messages(&[message("MINE", true), message("HERS", false)], false)
            .await
            .unwrap();
        store.set_contact(ada, "Ada").await.unwrap();
        let react =
            async |id: &str| reaction_notification(&store, group, id, ada, "😂".into(), 20).await;

        let n = react("MINE").await.unwrap();
        assert_eq!(n.reaction.as_deref(), Some("😂"));
        assert_eq!(n.sender_name.as_deref(), Some("Ada"));
        assert_eq!(n.preview, "See you at eight");
        assert!(react("HERS").await.is_none());
        assert!(react("UNKNOWN").await.is_none());
        store
            .set_chat_flags(group, None, None, Some(-1))
            .await
            .unwrap();
        assert!(react("MINE").await.is_none(), "muted");
        store.close().await;
    }
}
