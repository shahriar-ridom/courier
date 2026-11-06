//! The core actor: one task owns the session state, the stores and the bot.
//! Commands and protocol events are handled strictly in order, so store
//! writes see events in the order the library delivered them.

use courier_ipc::{ChatMessage, MessageKind, MessageStatus, QrCode, SessionState, Storage};
use std::{collections::HashMap, sync::Arc, time::Duration};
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
    Cmd, CoreError, CoreEvent, Redacted, extract,
    keys::{self, DbKey, KeyringError},
    paths::{self, Paths, StoreFiles},
    store::{NewMessage, Store, StoreError},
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
    own_jid: Option<String>,
    syncing: bool,
    pending_notice: Option<String>,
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
            own_jid: None,
            syncing: false,
            pending_notice: None,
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
        let Some(mut live) = self.live.take() else {
            return;
        };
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
        self.own_jid = None;
        self.syncing = false;
        self.emit(CoreEvent::ChatsReset);
        self.emit(CoreEvent::Unread(0));
        // Shown with the first QR code of the new pairing.
        self.pending_notice = notice;
        self.open(storage, files, key).await;
    }

    async fn emit_unread(&self) {
        if let Some(live) = &self.live
            && let Ok(n) = live.store.total_unread().await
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
            Cmd::MarkRead(chat, reply) => self.mark_read(chat, reply),
            Cmd::SendText { chat, text, reply } => self.send_text(chat, text, reply),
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

    fn mark_read(&mut self, chat: String, reply: oneshot::Sender<Result<(), CoreError>>) {
        let Some(live) = &self.live else {
            let _ = reply.send(Err(not_ready("Courier is not linked.")));
            return;
        };
        let store = live.store.clone();
        let client = live.client.clone();
        let events = self.events.clone();
        tokio::spawn(async move {
            let result = async {
                let unread = store.take_unread(&chat).await.map_err(internal)?;
                if let Ok(chats) = store.chats(Some(std::slice::from_ref(&chat))).await {
                    let _ = events.try_send(CoreEvent::ChatsUpdated(chats));
                }
                if let Ok(n) = store.total_unread().await {
                    let _ = events.try_send(CoreEvent::Unread(n));
                }
                let (Some(client), false) = (client, unread.is_empty()) else {
                    return Ok(());
                };
                let chat_jid: Jid = chat
                    .parse()
                    .map_err(|_| CoreError::Invalid("Unknown chat.".into()))?;
                let is_group = chat.ends_with("@g.us");
                let mut by_sender: HashMap<String, Vec<String>> = HashMap::new();
                for (id, sender) in unread {
                    let key = if is_group { sender } else { String::new() };
                    by_sender.entry(key).or_default().push(id);
                }
                for (sender, ids) in by_sender {
                    let sender_jid: Option<Jid> = if sender.is_empty() {
                        None
                    } else {
                        sender.parse().ok()
                    };
                    let refs: Vec<&str> = ids.iter().map(String::as_str).collect();
                    if let Err(e) = client
                        .mark_as_read(&chat_jid, sender_jid.as_ref(), &refs)
                        .await
                    {
                        // Local state is already cleared; the phone catches up later.
                        tracing::warn!(error = %e, chat = %Redacted(&chat), "read receipt failed");
                    }
                }
                Ok(())
            }
            .await;
            let _ = reply.send(result);
        });
    }

    fn send_text(
        &mut self,
        chat: String,
        text: String,
        reply: oneshot::Sender<Result<ChatMessage, CoreError>>,
    ) {
        let ready = matches!(
            self.state,
            SessionState::Online { .. } | SessionState::Offline { retrying: true, .. }
        );
        let (Some(live), true) = (&self.live, ready) else {
            let _ = reply.send(Err(not_ready("Courier is not connected.")));
            return;
        };
        let Some(client) = live.client.clone() else {
            let _ = reply.send(Err(not_ready("Courier is not connected.")));
            return;
        };
        let to: Jid = match chat.parse() {
            Ok(jid) => jid,
            Err(_) => {
                let _ = reply.send(Err(CoreError::Invalid("Unknown chat.".into())));
                return;
            }
        };
        let store = live.store.clone();
        let events = self.events.clone();
        let own = self.own_jid.clone().unwrap_or_else(|| "me".into());
        tokio::spawn(async move {
            let result = async {
                let sent = client.send_text(to, text.clone()).await.map_err(|e| {
                    tracing::warn!(error = %e, chat = %Redacted(&chat), "send failed");
                    CoreError::Failed(
                        "WhatsApp didn't accept the message. Check the connection and try again."
                            .into(),
                    )
                })?;
                let row = NewMessage {
                    chat: chat.clone(),
                    id: sent.message_id,
                    sender: own,
                    from_me: true,
                    ts: whatsapp_rust::wacore::time::now_secs_u64()
                        .try_into()
                        .unwrap_or(i64::MAX),
                    kind: MessageKind::Text,
                    body: Some(text),
                    status: MessageStatus::Sent,
                };
                store
                    .insert_messages(std::slice::from_ref(&row), false)
                    .await
                    .map_err(internal)?;
                let message = store
                    .message(&row.chat, &row.id)
                    .await
                    .map_err(internal)?
                    .ok_or_else(|| internal("sent message vanished"))?;
                let _ = events.try_send(CoreEvent::MessagesAdded(vec![message.clone()]));
                if let Ok(chats) = store.chats(Some(std::slice::from_ref(&chat))).await {
                    let _ = events.try_send(CoreEvent::ChatsUpdated(chats));
                }
                Ok(message)
            }
            .await;
            let _ = reply.send(result);
        });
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
                self.own_jid = Some(extract::bare(&ok.id));
                self.syncing = true;
                self.set_state(SessionState::Connecting {
                    storage,
                    syncing: true,
                });
            }
            Event::Connected(_) => {
                if let Some(pn) = self
                    .live
                    .as_ref()
                    .and_then(|l| l.client.as_ref())
                    .and_then(|c| c.pn())
                {
                    self.own_jid = Some(extract::bare(&pn));
                }
                self.set_state(SessionState::Online {
                    storage,
                    syncing: self.syncing,
                });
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
            Event::Messages(batch) => self.ingest_live(batch).await,
            Event::Receipt(receipt) => self.receipt(receipt).await,
            Event::MarkChatAsReadUpdate(update) => {
                if update.action.read == Some(true) {
                    self.clear_unread(&extract::bare(&update.jid)).await;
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

    async fn ingest_live(&mut self, batch: &whatsapp_rust::types::events::MessageBatch) {
        let Some(live) = &self.live else { return };
        let mut rows = Vec::with_capacity(batch.messages.len());
        for inbound in batch.messages.iter() {
            let info = &inbound.info;
            if !info.source.is_from_me && !info.push_name.is_empty() {
                let _ = live
                    .store
                    .set_contact(&extract::bare(&info.source.sender), &info.push_name)
                    .await;
            }
            if let Some(row) = extract::from_live(&inbound.message, info) {
                rows.push(row);
            }
        }
        if rows.is_empty() {
            return;
        }
        let (added, chats) = match live.store.insert_messages(&rows, true).await {
            Ok(r) => r,
            Err(e) => {
                tracing::error!(error = %e, "could not store messages");
                return;
            }
        };
        let mut messages: Vec<ChatMessage> = Vec::with_capacity(added.len());
        for m in &added {
            if let Ok(Some(msg)) = live.store.message(&m.chat, &m.id).await {
                messages.push(msg);
            }
        }
        if !messages.is_empty() {
            self.emit(CoreEvent::MessagesAdded(messages));
        }
        self.emit_chats(&chats).await;
        self.emit_unread().await;
    }

    /// Address-book name from app-state sync. The same person can appear under
    /// a phone-number JID and a LID, so the name is stored for every alias.
    async fn contact_name(&mut self, update: &whatsapp_rust::types::events::ContactUpdate) {
        let Some(live) = &self.live else { return };
        let action = &update.action;
        let Some(name) = action
            .full_name
            .as_deref()
            .or(action.first_name.as_deref())
            .filter(|n| !n.is_empty())
        else {
            return;
        };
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
        let chat = extract::bare(&receipt.source.chat);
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
        let own = self.own_jid.clone();
        let mut messages = 0usize;
        for p in &history.pushnames {
            if let (Some(id), Some(name)) = (&p.id, &p.pushname) {
                let _ = live
                    .store
                    .set_contact(&extract::strip_device(id), name)
                    .await;
            }
        }
        for conv in &history.conversations {
            let jid = extract::strip_device(&conv.id);
            if extract::is_hidden_chat(&jid) {
                continue;
            }
            let name = conv.name.as_deref().or(conv.display_name.as_deref());
            let ts = conv
                .conversation_timestamp
                .or(conv.last_msg_timestamp)
                .and_then(|t| i64::try_from(t).ok())
                .unwrap_or(0);
            if let Err(e) = live
                .store
                .upsert_chat(&jid, name, jid.ends_with("@g.us"), conv.unread_count, ts)
                .await
            {
                tracing::warn!(error = %e, "could not store chat");
                continue;
            }
            let rows: Vec<NewMessage> = conv
                .messages
                .iter()
                .filter_map(|m| m.message.as_option())
                .filter_map(|web| extract::from_history(&jid, own.as_deref(), web))
                .collect();
            match live.store.insert_messages(&rows, false).await {
                Ok((added, _)) => messages += added.len(),
                Err(e) => tracing::warn!(error = %e, "could not store history"),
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
    fn qr_matrix_is_square() {
        let qr = render_qr("2@abc,def,ghi,jkl", Duration::from_secs(20)).unwrap();
        assert_eq!(qr.modules.len(), (qr.size * qr.size) as usize);
        assert!(qr.modules.chars().all(|c| c == '0' || c == '1'));
        assert_eq!(qr.expires_in, 20);
    }
}
