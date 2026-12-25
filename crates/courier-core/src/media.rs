//! Attachments: download into the media cache, evict the least recently used
//! files above the cache limit, and upload files this account sends.
//!
//! Cached files are decrypted plaintext in a 0700 directory (SECURITY.md:
//! encryption at rest for the cache is a later option).

use courier_ipc::{ChatMessage, MediaCache, MessageKind, MessageStatus};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use whatsapp_rust::{
    Client, Jid, MediaRetryResult, MediaReuploadRequest, TokioRuntime, UploadOptions,
    download::{DownloadParams, MediaDownloader, MediaRoute},
    error::ErrorChainExt,
    mediaconn::MediaConn,
    wacore::download::MediaType,
    waproto::{buffa::MessageField, whatsapp as wa},
};

use crate::{
    CoreError, CoreEvent, Redacted, now, paths,
    store::{ME, NewMedia, NewMessage, Store, avatar_token},
};

/// The cache shrinks to 80 % of this once it grows past it.
pub const CACHE_LIMIT: u64 = 1024 * 1024 * 1024;
/// Files are read into memory to encrypt and upload them.
pub const MAX_SEND_BYTES: u64 = 100 * 1024 * 1024;
/// Above this, phones drop pictures, videos and audio sent as such; they go
/// as documents instead.
pub const MAX_INLINE_BYTES: u64 = 16 * 1024 * 1024;

/// The kind to send as: phones only show certain formats inline, and only up
/// to [`MAX_INLINE_BYTES`]. Everything else travels as a document, intact.
pub fn effective_kind(kind: MessageKind, mime: &str, len: u64, voice: bool) -> MessageKind {
    let base = mime.split(';').next().unwrap_or_default().trim();
    let playable = match kind {
        MessageKind::Image => matches!(base, "image/jpeg" | "image/png" | "image/webp"),
        MessageKind::Sticker => base == "image/webp",
        MessageKind::Video => matches!(base, "video/mp4" | "video/3gpp"),
        MessageKind::Audio => matches!(
            base,
            "audio/ogg" | "audio/mpeg" | "audio/mp4" | "audio/aac" | "audio/amr" | "audio/x-m4a"
        ),
        _ => false,
    };
    if playable && (voice || len <= MAX_INLINE_BYTES) {
        kind
    } else {
        MessageKind::Document
    }
}

/// Requests to the phone for expired attachments that may run at once.
/// Scrolling through old photos would otherwise send a burst of them.
const MAX_REUPLOADS: usize = 4;

/// Asking the phone to upload expired attachments again.
#[derive(Clone)]
pub(crate) struct Reuploads {
    slots: Arc<tokio::sync::Semaphore>,
    /// Attachments the phone no longer has; not asked for again until restart.
    gone: Arc<Mutex<HashSet<String>>>,
}

impl Default for Reuploads {
    fn default() -> Self {
        Self {
            slots: Arc::new(tokio::sync::Semaphore::new(MAX_REUPLOADS)),
            gone: Arc::default(),
        }
    }
}

impl Reuploads {
    fn is_gone(&self, key: &str) -> bool {
        self.gone
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(key)
    }

    fn set_gone(&self, key: String) {
        self.gone
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key);
    }
}

/// WhatsApp's servers refuse links that have expired with one of these.
fn link_expired(status: Option<u16>) -> bool {
    matches!(status, Some(401 | 403 | 404 | 410))
}

/// Downloads that may run at once.
const MAX_DOWNLOADS: usize = 6;
/// Pauses between tries when WhatsApp says there were too many requests.
const RATE_LIMIT_PAUSES: [u64; 4] = [2, 5, 10, 20];
/// After those, how long to leave WhatsApp alone.
const RATE_LIMIT_REST: Duration = Duration::from_secs(60);
/// An access token younger than this is not why a link was refused.
const TOKEN_FRESH: Duration = Duration::from_secs(60);

const RATE_LIMITED: &str =
    "WhatsApp is limiting downloads at the moment. Wait a minute, then try again.";

/// Downloads share one answer to "which servers, and with which token". The
/// library asks once per download that finds none, and again for every expired
/// link: a chat full of photos was a burst that WhatsApp refused with 429.
#[derive(Clone)]
pub(crate) struct Downloads {
    slots: Arc<tokio::sync::Semaphore>,
    /// Held while asking; what it guards is when asking is allowed again.
    resting: Arc<tokio::sync::Mutex<Option<Instant>>>,
}

impl Default for Downloads {
    fn default() -> Self {
        Self {
            slots: Arc::new(tokio::sync::Semaphore::new(MAX_DOWNLOADS)),
            resting: Arc::default(),
        }
    }
}

impl Downloads {
    /// The servers to use, asked for by one caller while the others wait.
    async fn servers(&self, client: &Client, force: bool) -> Result<MediaConn, CoreError> {
        self.ask(
            || client.refresh_media_conn(force),
            |e| e.server_rejection().map(|r| (r.code, r.backoff)),
        )
        .await
    }

    async fn ask<T, E, F, Fut>(
        &self,
        mut request: F,
        rejection: impl Fn(&E) -> Option<(u16, Option<u32>)>,
    ) -> Result<T, CoreError>
    where
        E: std::fmt::Display,
        F: FnMut() -> Fut,
        Fut: Future<Output = Result<T, E>>,
    {
        let mut resting = self.resting.lock().await;
        if resting.is_some_and(|until| Instant::now() < until) {
            return Err(CoreError::Failed(RATE_LIMITED.into()));
        }
        let mut pauses = RATE_LIMIT_PAUSES.iter();
        loop {
            let error = match request().await {
                Ok(answer) => return Ok(answer),
                Err(e) => e,
            };
            let Some((429, backoff)) = rejection(&error) else {
                tracing::warn!(%error, "media servers unavailable");
                return Err(CoreError::Failed(DOWNLOAD_FAILED.into()));
            };
            let Some(pause) = pauses.next() else {
                tracing::warn!("still too many media requests; resting");
                *resting = Some(Instant::now() + RATE_LIMIT_REST);
                return Err(CoreError::Failed(RATE_LIMITED.into()));
            };
            let pause = (*pause).max(u64::from(backoff.unwrap_or(0)).min(60));
            tracing::info!(pause, "too many media requests; waiting");
            tokio::time::sleep(Duration::from_secs(pause)).await;
        }
    }

    /// Fetch and decrypt into `open()`. The error's HTTP status tells an
    /// expired link from a failed connection.
    async fn fetch(
        &self,
        client: &Client,
        params: &DownloadParams,
        open: impl Fn() -> std::io::Result<std::fs::File>,
    ) -> Result<(), FetchError> {
        let _slot = self
            .slots
            .acquire()
            .await
            .map_err(|e| FetchError::Other(internal(e)))?;
        let mut conn = self
            .servers(client, false)
            .await
            .map_err(FetchError::Other)?;
        loop {
            let file = open().map_err(|e| FetchError::Other(internal(e)))?;
            let error = match MediaDownloader::new(
                client.http_client.clone(),
                Arc::new(TokioRuntime),
                MediaRoute::from(&conn),
            )
            .download_to_writer(params, file)
            .await
            {
                Ok(_) => return Ok(()),
                Err(e) => e,
            };
            let status = error.http_status();
            // Perhaps only the token is old. Another download may have
            // renewed it already.
            if matches!(status, Some(401 | 403)) && conn.fetched_at.elapsed() > TOKEN_FRESH {
                let known = self
                    .servers(client, false)
                    .await
                    .map_err(FetchError::Other)?;
                conn = if known.fetched_at.elapsed() > TOKEN_FRESH {
                    self.servers(client, true)
                        .await
                        .map_err(FetchError::Other)?
                } else {
                    known
                };
                continue;
            }
            if link_expired(status) {
                return Err(FetchError::Expired);
            }
            tracing::warn!(status, "media download failed");
            tracing::debug!(%error, "media download failed");
            return Err(FetchError::Other(CoreError::Failed(DOWNLOAD_FAILED.into())));
        }
    }
}

const DOWNLOAD_FAILED: &str =
    "The attachment couldn't be downloaded. Check the connection and try again.";

enum FetchError {
    /// The link is no longer valid; the phone can upload the file again.
    Expired,
    Other(CoreError),
}

/// One lock per attachment, so two views of one image download it once.
#[derive(Clone, Default)]
pub(crate) struct Locks(Arc<Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>>);

impl Locks {
    fn get(&self, key: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut map = self.0.lock().unwrap_or_else(|e| e.into_inner());
        map.retain(|_, l| Arc::strong_count(l) > 1);
        map.entry(key.to_owned()).or_default().clone()
    }
}

#[derive(Clone)]
pub(crate) struct MediaCtx {
    pub store: Store,
    pub client: Option<Arc<Client>>,
    pub events: async_channel::Sender<CoreEvent>,
    pub dir: PathBuf,
    pub locks: Locks,
    pub reuploads: Reuploads,
    pub downloads: Downloads,
}

/// What the shell hands over to send a file. The shell has read the file's
/// type and made the thumbnail; the core uploads and sends.
#[derive(Debug, Clone)]
pub struct SendMedia {
    pub chat: String,
    pub path: PathBuf,
    pub file_name: String,
    pub mime: String,
    pub kind: MessageKind,
    pub caption: Option<String>,
    /// JPEG preview for pictures and videos.
    pub thumb: Option<Vec<u8>>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub duration: Option<u32>,
    pub voice: bool,
}

fn internal(e: impl std::fmt::Display) -> CoreError {
    CoreError::Internal(e.to_string())
}

fn media_type(name: &str) -> MediaType {
    match name {
        "image" => MediaType::Image,
        "video" => MediaType::Video,
        "audio" => MediaType::Audio,
        "sticker" => MediaType::Sticker,
        _ => MediaType::Document,
    }
}

/// Cache file name: opaque token plus an extension the opener understands.
fn cache_name(chat: &str, id: &str, mime: Option<&str>) -> String {
    let ext = match mime
        .unwrap_or_default()
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
    {
        "image/jpeg" => "jpg",
        "image/png" => "png",
        "image/webp" => "webp",
        "image/gif" => "gif",
        "video/mp4" => "mp4",
        "video/3gpp" => "3gp",
        "audio/ogg" => "ogg",
        "audio/mpeg" => "mp3",
        "audio/mp4" | "audio/aac" | "audio/x-m4a" => "m4a",
        "audio/flac" | "audio/x-flac" => "flac",
        "audio/wav" | "audio/x-wav" => "wav",
        "application/pdf" => "pdf",
        _ => "bin",
    };
    format!("{}.{ext}", avatar_token(&format!("{chat}\u{0}{id}")))
}

impl MediaCtx {
    fn emit(&self, event: CoreEvent) {
        let _ = self.events.try_send(event);
    }

    async fn emit_updated(&self, chat: &str, id: &str) {
        if let Ok(Some(m)) = self.store.message(chat, id).await {
            self.emit(CoreEvent::MessagesUpdated(vec![m]));
        }
    }

    /// Ask the phone to upload an expired attachment again. Returns where the
    /// new copy is, and stores it for later downloads.
    async fn reupload(
        &self,
        client: &Client,
        chat: &str,
        id: &str,
        key: &[u8],
    ) -> Result<String, CoreError> {
        let gone = || {
            CoreError::Failed("This attachment has expired and is no longer on the phone.".into())
        };
        let token = format!("{chat}\u{0}{id}");
        if self.reuploads.is_gone(&token) {
            return Err(gone());
        }
        let message = self
            .store
            .message(chat, id)
            .await
            .map_err(internal)?
            .ok_or_else(|| CoreError::Invalid("That message is no longer here.".into()))?;
        let chat_jid: Jid = chat.parse().map_err(internal)?;
        let participant = if !chat.ends_with("@g.us") {
            None
        } else if message.from_me {
            client.pn().map(|jid| jid.to_non_ad())
        } else {
            Some(message.sender.parse::<Jid>().map_err(internal)?)
        };
        let _slot = self.reuploads.slots.acquire().await.map_err(internal)?;
        let result = client
            .media_reupload()
            .request(&MediaReuploadRequest {
                msg_id: id,
                chat_jid: &chat_jid,
                media_key: key,
                is_from_me: message.from_me,
                participant: participant.as_ref(),
            })
            .await;
        match result {
            Ok(MediaRetryResult::Success { direct_path }) => {
                self.store
                    .set_media_path(chat, id, &direct_path)
                    .await
                    .map_err(internal)?;
                Ok(direct_path)
            }
            Ok(MediaRetryResult::NotFound) => {
                tracing::info!(chat = %Redacted(chat), "expired media is no longer on the phone");
                self.reuploads.set_gone(token);
                Err(gone())
            }
            Ok(other) => {
                tracing::warn!(result = ?other, chat = %Redacted(chat), "media re-upload refused");
                Err(CoreError::Failed(
                    "The phone couldn't send this attachment again.".into(),
                ))
            }
            Err(e) => {
                tracing::warn!(error = %e, chat = %Redacted(chat), "media re-upload failed");
                Err(CoreError::Failed(
                    "This attachment has expired, and the phone didn't answer. Check that the phone is online, then try again.".into(),
                ))
            }
        }
    }
}

/// The attachment's preview image, if the message carried one.
pub(crate) async fn thumb(store: &Store, chat: &str, id: &str) -> Option<Vec<u8>> {
    store.media_thumb(chat, id).await.ok().flatten()
}

/// The decrypted file, downloading it first when it is not cached.
/// A cached attachment: where it is, its type and its original name.
#[derive(Debug, Clone)]
pub struct MediaFile {
    pub path: PathBuf,
    pub mime: Option<String>,
    pub file_name: Option<String>,
}

pub(crate) async fn file(ctx: MediaCtx, chat: String, id: String) -> Result<MediaFile, CoreError> {
    let lock = ctx.locks.get(&format!("{chat}\u{0}{id}"));
    let _guard = lock.lock().await;
    let row = ctx
        .store
        .media(&chat, &id)
        .await
        .map_err(internal)?
        .ok_or_else(|| CoreError::Invalid("This message has no attachment.".into()))?;
    if let Some(name) = &row.local_file {
        let path = ctx.dir.join(name);
        if path.exists() {
            let _ = ctx.store.touch_media(&chat, &id, now()).await;
            return Ok(MediaFile {
                path,
                mime: row.mime,
                file_name: row.file_name,
            });
        }
    }
    let (Some(direct_path), Some(key), Some(sha)) =
        (row.direct_path, row.media_key, row.file_sha256)
    else {
        return Err(CoreError::Invalid(
            "This attachment is no longer available.".into(),
        ));
    };
    let Some(client) = ctx.client.clone() else {
        return Err(CoreError::NotReady("Courier is not connected.".into()));
    };
    paths::ensure_private_dir(&ctx.dir).map_err(internal)?;
    let name = cache_name(&chat, &id, row.mime.as_deref());
    let path = ctx.dir.join(&name);
    let tmp = path.with_extension("part");
    let mut options = std::fs::OpenOptions::new();
    options.read(true).write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut params = DownloadParams {
        direct_path,
        media_key: Some(key),
        file_sha256: sha,
        file_enc_sha256: row.file_enc_sha256,
        file_length: row.size.unwrap_or(0),
        media_type: media_type(&row.media_type),
    };
    let open = || options.open(&tmp);
    let mut result = ctx.downloads.fetch(&client, &params, open).await;
    if let (Err(FetchError::Expired), Some(key)) = (&result, params.media_key.clone()) {
        result = match ctx.reupload(&client, &chat, &id, &key).await {
            Ok(direct_path) => {
                params.direct_path = direct_path;
                ctx.downloads.fetch(&client, &params, open).await
            }
            Err(e) => Err(FetchError::Other(e)),
        };
    }
    if let Err(e) = result {
        let _ = std::fs::remove_file(&tmp);
        return Err(match e {
            FetchError::Other(e) => e,
            FetchError::Expired => CoreError::Failed(DOWNLOAD_FAILED.into()),
        });
    }
    std::fs::rename(&tmp, &path).map_err(internal)?;
    ctx.store
        .set_local_file(&chat, &id, Some(&name), now())
        .await
        .map_err(internal)?;
    ctx.emit_updated(&chat, &id).await;
    evict(&ctx, CACHE_LIMIT).await;
    Ok(MediaFile {
        path,
        mime: row.mime,
        file_name: row.file_name,
    })
}

fn dir_size(dir: &Path) -> u64 {
    std::fs::read_dir(dir)
        .map(|entries| {
            entries
                .flatten()
                .filter_map(|e| e.metadata().ok())
                .filter(|m| m.is_file())
                .map(|m| m.len())
                .sum()
        })
        .unwrap_or(0)
}

pub(crate) fn usage(dir: &Path) -> MediaCache {
    MediaCache {
        bytes: dir_size(dir),
        limit: CACHE_LIMIT,
    }
}

/// Drop least recently used files until the cache is under 80 % of `limit`.
pub(crate) async fn evict(ctx: &MediaCtx, limit: u64) {
    let mut total = dir_size(&ctx.dir);
    if total <= limit {
        return;
    }
    let Ok(cached) = ctx.store.cached_media().await else {
        return;
    };
    for (chat, id, name) in cached {
        if total <= limit / 5 * 4 {
            break;
        }
        let path = ctx.dir.join(&name);
        let len = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        if std::fs::remove_file(&path).is_ok() || !path.exists() {
            total = total.saturating_sub(len);
            let _ = ctx.store.set_local_file(&chat, &id, None, now()).await;
            ctx.emit_updated(&chat, &id).await;
        }
    }
}

/// Delete every cached file; attachments download again when shown.
pub(crate) async fn clear(ctx: &MediaCtx) -> Result<(), CoreError> {
    if let Ok(entries) = std::fs::read_dir(&ctx.dir) {
        for entry in entries.flatten() {
            if entry.file_type().is_ok_and(|t| t.is_file()) {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
    ctx.store.forget_cached_media().await.map_err(internal)?;
    ctx.emit(CoreEvent::ChatsReset);
    Ok(())
}

/// Upload a file and send it; the original is copied into the cache so it
/// shows at once without a download.
pub(crate) async fn send(ctx: MediaCtx, req: SendMedia) -> Result<ChatMessage, CoreError> {
    let Some(client) = ctx.client.clone() else {
        return Err(CoreError::NotReady("Courier is not connected.".into()));
    };
    let to: Jid = req
        .chat
        .parse()
        .map_err(|_| CoreError::Invalid("Unknown chat.".into()))?;
    let len = tokio::fs::metadata(&req.path)
        .await
        .map_err(internal)?
        .len();
    if len > MAX_SEND_BYTES {
        return Err(CoreError::Invalid(
            "Files larger than 100 MB can't be sent from Courier yet.".into(),
        ));
    }
    let data = tokio::fs::read(&req.path)
        .await
        .map_err(|e| CoreError::Invalid(format!("Couldn't read the file: {e}.")))?;
    let kind = effective_kind(req.kind, &req.mime, len, req.voice);
    let (kind_name, wa_type) = match kind {
        MessageKind::Image => ("image", MediaType::Image),
        MessageKind::Video => ("video", MediaType::Video),
        MessageKind::Audio => ("audio", MediaType::Audio),
        MessageKind::Sticker => ("sticker", MediaType::Sticker),
        _ => ("document", MediaType::Document),
    };
    // Uploads use the same servers: ask here, where a refusal is waited out.
    ctx.downloads.servers(&client, false).await?;
    let up = client
        .upload(data.clone(), wa_type, UploadOptions::default())
        .await
        .map_err(|e| {
            tracing::warn!(error = %e, chat = %Redacted(&req.chat), "upload failed");
            CoreError::Failed("The upload failed. Check the connection and try again.".into())
        })?;

    let caption = req.caption.clone().filter(|c| !c.trim().is_empty());
    let mime = Some(req.mime.clone());
    let message = match kind_name {
        "image" => wa::Message {
            image_message: MessageField::some(wa::message::ImageMessage {
                url: Some(up.url.clone()),
                direct_path: Some(up.direct_path.clone()),
                media_key: Some(up.media_key.to_vec()),
                file_enc_sha256: Some(up.file_enc_sha256.to_vec()),
                file_sha256: Some(up.file_sha256.to_vec()),
                file_length: Some(up.file_length),
                media_key_timestamp: Some(up.media_key_timestamp),
                mimetype: mime.clone(),
                caption: caption.clone(),
                width: req.width,
                height: req.height,
                jpeg_thumbnail: req.thumb.clone(),
                ..Default::default()
            }),
            ..Default::default()
        },
        "video" => wa::Message {
            video_message: MessageField::some(wa::message::VideoMessage {
                url: Some(up.url.clone()),
                direct_path: Some(up.direct_path.clone()),
                media_key: Some(up.media_key.to_vec()),
                file_enc_sha256: Some(up.file_enc_sha256.to_vec()),
                file_sha256: Some(up.file_sha256.to_vec()),
                file_length: Some(up.file_length),
                media_key_timestamp: Some(up.media_key_timestamp),
                mimetype: mime.clone(),
                caption: caption.clone(),
                width: req.width,
                height: req.height,
                seconds: req.duration,
                jpeg_thumbnail: req.thumb.clone(),
                ..Default::default()
            }),
            ..Default::default()
        },
        "audio" => wa::Message {
            audio_message: MessageField::some(wa::message::AudioMessage {
                url: Some(up.url.clone()),
                direct_path: Some(up.direct_path.clone()),
                media_key: Some(up.media_key.to_vec()),
                file_enc_sha256: Some(up.file_enc_sha256.to_vec()),
                file_sha256: Some(up.file_sha256.to_vec()),
                file_length: Some(up.file_length),
                media_key_timestamp: Some(up.media_key_timestamp),
                mimetype: mime.clone(),
                seconds: req.duration,
                ptt: Some(req.voice),
                ..Default::default()
            }),
            ..Default::default()
        },
        _ => wa::Message {
            document_message: MessageField::some(wa::message::DocumentMessage {
                url: Some(up.url.clone()),
                direct_path: Some(up.direct_path.clone()),
                media_key: Some(up.media_key.to_vec()),
                file_enc_sha256: Some(up.file_enc_sha256.to_vec()),
                file_sha256: Some(up.file_sha256.to_vec()),
                file_length: Some(up.file_length),
                media_key_timestamp: Some(up.media_key_timestamp),
                mimetype: mime.clone(),
                file_name: Some(req.file_name.clone()),
                title: Some(req.file_name.clone()),
                caption: caption.clone(),
                jpeg_thumbnail: req.thumb.clone(),
                ..Default::default()
            }),
            ..Default::default()
        },
    };
    let sent = client.send_message(to, message).await.map_err(|e| {
        tracing::warn!(error = %e, chat = %Redacted(&req.chat), "media send failed");
        CoreError::Failed("WhatsApp didn't accept the file. Try again.".into())
    })?;

    // Keep our copy in the cache so the bubble shows without a download.
    let name = cache_name(&req.chat, &sent.message_id, mime.as_deref());
    let local = paths::ensure_private_dir(&ctx.dir)
        .and_then(|()| paths::write_private(&ctx.dir.join(&name), &data))
        .is_ok()
        .then_some(name);
    let kind = match kind_name {
        "image" => MessageKind::Image,
        "video" => MessageKind::Video,
        "audio" => MessageKind::Audio,
        "sticker" => MessageKind::Sticker,
        _ => MessageKind::Document,
    };
    let row = NewMessage {
        chat: req.chat.clone(),
        id: sent.message_id,
        sender: ME.to_owned(),
        from_me: true,
        ts: now(),
        kind,
        body: if kind == MessageKind::Document {
            caption.clone().or(Some(req.file_name.clone()))
        } else {
            caption.clone()
        },
        status: MessageStatus::Sent,
        quote: None,
        media: Some(NewMedia {
            media_type: kind_name,
            mime,
            file_name: (kind == MessageKind::Document).then(|| req.file_name.clone()),
            size: Some(up.file_length),
            width: req.width,
            height: req.height,
            duration: req.duration,
            voice: req.voice,
            thumb: req.thumb,
            direct_path: Some(up.direct_path),
            media_key: Some(up.media_key.to_vec()),
            file_sha256: Some(up.file_sha256.to_vec()),
            file_enc_sha256: Some(up.file_enc_sha256.to_vec()),
            local_file: local,
        }),
    };
    ctx.store
        .insert_messages(std::slice::from_ref(&row), false)
        .await
        .map_err(internal)?;
    let message = ctx
        .store
        .message(&row.chat, &row.id)
        .await
        .map_err(internal)?
        .ok_or_else(|| internal("sent message vanished"))?;
    ctx.emit(CoreEvent::MessagesAdded(vec![message.clone()]));
    if let Ok(chats) = ctx.store.chats(Some(std::slice::from_ref(&req.chat))).await {
        ctx.emit(CoreEvent::ChatsUpdated(chats));
    }
    evict(&ctx, CACHE_LIMIT).await;
    Ok(message)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_names_are_opaque_and_typed() {
        let a = cache_name("4917@s.whatsapp.net", "ABC", Some("image/jpeg"));
        assert!(a.ends_with(".jpg") && !a.contains("4917"));
        assert!(cache_name("x@g.us", "1", Some("audio/ogg; codecs=opus")).ends_with(".ogg"));
        assert!(cache_name("x@g.us", "1", Some("text/html")).ends_with(".bin"));
        assert_ne!(
            a,
            cache_name("4917@s.whatsapp.net", "ABD", Some("image/jpeg"))
        );
    }

    #[test]
    fn only_refused_links_ask_the_phone() {
        for status in [401, 403, 404, 410] {
            assert!(link_expired(Some(status)), "{status}");
        }
        for status in [None, Some(429), Some(500), Some(503)] {
            assert!(!link_expired(status), "{status:?}");
        }
        let reuploads = Reuploads::default();
        reuploads.clone().set_gone("a".into());
        assert!(reuploads.is_gone("a") && !reuploads.is_gone("b"));
    }

    /// Many photos at once ask one at a time, wait when told to, and stop
    /// asking for a while when WhatsApp keeps refusing.
    #[tokio::test(start_paused = true)]
    async fn rate_limits_are_waited_out_then_rested() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let downloads = Downloads::default();
        let asked = AtomicUsize::new(0);
        let refusal = |e: &&str| (*e == "slow").then_some((429, None));

        // Refused twice, then answered.
        let got = downloads
            .ask(
                || async {
                    match asked.fetch_add(1, Ordering::Relaxed) {
                        0 | 1 => Err("slow"),
                        n => Ok(n),
                    }
                },
                refusal,
            )
            .await;
        assert_eq!(got.ok(), Some(2));

        // Another failure is not retried.
        asked.store(0, Ordering::Relaxed);
        let other = || async {
            asked.fetch_add(1, Ordering::Relaxed);
            Err::<(), _>("gone")
        };
        assert!(downloads.ask(other, refusal).await.is_err());
        assert_eq!(asked.load(Ordering::Relaxed), 1);

        // Refused throughout: the first caller tries, the rest stay quiet.
        asked.store(0, Ordering::Relaxed);
        let slow = || async {
            asked.fetch_add(1, Ordering::Relaxed);
            Err::<(), _>("slow")
        };
        for _ in 0..20 {
            assert!(downloads.ask(slow, refusal).await.is_err());
        }
        assert_eq!(asked.load(Ordering::Relaxed), RATE_LIMIT_PAUSES.len() + 1);
    }

    #[test]
    fn only_playable_small_media_stays_inline() {
        use MessageKind::*;
        let mb = 1024 * 1024;
        assert_eq!(effective_kind(Audio, "audio/mpeg", 8 * mb, false), Audio);
        // The case from the Phase 4 test: a 26 MB FLAC never arrived as audio.
        assert_eq!(
            effective_kind(Audio, "audio/flac", 26 * mb, false),
            Document
        );
        assert_eq!(effective_kind(Audio, "audio/flac", mb, false), Document);
        assert_eq!(
            effective_kind(Audio, "audio/mpeg", 26 * mb, false),
            Document
        );
        assert_eq!(
            effective_kind(Audio, "audio/ogg; codecs=opus", mb, true),
            Audio
        );
        assert_eq!(effective_kind(Image, "image/png", 2 * mb, false), Image);
        assert_eq!(effective_kind(Image, "image/heic", 2 * mb, false), Document);
        assert_eq!(effective_kind(Video, "video/mp4", 40 * mb, false), Document);
        assert_eq!(
            effective_kind(Document, "application/pdf", mb, false),
            Document
        );
    }

    #[test]
    fn locks_are_shared_per_key() {
        let locks = Locks::default();
        let a = locks.get("k");
        let b = locks.get("k");
        assert!(Arc::ptr_eq(&a, &b));
        drop((a, b));
        let _c = locks.get("other");
        assert_eq!(locks.0.lock().unwrap().len(), 1);
    }
}
