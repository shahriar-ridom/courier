//! `chats.db`: Courier's own chat and message index (TD-004), SQLCipher-keyed.
//!
//! Queries are runtime-checked (`sqlx::query`), so building needs no database.
//! Reactions this account made are stored with the sender `me`, whichever
//! device made them, so "mine" needs no knowledge of our own JIDs.

use courier_ipc::{
    CallOutcome, CallRecord, ChatMessage, ChatSummary, Contact, MediaInfo, MessageKind,
    MessageStatus, Quote, Reaction, SearchHit,
};
use sqlx::{
    Row, Sqlite, SqlitePool, Transaction,
    sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous},
};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::Path,
    str::FromStr,
};

use crate::keys::DbKey;

static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("./migrations");

/// Sender value for reactions made by this account.
pub const ME: &str = "me";

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    /// The key does not open the file (wrong passphrase, or a different key).
    #[error("the database key does not match")]
    WrongKey,
    #[error("database error: {0}")]
    Db(#[from] sqlx::Error),
    #[error("migration failed: {0}")]
    Migrate(#[from] sqlx::migrate::MigrateError),
}

/// The message a reply points at, as carried in the reply itself.
#[derive(Debug, Clone, PartialEq)]
pub struct NewQuote {
    pub id: String,
    pub sender: Option<String>,
    pub preview: Option<String>,
}

/// Attachment metadata and the parameters to fetch it again.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct NewMedia {
    /// image, video, audio, document or sticker.
    pub media_type: &'static str,
    pub mime: Option<String>,
    pub file_name: Option<String>,
    pub size: Option<u64>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub duration: Option<u32>,
    pub voice: bool,
    pub thumb: Option<Vec<u8>>,
    pub direct_path: Option<String>,
    pub media_key: Option<Vec<u8>>,
    pub file_sha256: Option<Vec<u8>>,
    pub file_enc_sha256: Option<Vec<u8>>,
    /// Already in the cache (a file this account sent).
    pub local_file: Option<String>,
}

/// A stored attachment, as needed to download or serve it.
#[derive(Debug, Clone)]
pub struct MediaRow {
    pub media_type: String,
    pub mime: Option<String>,
    pub file_name: Option<String>,
    pub size: Option<u64>,
    pub direct_path: Option<String>,
    pub media_key: Option<Vec<u8>>,
    pub file_sha256: Option<Vec<u8>>,
    pub file_enc_sha256: Option<Vec<u8>>,
    pub local_file: Option<String>,
}

/// A message ready to be stored.
#[derive(Debug, Clone, PartialEq)]
pub struct NewMessage {
    pub chat: String,
    pub id: String,
    pub sender: String,
    pub from_me: bool,
    pub ts: i64,
    pub kind: MessageKind,
    pub body: Option<String>,
    pub status: MessageStatus,
    pub quote: Option<NewQuote>,
    pub media: Option<NewMedia>,
}

/// Per-chat state needed for notifications.
#[derive(Debug, Clone)]
pub struct ChatMeta {
    pub name: String,
    pub is_group: bool,
    pub archived: bool,
    pub muted: bool,
}

#[derive(Clone)]
pub struct Store {
    pool: SqlitePool,
}

pub fn kind_str(kind: MessageKind) -> &'static str {
    match kind {
        MessageKind::Text => "text",
        MessageKind::Image => "image",
        MessageKind::Video => "video",
        MessageKind::Audio => "audio",
        MessageKind::Document => "document",
        MessageKind::Sticker => "sticker",
        MessageKind::Location => "location",
        MessageKind::Contact => "contact",
        MessageKind::Poll => "poll",
    }
}

fn kind_from(s: &str) -> MessageKind {
    match s {
        "image" => MessageKind::Image,
        "video" => MessageKind::Video,
        "audio" => MessageKind::Audio,
        "document" => MessageKind::Document,
        "sticker" => MessageKind::Sticker,
        "location" => MessageKind::Location,
        "contact" => MessageKind::Contact,
        "poll" => MessageKind::Poll,
        _ => MessageKind::Text,
    }
}

fn status_int(s: MessageStatus) -> i64 {
    match s {
        MessageStatus::None => 0,
        MessageStatus::Sent => 1,
        MessageStatus::Delivered => 2,
        MessageStatus::Read => 3,
    }
}

fn status_from(i: i64) -> MessageStatus {
    match i {
        1 => MessageStatus::Sent,
        2 => MessageStatus::Delivered,
        3 => MessageStatus::Read,
        _ => MessageStatus::None,
    }
}

/// Fallback display name: the phone number for user JIDs, the raw user part otherwise.
pub fn fallback_name(jid: &str) -> String {
    match jid.split_once('@') {
        Some((user, "s.whatsapp.net" | "c.us")) => {
            let user = user.split([':', '.']).next().unwrap_or(user);
            format!("+{user}")
        }
        Some((user, _)) => user.to_owned(),
        None => jid.to_owned(),
    }
}

/// Label for a message kind in previews and quotes.
pub fn kind_label(kind: MessageKind) -> Option<&'static str> {
    Some(match kind {
        MessageKind::Text => return None,
        MessageKind::Image => "Photo",
        MessageKind::Video => "Video",
        MessageKind::Audio => "Audio",
        MessageKind::Document => "Document",
        MessageKind::Sticker => "Sticker",
        MessageKind::Location => "Location",
        MessageKind::Contact => "Contact",
        MessageKind::Poll => "Poll",
    })
}

/// Chat list preview: the body for text, a word for media.
pub fn preview(kind: Option<&str>, body: Option<String>) -> Option<String> {
    let Some(label) = kind_label(kind_from(kind?)) else {
        return body;
    };
    Some(match body.filter(|b| !b.is_empty()) {
        Some(caption) => format!("{label}: {caption}"),
        None => label.to_owned(),
    })
}

/// Stable, filename-safe token for a JID (FNV-1a 64). Not a secret: it only
/// keeps phone numbers out of cache file names and URLs.
pub fn avatar_token(jid: &str) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in jid.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{h:016x}")
}

pub fn media_url(chat: &str, id: &str, part: &str) -> String {
    format!("courier-media://media/{chat}/{id}/{part}")
}

pub fn avatar_url(jid: &str, picture_id: &str) -> String {
    // The version query makes WebKit refetch when the photo changes.
    let version = avatar_token(picture_id);
    format!("courier-media://avatar/{}?v={version}", avatar_token(jid))
}

/// Turn user input into an FTS5 query: every word is a quoted prefix term,
/// so FTS syntax characters in the input are inert.
fn fts_query(input: &str) -> Option<String> {
    let terms: Vec<String> = input
        .split_whitespace()
        .map(|w| w.replace('"', "\"\""))
        .filter(|w| !w.is_empty())
        .map(|w| format!("\"{w}\"*"))
        .collect();
    (!terms.is_empty()).then(|| terms.join(" "))
}

macro_rules! chat_select {
    ($tail:literal) => {
        concat!(
            "SELECT c.jid, COALESCE(c.name, NULLIF(ct.full_name, ''), NULLIF(ct.push_name, '')),
                c.is_group, c.last_ts, c.last_kind, c.last_body, c.last_from_me, c.unread,
                c.archived, c.pinned, c.muted_until, av.picture_id
             FROM chats c
             LEFT JOIN contacts ct ON ct.jid = c.jid
             LEFT JOIN avatars av ON av.jid = c.jid ",
            $tail
        )
    };
}

macro_rules! message_select {
    ($tail:literal) => {
        concat!(
            "SELECT m.chat_jid, m.id, m.sender,
                COALESCE(NULLIF(ct.full_name, ''), NULLIF(ct.push_name, '')),
                m.from_me, m.ts, m.kind, m.body, m.status,
                m.quoted_id, m.quoted_sender, m.quoted_preview,
                COALESCE(NULLIF(qc.full_name, ''), NULLIF(qc.push_name, '')),
                m.edited, m.revoked,
                md.media_type, md.mime, md.file_name, md.size, md.width, md.height,
                md.duration, md.voice, md.thumb IS NOT NULL, md.local_file IS NOT NULL
             FROM messages m
             LEFT JOIN contacts ct ON ct.jid = m.sender
             LEFT JOIN contacts qc ON qc.jid = m.quoted_sender
             LEFT JOIN media md ON md.chat_jid = m.chat_jid AND md.msg_id = m.id ",
            $tail
        )
    };
}

impl Store {
    /// Open (creating if needed) and migrate. Fails with [`StoreError::WrongKey`]
    /// when the key does not decrypt an existing file.
    pub async fn open(path: &Path, key: &DbKey) -> Result<Self, StoreError> {
        let options = SqliteConnectOptions::from_str("sqlite://")?
            .filename(path)
            .create_if_missing(true)
            // sqlx runs `key` before any other pragma (SQLCipher requirement).
            .pragma("key", key.pragma_value().to_string())
            .journal_mode(SqliteJournalMode::Wal)
            .synchronous(SqliteSynchronous::Normal)
            .foreign_keys(true);
        let pool = match SqlitePoolOptions::new()
            .max_connections(4)
            .connect_with(options)
            .await
        {
            Ok(pool) => pool,
            Err(e) if is_not_a_database(&e) => return Err(StoreError::WrongKey),
            Err(e) => return Err(e.into()),
        };
        // An encrypted file opened with the wrong key fails on first read.
        if let Err(e) = sqlx::query("SELECT count(*) FROM sqlite_master")
            .fetch_one(&pool)
            .await
        {
            return Err(if is_not_a_database(&e) {
                StoreError::WrongKey
            } else {
                e.into()
            });
        }
        MIGRATOR.run(&pool).await?;
        Ok(Self { pool })
    }

    /// A transaction that takes the write lock at once. A plain `begin` takes
    /// it at the first write; if that follows a read and another connection
    /// wrote in between, SQLite fails it as SQLITE_BUSY_SNAPSHOT (517), which
    /// the busy timeout does not retry. Waiting for the lock here does.
    async fn write(&self) -> Result<Transaction<'static, Sqlite>, StoreError> {
        Ok(self.pool.begin_with("BEGIN IMMEDIATE").await?)
    }

    pub async fn close(&self) {
        self.pool.close().await;
    }

    /// SQLCipher's version string; empty if plain SQLite was linked by mistake.
    pub async fn cipher_version(&self) -> Result<String, StoreError> {
        let row = sqlx::query("PRAGMA cipher_version")
            .fetch_optional(&self.pool)
            .await?;
        Ok(row
            .and_then(|r| r.try_get::<String, _>(0).ok())
            .unwrap_or_default())
    }

    // ---- Contacts and aliases ------------------------------------------------

    pub async fn set_contact(&self, jid: &str, push_name: &str) -> Result<(), StoreError> {
        if push_name.is_empty() {
            return Ok(());
        }
        sqlx::query(
            "INSERT INTO contacts (jid, push_name) VALUES (?1, ?2)
             ON CONFLICT (jid) DO UPDATE SET push_name = excluded.push_name",
        )
        .bind(jid)
        .bind(push_name)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// A name from the phone's address book. Returns whether it changed.
    pub async fn set_full_name(&self, jid: &str, full_name: &str) -> Result<bool, StoreError> {
        if full_name.is_empty() {
            return Ok(false);
        }
        let n = sqlx::query(
            "INSERT INTO contacts (jid, push_name, full_name) VALUES (?1, '', ?2)
             ON CONFLICT (jid) DO UPDATE SET full_name = excluded.full_name
             WHERE contacts.full_name IS NOT excluded.full_name",
        )
        .bind(jid)
        .bind(full_name)
        .execute(&self.pool)
        .await?
        .rows_affected();
        Ok(n > 0)
    }

    /// Saved contacts with a phone-number JID, by name.
    pub async fn contacts(&self) -> Result<Vec<Contact>, StoreError> {
        let rows = sqlx::query(
            "SELECT jid, full_name FROM contacts
             WHERE full_name IS NOT NULL AND full_name != '' AND jid LIKE '%@s.whatsapp.net'
             ORDER BY full_name COLLATE NOCASE",
        )
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|r| Contact {
                id: r.get(0),
                name: r.get(1),
            })
            .collect())
    }

    /// The phone-number JID for a LID when the pair is known; otherwise the input.
    pub async fn canonical(&self, jid: &str) -> Result<String, StoreError> {
        if !jid.ends_with("@lid") {
            return Ok(jid.to_owned());
        }
        let pn: Option<String> = sqlx::query_scalar("SELECT pn FROM aliases WHERE lid = ?1")
            .bind(jid)
            .fetch_optional(&self.pool)
            .await?;
        Ok(pn.unwrap_or_else(|| jid.to_owned()))
    }

    /// Record that `lid` and `pn` are one person, and fold anything stored
    /// under the LID into the phone-number JID. Returns whether rows moved.
    pub async fn set_alias(&self, lid: &str, pn: &str) -> Result<bool, StoreError> {
        if !lid.ends_with("@lid") || !pn.ends_with("@s.whatsapp.net") {
            return Ok(false);
        }
        // Nearly always known already: find out without the write lock.
        let known: Option<String> = sqlx::query_scalar("SELECT pn FROM aliases WHERE lid = ?1")
            .bind(lid)
            .fetch_optional(&self.pool)
            .await?;
        if known.as_deref() == Some(pn) {
            return Ok(false);
        }
        let mut tx = self.write().await?;
        sqlx::query(
            "INSERT INTO aliases (lid, pn) VALUES (?1, ?2)
             ON CONFLICT (lid) DO UPDATE SET pn = excluded.pn",
        )
        .bind(lid)
        .bind(pn)
        .execute(&mut *tx)
        .await?;

        let mut moved = 0u64;
        for sql in [
            "UPDATE OR IGNORE messages SET chat_jid = ?2 WHERE chat_jid = ?1",
            "DELETE FROM messages WHERE chat_jid = ?1",
            "UPDATE messages SET sender = ?2 WHERE sender = ?1",
            "UPDATE messages SET quoted_sender = ?2 WHERE quoted_sender = ?1",
            "UPDATE OR IGNORE reactions SET chat_jid = ?2 WHERE chat_jid = ?1",
            "DELETE FROM reactions WHERE chat_jid = ?1",
            "UPDATE OR IGNORE reactions SET sender = ?2 WHERE sender = ?1",
            "DELETE FROM reactions WHERE sender = ?1",
        ] {
            moved += sqlx::query(sql)
                .bind(lid)
                .bind(pn)
                .execute(&mut *tx)
                .await?
                .rows_affected();
        }
        // Merge the chat row: keep the newer preview, sum unread, keep any flag.
        moved += sqlx::query(
            "INSERT INTO chats (jid, name, is_group, unread, last_ts, last_kind, last_body,
                                last_from_me, archived, pinned, muted_until)
             SELECT ?2, name, is_group, unread, last_ts, last_kind, last_body,
                    last_from_me, archived, pinned, muted_until
             FROM chats WHERE jid = ?1
             ON CONFLICT (jid) DO UPDATE SET
               name = COALESCE(chats.name, excluded.name),
               unread = chats.unread + excluded.unread,
               last_kind = CASE WHEN excluded.last_ts > chats.last_ts THEN excluded.last_kind ELSE chats.last_kind END,
               last_body = CASE WHEN excluded.last_ts > chats.last_ts THEN excluded.last_body ELSE chats.last_body END,
               last_from_me = CASE WHEN excluded.last_ts > chats.last_ts THEN excluded.last_from_me ELSE chats.last_from_me END,
               last_ts = MAX(chats.last_ts, excluded.last_ts),
               archived = MAX(chats.archived, excluded.archived),
               pinned = MAX(chats.pinned, excluded.pinned)",
        )
        .bind(lid)
        .bind(pn)
        .execute(&mut *tx)
        .await?
        .rows_affected();
        sqlx::query("DELETE FROM chats WHERE jid = ?1")
            .bind(lid)
            .execute(&mut *tx)
            .await?;
        // A name saved under the LID still names the person.
        sqlx::query(
            "INSERT INTO contacts (jid, push_name, full_name)
             SELECT ?2, push_name, full_name FROM contacts WHERE jid = ?1
             ON CONFLICT (jid) DO UPDATE SET
               full_name = COALESCE(contacts.full_name, excluded.full_name),
               push_name = CASE WHEN contacts.push_name = '' THEN excluded.push_name ELSE contacts.push_name END",
        )
        .bind(lid)
        .bind(pn)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(moved > 0)
    }

    // ---- Chats ------------------------------------------------------------------

    /// Chat metadata from history sync. `unread` overwrites when given.
    #[allow(clippy::too_many_arguments)]
    pub async fn upsert_chat(
        &self,
        jid: &str,
        name: Option<&str>,
        is_group: bool,
        unread: Option<u32>,
        ts: i64,
        archived: bool,
        pinned: bool,
        muted_until: i64,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO chats (jid, name, is_group, unread, last_ts, archived, pinned, muted_until)
             VALUES (?1, ?2, ?3, COALESCE(?4, 0), ?5, ?6, ?7, ?8)
             ON CONFLICT (jid) DO UPDATE SET
               name = COALESCE(excluded.name, chats.name),
               is_group = excluded.is_group,
               unread = COALESCE(?4, chats.unread),
               last_ts = MAX(chats.last_ts, excluded.last_ts),
               archived = excluded.archived,
               pinned = excluded.pinned,
               muted_until = excluded.muted_until",
        )
        .bind(jid)
        .bind(name.filter(|n| !n.is_empty()))
        .bind(is_group)
        .bind(unread.map(i64::from))
        .bind(ts)
        .bind(archived)
        .bind(pinned)
        .bind(muted_until)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn set_chat_name(&self, jid: &str, name: &str) -> Result<bool, StoreError> {
        if name.is_empty() {
            return Ok(false);
        }
        let n = sqlx::query(
            "INSERT INTO chats (jid, name, is_group) VALUES (?1, ?2, ?3)
             ON CONFLICT (jid) DO UPDATE SET name = excluded.name
             WHERE chats.name IS NOT excluded.name",
        )
        .bind(jid)
        .bind(name)
        .bind(jid.ends_with("@g.us"))
        .execute(&self.pool)
        .await?
        .rows_affected();
        Ok(n > 0)
    }

    /// Groups whose subject is still unknown.
    pub async fn unnamed_groups(&self, limit: u32) -> Result<Vec<String>, StoreError> {
        Ok(sqlx::query_scalar(
            "SELECT jid FROM chats WHERE is_group = 1 AND name IS NULL
             ORDER BY last_ts DESC LIMIT ?1",
        )
        .bind(i64::from(limit))
        .fetch_all(&self.pool)
        .await?)
    }

    /// Archive, pin or mute (`muted_until`: unix seconds, 0 none, -1 always).
    pub async fn set_chat_flags(
        &self,
        jid: &str,
        archived: Option<bool>,
        pinned: Option<bool>,
        muted_until: Option<i64>,
    ) -> Result<bool, StoreError> {
        let n = sqlx::query(
            "UPDATE chats SET
               archived = COALESCE(?2, archived),
               pinned = COALESCE(?3, pinned),
               muted_until = COALESCE(?4, muted_until)
             WHERE jid = ?1",
        )
        .bind(jid)
        .bind(archived)
        .bind(pinned)
        .bind(muted_until)
        .execute(&self.pool)
        .await?
        .rows_affected();
        Ok(n > 0)
    }

    pub async fn chat_meta(&self, jid: &str, now: i64) -> Result<Option<ChatMeta>, StoreError> {
        let row = sqlx::query(chat_select!("WHERE c.jid = ?1"))
            .bind(jid)
            .fetch_optional(&self.pool)
            .await?;
        Ok(row.map(|r| {
            let summary = row_to_chat(&r);
            ChatMeta {
                name: summary.name,
                is_group: summary.is_group,
                archived: summary.archived,
                muted: summary.muted_until == -1 || summary.muted_until > now,
            }
        }))
    }

    /// Insert messages in one transaction. Duplicates are skipped. When
    /// `count_unread` is set, new incoming messages raise their chat's count;
    /// a new message also unarchives its chat unless the chat is muted, as on
    /// the phone. Returns the rows that were new, and the chats they touched.
    pub async fn insert_messages(
        &self,
        messages: &[NewMessage],
        count_unread: bool,
    ) -> Result<(Vec<NewMessage>, Vec<String>), StoreError> {
        let mut tx = self.write().await?;
        let mut added = Vec::new();
        let mut chats: Vec<String> = Vec::new();
        for m in messages {
            let inserted = sqlx::query(
                "INSERT INTO messages (chat_jid, id, sender, from_me, ts, kind, body, status,
                                       quoted_id, quoted_sender, quoted_preview)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
                 ON CONFLICT (chat_jid, id) DO NOTHING",
            )
            .bind(&m.chat)
            .bind(&m.id)
            .bind(&m.sender)
            .bind(m.from_me)
            .bind(m.ts)
            .bind(kind_str(m.kind))
            .bind(&m.body)
            .bind(status_int(m.status))
            .bind(m.quote.as_ref().map(|q| &q.id))
            .bind(m.quote.as_ref().and_then(|q| q.sender.as_ref()))
            .bind(m.quote.as_ref().and_then(|q| q.preview.as_ref()))
            .execute(&mut *tx)
            .await?
            .rows_affected()
                > 0;
            if !inserted {
                continue;
            }
            if let Some(md) = &m.media {
                sqlx::query(
                    "INSERT OR REPLACE INTO media (chat_jid, msg_id, media_type, mime, file_name,
                        size, width, height, duration, voice, thumb, direct_path, media_key,
                        file_sha256, file_enc_sha256, local_file, last_access)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)",
                )
                .bind(&m.chat)
                .bind(&m.id)
                .bind(md.media_type)
                .bind(&md.mime)
                .bind(&md.file_name)
                .bind(md.size.and_then(|n| i64::try_from(n).ok()))
                .bind(md.width.map(i64::from))
                .bind(md.height.map(i64::from))
                .bind(md.duration.map(i64::from))
                .bind(md.voice)
                .bind(&md.thumb)
                .bind(&md.direct_path)
                .bind(&md.media_key)
                .bind(&md.file_sha256)
                .bind(&md.file_enc_sha256)
                .bind(&md.local_file)
                .bind(m.ts)
                .execute(&mut *tx)
                .await?;
            }
            let live_incoming = count_unread && !m.from_me;
            sqlx::query(
                "INSERT INTO chats (jid, is_group, unread, last_ts, last_kind, last_body, last_from_me)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT (jid) DO UPDATE SET
                   unread = chats.unread + ?3,
                   last_kind = CASE WHEN ?4 >= chats.last_ts OR chats.last_kind IS NULL THEN ?5 ELSE chats.last_kind END,
                   last_body = CASE WHEN ?4 >= chats.last_ts OR chats.last_kind IS NULL THEN ?6 ELSE chats.last_body END,
                   last_from_me = CASE WHEN ?4 >= chats.last_ts OR chats.last_kind IS NULL THEN ?7 ELSE chats.last_from_me END,
                   last_ts = MAX(chats.last_ts, ?4),
                   archived = CASE WHEN ?8 AND chats.muted_until = 0 THEN 0 ELSE chats.archived END",
            )
            .bind(&m.chat)
            .bind(m.chat.ends_with("@g.us"))
            .bind(i64::from(live_incoming))
            .bind(m.ts)
            .bind(kind_str(m.kind))
            .bind(&m.body)
            .bind(m.from_me)
            .bind(live_incoming)
            .execute(&mut *tx)
            .await?;
            if !chats.contains(&m.chat) {
                chats.push(m.chat.clone());
            }
            added.push(m.clone());
        }
        tx.commit().await?;
        Ok((added, chats))
    }

    // ---- Message changes ---------------------------------------------------------

    /// New text for an edited message. Returns whether a stored row changed.
    pub async fn apply_edit(
        &self,
        chat: &str,
        id: &str,
        body: Option<&str>,
    ) -> Result<bool, StoreError> {
        let n = sqlx::query(
            "UPDATE messages SET body = ?3, edited = 1
             WHERE chat_jid = ?1 AND id = ?2 AND revoked = 0",
        )
        .bind(chat)
        .bind(id)
        .bind(body)
        .execute(&self.pool)
        .await?
        .rows_affected();
        if n > 0 {
            self.refresh_preview(chat).await?;
        }
        Ok(n > 0)
    }

    /// Deleted for everyone: drop the text and reactions, keep a marker row.
    pub async fn revoke(&self, chat: &str, id: &str) -> Result<bool, StoreError> {
        let mut tx = self.write().await?;
        let n = sqlx::query(
            "UPDATE messages SET body = NULL, revoked = 1, quoted_id = NULL,
                quoted_sender = NULL, quoted_preview = NULL
             WHERE chat_jid = ?1 AND id = ?2 AND revoked = 0",
        )
        .bind(chat)
        .bind(id)
        .execute(&mut *tx)
        .await?
        .rows_affected();
        sqlx::query("DELETE FROM reactions WHERE chat_jid = ?1 AND msg_id = ?2")
            .bind(chat)
            .bind(id)
            .execute(&mut *tx)
            .await?;
        // The attachment goes with the text; its cached file is swept later.
        sqlx::query(
            "UPDATE media SET direct_path = NULL, media_key = NULL, thumb = NULL
             WHERE chat_jid = ?1 AND msg_id = ?2",
        )
        .bind(chat)
        .bind(id)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        if n > 0 {
            self.refresh_preview(chat).await?;
        }
        Ok(n > 0)
    }

    /// Deleted for me: the row goes away.
    pub async fn delete_message(&self, chat: &str, id: &str) -> Result<bool, StoreError> {
        let mut tx = self.write().await?;
        let n = sqlx::query("DELETE FROM messages WHERE chat_jid = ?1 AND id = ?2")
            .bind(chat)
            .bind(id)
            .execute(&mut *tx)
            .await?
            .rows_affected();
        sqlx::query("DELETE FROM reactions WHERE chat_jid = ?1 AND msg_id = ?2")
            .bind(chat)
            .bind(id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        if n > 0 {
            self.refresh_preview(chat).await?;
        }
        Ok(n > 0)
    }

    /// One reaction per sender; an empty emoji removes it. Returns whether
    /// anything changed.
    pub async fn set_reaction(
        &self,
        chat: &str,
        msg_id: &str,
        sender: &str,
        emoji: &str,
        ts: i64,
    ) -> Result<bool, StoreError> {
        let n = if emoji.is_empty() {
            sqlx::query("DELETE FROM reactions WHERE chat_jid = ?1 AND msg_id = ?2 AND sender = ?3")
                .bind(chat)
                .bind(msg_id)
                .bind(sender)
                .execute(&self.pool)
                .await?
                .rows_affected()
        } else {
            // Older reactions never overwrite newer ones (offline redelivery).
            sqlx::query(
                "INSERT INTO reactions (chat_jid, msg_id, sender, emoji, ts) VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT (chat_jid, msg_id, sender) DO UPDATE SET emoji = excluded.emoji, ts = excluded.ts
                 WHERE excluded.ts >= reactions.ts AND reactions.emoji IS NOT excluded.emoji",
            )
            .bind(chat)
            .bind(msg_id)
            .bind(sender)
            .bind(emoji)
            .bind(ts)
            .execute(&self.pool)
            .await?
            .rows_affected()
        };
        Ok(n > 0)
    }

    /// Recompute a chat's preview from its newest remaining message.
    async fn refresh_preview(&self, chat: &str) -> Result<(), StoreError> {
        sqlx::query(
            "UPDATE chats SET
               last_kind = (SELECT CASE WHEN revoked THEN 'text' ELSE kind END FROM messages
                            WHERE chat_jid = ?1 ORDER BY ts DESC LIMIT 1),
               last_body = (SELECT CASE WHEN revoked THEN 'This message was deleted' ELSE body END
                            FROM messages WHERE chat_jid = ?1 ORDER BY ts DESC LIMIT 1),
               last_from_me = COALESCE((SELECT from_me FROM messages WHERE chat_jid = ?1
                            ORDER BY ts DESC LIMIT 1), 0)
             WHERE jid = ?1",
        )
        .bind(chat)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Raise the receipt state of our own messages; never lowers it.
    /// Returns the ids that changed.
    pub async fn raise_status(
        &self,
        chat: &str,
        ids: &[String],
        status: MessageStatus,
    ) -> Result<Vec<String>, StoreError> {
        let mut changed = Vec::new();
        let mut tx = self.write().await?;
        for id in ids {
            let n = sqlx::query(
                "UPDATE messages SET status = ?3
                 WHERE chat_jid = ?1 AND id = ?2 AND from_me = 1 AND status < ?3",
            )
            .bind(chat)
            .bind(id)
            .bind(status_int(status))
            .execute(&mut *tx)
            .await?
            .rows_affected();
            if n > 0 {
                changed.push(id.clone());
            }
        }
        tx.commit().await?;
        Ok(changed)
    }

    // ---- Unread -----------------------------------------------------------------

    /// The newest `unread` incoming messages, as `(id, sender)`, then zero the count.
    pub async fn take_unread(&self, chat: &str) -> Result<Vec<(String, String)>, StoreError> {
        let mut tx = self.write().await?;
        let unread: i64 = sqlx::query_scalar("SELECT unread FROM chats WHERE jid = ?1")
            .bind(chat)
            .fetch_optional(&mut *tx)
            .await?
            .unwrap_or(0);
        let rows = if unread > 0 {
            sqlx::query(
                "SELECT id, sender FROM messages WHERE chat_jid = ?1 AND from_me = 0
                 ORDER BY ts DESC LIMIT ?2",
            )
            .bind(chat)
            .bind(unread.min(500))
            .fetch_all(&mut *tx)
            .await?
            .into_iter()
            .map(|r| (r.get::<String, _>(0), r.get::<String, _>(1)))
            .collect()
        } else {
            Vec::new()
        };
        sqlx::query("UPDATE chats SET unread = 0 WHERE jid = ?1")
            .bind(chat)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(rows)
    }

    pub async fn clear_unread(&self, chat: &str) -> Result<bool, StoreError> {
        let n = sqlx::query("UPDATE chats SET unread = 0 WHERE jid = ?1 AND unread > 0")
            .bind(chat)
            .execute(&self.pool)
            .await?
            .rows_affected();
        Ok(n > 0)
    }

    /// Unread total over chats that are neither muted nor archived (as the
    /// phone's badge counts them).
    pub async fn total_unread(&self, now: i64) -> Result<u32, StoreError> {
        let n: i64 = sqlx::query_scalar(
            "SELECT COALESCE(SUM(unread), 0) FROM chats
             WHERE archived = 0 AND muted_until != -1 AND muted_until <= ?1",
        )
        .bind(now)
        .fetch_one(&self.pool)
        .await?;
        Ok(u32::try_from(n).unwrap_or(u32::MAX))
    }

    // ---- Reads ------------------------------------------------------------------

    pub async fn chats(&self, only: Option<&[String]>) -> Result<Vec<ChatSummary>, StoreError> {
        let rows = match only {
            None => {
                sqlx::query(chat_select!("ORDER BY c.pinned DESC, c.last_ts DESC"))
                    .fetch_all(&self.pool)
                    .await?
            }
            Some(jids) => {
                let mut rows = Vec::new();
                let unique: HashSet<&String> = jids.iter().collect();
                for jid in unique {
                    if let Some(row) = sqlx::query(chat_select!("WHERE c.jid = ?1"))
                        .bind(jid)
                        .fetch_optional(&self.pool)
                        .await?
                    {
                        rows.push(row);
                    }
                }
                rows
            }
        };
        Ok(rows.iter().map(row_to_chat).collect())
    }

    pub async fn messages(
        &self,
        chat: &str,
        before: Option<i64>,
        limit: u32,
    ) -> Result<Vec<ChatMessage>, StoreError> {
        let rows = sqlx::query(message_select!(
            "WHERE m.chat_jid = ?1 AND m.ts < ?2 ORDER BY m.ts DESC LIMIT ?3"
        ))
        .bind(chat)
        .bind(before.unwrap_or(i64::MAX))
        .bind(i64::from(limit))
        .fetch_all(&self.pool)
        .await?;
        let mut messages: Vec<ChatMessage> = rows.iter().map(row_to_message).collect();
        self.attach_reactions(chat, &mut messages).await?;
        Ok(messages)
    }

    pub async fn message(&self, chat: &str, id: &str) -> Result<Option<ChatMessage>, StoreError> {
        let row = sqlx::query(message_select!("WHERE m.chat_jid = ?1 AND m.id = ?2"))
            .bind(chat)
            .bind(id)
            .fetch_optional(&self.pool)
            .await?;
        let Some(row) = row else { return Ok(None) };
        let mut messages = vec![row_to_message(&row)];
        self.attach_reactions(chat, &mut messages).await?;
        Ok(messages.pop())
    }

    async fn attach_reactions(
        &self,
        chat: &str,
        messages: &mut [ChatMessage],
    ) -> Result<(), StoreError> {
        if messages.is_empty() {
            return Ok(());
        }
        let oldest = messages.iter().map(|m| m.ts).min().unwrap_or(0);
        // One query for the page: reactions on messages of this chat at or after the oldest.
        let rows = sqlx::query(
            "SELECT r.msg_id, r.emoji, r.sender FROM reactions r
             JOIN messages m ON m.chat_jid = r.chat_jid AND m.id = r.msg_id
             WHERE r.chat_jid = ?1 AND m.ts >= ?2
             ORDER BY r.ts",
        )
        .bind(chat)
        .bind(oldest)
        .fetch_all(&self.pool)
        .await?;
        let mut by_msg: HashMap<String, BTreeMap<String, (u32, bool)>> = HashMap::new();
        let mut order: HashMap<String, Vec<String>> = HashMap::new();
        for r in rows {
            let (msg, emoji, sender): (String, String, String) = (r.get(0), r.get(1), r.get(2));
            let entry = by_msg.entry(msg.clone()).or_default();
            if !entry.contains_key(&emoji) {
                order.entry(msg.clone()).or_default().push(emoji.clone());
            }
            let slot = entry.entry(emoji).or_insert((0, false));
            slot.0 += 1;
            slot.1 |= sender == ME;
        }
        for m in messages.iter_mut() {
            if let (Some(counts), Some(order)) = (by_msg.get(&m.id), order.get(&m.id)) {
                m.reactions = order
                    .iter()
                    .filter_map(|e| {
                        counts.get(e).map(|&(count, mine)| Reaction {
                            emoji: e.clone(),
                            count,
                            mine,
                        })
                    })
                    .collect();
            }
        }
        Ok(())
    }

    pub async fn search(&self, query: &str, limit: u32) -> Result<Vec<SearchHit>, StoreError> {
        let Some(fts) = fts_query(query) else {
            return Ok(Vec::new());
        };
        let rows = sqlx::query(
            "SELECT f.chat_jid, f.id, m.ts, m.from_me,
                    snippet(messages_fts, 0, char(1), char(2), '…', 12),
                    COALESCE(c.name, NULLIF(ct.full_name, ''), NULLIF(ct.push_name, ''))
             FROM messages_fts f
             JOIN messages m ON m.chat_jid = f.chat_jid AND m.id = f.id
             LEFT JOIN chats c ON c.jid = f.chat_jid
             LEFT JOIN contacts ct ON ct.jid = f.chat_jid
             WHERE messages_fts MATCH ?1 AND m.revoked = 0
             ORDER BY m.ts DESC LIMIT ?2",
        )
        .bind(fts)
        .bind(i64::from(limit))
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|r| {
                let chat: String = r.get(0);
                let name: Option<String> = r.get(5);
                SearchHit {
                    chat_name: name.unwrap_or_else(|| fallback_name(&chat)),
                    chat,
                    id: r.get(1),
                    ts: r.get(2),
                    from_me: r.get(3),
                    snippet: r.get(4),
                }
            })
            .collect())
    }

    // ---- Media ------------------------------------------------------------------

    pub async fn media(&self, chat: &str, id: &str) -> Result<Option<MediaRow>, StoreError> {
        let row = sqlx::query(
            "SELECT media_type, mime, file_name, size, direct_path, media_key, file_sha256,
                    file_enc_sha256, local_file
             FROM media WHERE chat_jid = ?1 AND msg_id = ?2",
        )
        .bind(chat)
        .bind(id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(|r| MediaRow {
            media_type: r.get(0),
            mime: r.get(1),
            file_name: r.get(2),
            size: r
                .get::<Option<i64>, _>(3)
                .and_then(|n| u64::try_from(n).ok()),
            direct_path: r.get(4),
            media_key: r.get(5),
            file_sha256: r.get(6),
            file_enc_sha256: r.get(7),
            local_file: r.get(8),
        }))
    }

    pub async fn media_thumb(&self, chat: &str, id: &str) -> Result<Option<Vec<u8>>, StoreError> {
        Ok(
            sqlx::query_scalar("SELECT thumb FROM media WHERE chat_jid = ?1 AND msg_id = ?2")
                .bind(chat)
                .bind(id)
                .fetch_optional(&self.pool)
                .await?
                .flatten(),
        )
    }

    /// Record (or clear) the cached file, and mark it as just used.
    pub async fn set_local_file(
        &self,
        chat: &str,
        id: &str,
        file: Option<&str>,
        now: i64,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "UPDATE media SET local_file = ?3, last_access = ?4 WHERE chat_jid = ?1 AND msg_id = ?2",
        )
        .bind(chat)
        .bind(id)
        .bind(file)
        .bind(now)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Point an attachment at a fresh copy on WhatsApp's servers.
    pub async fn set_media_path(
        &self,
        chat: &str,
        id: &str,
        direct_path: &str,
    ) -> Result<(), StoreError> {
        sqlx::query("UPDATE media SET direct_path = ?3 WHERE chat_jid = ?1 AND msg_id = ?2")
            .bind(chat)
            .bind(id)
            .bind(direct_path)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn touch_media(&self, chat: &str, id: &str, now: i64) -> Result<(), StoreError> {
        sqlx::query("UPDATE media SET last_access = ?3 WHERE chat_jid = ?1 AND msg_id = ?2")
            .bind(chat)
            .bind(id)
            .bind(now)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Cached files, least recently used first: `(chat, id, file)`.
    pub async fn cached_media(&self) -> Result<Vec<(String, String, String)>, StoreError> {
        let rows = sqlx::query(
            "SELECT chat_jid, msg_id, local_file FROM media
             WHERE local_file IS NOT NULL ORDER BY last_access",
        )
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|r| (r.get(0), r.get(1), r.get(2)))
            .collect())
    }

    pub async fn forget_cached_media(&self) -> Result<(), StoreError> {
        sqlx::query("UPDATE media SET local_file = NULL WHERE local_file IS NOT NULL")
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    // ---- Calls --------------------------------------------------------------------

    /// Record a finished call; a later record for the same id replaces it
    /// (a missed-call notice after a ring that Courier saw, for instance).
    pub async fn add_call(&self, r: &CallRecord) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO calls (id, peer, incoming, video, ts, duration, outcome)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT (id) DO UPDATE SET duration = MAX(calls.duration, excluded.duration),
               outcome = CASE WHEN calls.outcome = 'answered' THEN calls.outcome ELSE excluded.outcome END",
        )
        .bind(&r.id)
        .bind(&r.peer)
        .bind(r.incoming)
        .bind(r.video)
        .bind(r.ts)
        .bind(i64::from(r.duration))
        .bind(outcome_str(r.outcome))
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn calls(&self, limit: u32) -> Result<Vec<CallRecord>, StoreError> {
        let rows = sqlx::query(
            "SELECT k.id, k.peer, COALESCE(c.name, NULLIF(ct.full_name, ''), NULLIF(ct.push_name, '')),
                    k.incoming, k.video, k.ts, k.duration, k.outcome
             FROM calls k
             LEFT JOIN chats c ON c.jid = k.peer
             LEFT JOIN contacts ct ON ct.jid = k.peer
             ORDER BY k.ts DESC LIMIT ?1",
        )
        .bind(i64::from(limit))
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|r| {
                let peer: String = r.get(1);
                let name: Option<String> = r.get(2);
                let outcome: String = r.get(7);
                CallRecord {
                    id: r.get(0),
                    name: name.unwrap_or_else(|| fallback_name(&peer)),
                    peer,
                    incoming: r.get(3),
                    video: r.get(4),
                    ts: r.get(5),
                    duration: u32::try_from(r.get::<i64, _>(6)).unwrap_or(0),
                    outcome: outcome_from(&outcome),
                }
            })
            .collect())
    }

    /// Display name and photo for a JID, as the chat list shows them.
    pub async fn display(&self, jid: &str) -> Result<(String, Option<String>), StoreError> {
        let row = sqlx::query(chat_select!("WHERE c.jid = ?1"))
            .bind(jid)
            .fetch_optional(&self.pool)
            .await?;
        if let Some(r) = row {
            let chat = row_to_chat(&r);
            return Ok((chat.name, chat.avatar));
        }
        let name: Option<String> = sqlx::query_scalar(
            "SELECT COALESCE(NULLIF(full_name, ''), NULLIF(push_name, '')) FROM contacts WHERE jid = ?1",
        )
        .bind(jid)
        .fetch_optional(&self.pool)
        .await?
        .flatten();
        Ok((name.unwrap_or_else(|| fallback_name(jid)), None))
    }

    // ---- Avatars ---------------------------------------------------------------

    /// Chats whose photo was never checked, or not since `stale_before`.
    pub async fn avatars_due(
        &self,
        stale_before: i64,
        limit: u32,
    ) -> Result<Vec<(String, Option<String>)>, StoreError> {
        let rows = sqlx::query(
            "SELECT c.jid, av.picture_id FROM chats c LEFT JOIN avatars av ON av.jid = c.jid
             WHERE av.checked_at IS NULL OR av.checked_at < ?1
             ORDER BY c.pinned DESC, c.last_ts DESC LIMIT ?2",
        )
        .bind(stale_before)
        .bind(i64::from(limit))
        .fetch_all(&self.pool)
        .await?;
        Ok(rows.into_iter().map(|r| (r.get(0), r.get(1))).collect())
    }

    pub async fn set_avatar(
        &self,
        jid: &str,
        picture_id: Option<&str>,
        now: i64,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO avatars (jid, picture_id, checked_at) VALUES (?1, ?2, ?3)
             ON CONFLICT (jid) DO UPDATE SET picture_id = excluded.picture_id, checked_at = excluded.checked_at",
        )
        .bind(jid)
        .bind(picture_id)
        .bind(now)
        .execute(&self.pool)
        .await?;
        Ok(())
    }
}

fn outcome_str(o: CallOutcome) -> &'static str {
    match o {
        CallOutcome::Answered => "answered",
        CallOutcome::Missed => "missed",
        CallOutcome::Declined => "declined",
        CallOutcome::Cancelled => "cancelled",
        CallOutcome::Elsewhere => "elsewhere",
        CallOutcome::Failed => "failed",
    }
}

fn outcome_from(s: &str) -> CallOutcome {
    match s {
        "answered" => CallOutcome::Answered,
        "declined" => CallOutcome::Declined,
        "cancelled" => CallOutcome::Cancelled,
        "elsewhere" => CallOutcome::Elsewhere,
        "failed" => CallOutcome::Failed,
        _ => CallOutcome::Missed,
    }
}

fn row_to_chat(r: &sqlx::sqlite::SqliteRow) -> ChatSummary {
    let jid: String = r.get(0);
    let name: Option<String> = r.get(1);
    let kind: Option<String> = r.get(4);
    let picture: Option<String> = r.get(11);
    ChatSummary {
        name: name
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| fallback_name(&jid)),
        is_group: r.get(2),
        last_ts: r.get(3),
        last_preview: preview(kind.as_deref(), r.get(5)),
        last_from_me: r.get(6),
        unread: u32::try_from(r.get::<i64, _>(7)).unwrap_or(0),
        archived: r.get(8),
        pinned: r.get(9),
        muted_until: r.get(10),
        avatar: picture.map(|p| avatar_url(&jid, &p)),
        id: jid,
    }
}

fn row_to_message(r: &sqlx::sqlite::SqliteRow) -> ChatMessage {
    let kind: String = r.get(6);
    let quoted_id: Option<String> = r.get(9);
    let quoted_sender: Option<String> = r.get(10);
    ChatMessage {
        chat: r.get(0),
        id: r.get(1),
        sender: r.get(2),
        sender_name: r.get(3),
        from_me: r.get(4),
        ts: r.get(5),
        kind: kind_from(&kind),
        text: r.get(7),
        status: status_from(r.get(8)),
        quote: quoted_id.map(|id| Quote {
            id,
            from_me: quoted_sender.as_deref() == Some(ME),
            sender: quoted_sender.filter(|s| s != ME),
            preview: r.get(11),
            sender_name: r.get(12),
        }),
        edited: r.get(13),
        revoked: r.get(14),
        reactions: Vec::new(),
        media: row_media(r),
    }
}

fn row_media(r: &sqlx::sqlite::SqliteRow) -> Option<MediaInfo> {
    let _: String = r.get::<Option<String>, _>(15)?;
    let chat: String = r.get(0);
    let id: String = r.get(1);
    let u32_of = |i: usize| {
        r.get::<Option<i64>, _>(i)
            .and_then(|n| u32::try_from(n).ok())
    };
    Some(MediaInfo {
        url: media_url(&chat, &id, "file"),
        thumb_url: r.get::<bool, _>(23).then(|| media_url(&chat, &id, "thumb")),
        mime: r.get(16),
        file_name: r.get(17),
        size: r
            .get::<Option<i64>, _>(18)
            .and_then(|n| u64::try_from(n).ok()),
        width: u32_of(19),
        height: u32_of(20),
        duration: u32_of(21),
        voice: r.get(22),
        downloaded: r.get(24),
    })
}

fn is_not_a_database(e: &sqlx::Error) -> bool {
    // SQLITE_NOTADB (26): what SQLCipher reports for a wrong key.
    match e {
        sqlx::Error::Database(db) => {
            db.code().as_deref() == Some("26") || db.message().contains("not a database")
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msg(chat: &str, id: &str, from_me: bool, ts: i64, body: &str) -> NewMessage {
        NewMessage {
            chat: chat.into(),
            id: id.into(),
            sender: if from_me { ME } else { chat }.into(),
            from_me,
            ts,
            kind: MessageKind::Text,
            body: Some(body.into()),
            status: if from_me {
                MessageStatus::Sent
            } else {
                MessageStatus::None
            },
            quote: None,
            media: None,
        }
    }

    /// Close the store at the end of the test. SQLCipher frees its memory when
    /// the process exits, and a connection still closing on sqlx's thread then
    /// crashes the test run after every test has passed.
    async fn temp_store() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("c.db"), &DbKey::random())
            .await
            .unwrap();
        (dir, store)
    }

    /// Reading a chat, or learning an alias, while messages arrive. A write
    /// after a read in one deferred transaction failed with "database is
    /// locked" (code 517) here.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn reads_that_write_survive_arriving_messages() {
        let (_dir, store) = temp_store().await;
        let chat = "1@s.whatsapp.net";
        let arriving = {
            let store = store.clone();
            tokio::spawn(async move {
                for i in 0..300 {
                    store
                        .insert_messages(&[msg(chat, &format!("M{i}"), false, i, "hi")], true)
                        .await?;
                }
                Ok::<_, StoreError>(())
            })
        };
        let reading = {
            let store = store.clone();
            tokio::spawn(async move {
                let mut taken = 0;
                for _ in 0..300 {
                    taken += store.take_unread(chat).await?.len();
                }
                Ok::<_, StoreError>(taken)
            })
        };
        let aliases = {
            let store = store.clone();
            tokio::spawn(async move {
                for i in 0..300 {
                    store
                        .set_alias(&format!("{i}@lid"), &format!("9{i}@s.whatsapp.net"))
                        .await?;
                }
                Ok::<_, StoreError>(())
            })
        };
        arriving.await.unwrap().unwrap();
        let taken = reading.await.unwrap().unwrap();
        aliases.await.unwrap().unwrap();
        // Every message was handed out as unread once, none lost or repeated.
        let rest = store.take_unread(chat).await.unwrap().len();
        assert_eq!(taken + rest, 300);
        store.close().await;
    }

    #[tokio::test]
    async fn encrypted_and_wrong_key_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("chats.db");
        let key = DbKey::random();
        let store = Store::open(&path, &key).await.unwrap();
        assert!(
            !store.cipher_version().await.unwrap().is_empty(),
            "SQLCipher is not linked"
        );
        store
            .insert_messages(
                &[msg("1@s.whatsapp.net", "A", false, 1, "secret words")],
                true,
            )
            .await
            .unwrap();
        store.close().await;

        let raw = std::fs::read(&path).unwrap();
        assert!(
            !raw.starts_with(b"SQLite format 3"),
            "file header is plaintext"
        );
        assert!(!raw.windows(12).any(|w| w == b"secret words"));

        let other = DbKey::random();
        assert!(matches!(
            Store::open(&path, &other).await,
            Err(StoreError::WrongKey)
        ));
        let store = Store::open(&path, &key).await.unwrap();
        store.close().await;
    }

    #[tokio::test]
    async fn chats_unread_status_and_paging() {
        let (_dir, store) = temp_store().await;
        let a = "15551234567@s.whatsapp.net";
        let (added, chats) = store
            .insert_messages(
                &[
                    msg(a, "1", false, 10, "hi"),
                    msg(a, "2", false, 11, "there"),
                    msg(a, "3", true, 12, "yo"),
                ],
                true,
            )
            .await
            .unwrap();
        assert_eq!((added.len(), chats.len()), (3, 1));
        // Duplicate is skipped and does not count twice.
        let (added, _) = store
            .insert_messages(&[msg(a, "1", false, 10, "hi")], true)
            .await
            .unwrap();
        assert!(added.is_empty());
        assert_eq!(store.total_unread(0).await.unwrap(), 2);

        let list = store.chats(None).await.unwrap();
        assert_eq!(list[0].name, "+15551234567");
        assert_eq!(list[0].last_preview.as_deref(), Some("yo"));
        assert!(list[0].last_from_me);

        store.set_contact(a, "Ada").await.unwrap();
        assert_eq!(store.chats(None).await.unwrap()[0].name, "Ada");
        // The address-book name wins over the push name, and is not overwritten by it.
        assert!(store.set_full_name(a, "Ada Lovelace").await.unwrap());
        assert!(!store.set_full_name(a, "Ada Lovelace").await.unwrap());
        store.set_contact(a, "ada99").await.unwrap();
        assert_eq!(store.chats(None).await.unwrap()[0].name, "Ada Lovelace");
        assert_eq!(store.contacts().await.unwrap()[0].name, "Ada Lovelace");

        let changed = store
            .raise_status(a, &["3".into(), "1".into()], MessageStatus::Read)
            .await
            .unwrap();
        assert_eq!(changed, vec!["3".to_string()]);
        assert!(
            store
                .raise_status(a, &["3".into()], MessageStatus::Delivered)
                .await
                .unwrap()
                .is_empty()
        );

        let page = store.messages(a, None, 2).await.unwrap();
        assert_eq!(
            page.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            ["3", "2"]
        );
        assert_eq!(page[0].status, MessageStatus::Read);
        let older = store.messages(a, Some(11), 10).await.unwrap();
        assert_eq!(older.len(), 1);
        assert_eq!(older[0].sender_name.as_deref(), Some("Ada Lovelace"));

        let unread = store.take_unread(a).await.unwrap();
        assert_eq!(unread.len(), 2);
        assert_eq!(store.total_unread(0).await.unwrap(), 0);
        store.close().await;
    }

    #[tokio::test]
    async fn edits_revokes_reactions_and_quotes() {
        let (_dir, store) = temp_store().await;
        let g = "1203@g.us";
        let b = "4911@s.whatsapp.net";
        let mut reply = msg(g, "R", true, 20, "agreed");
        reply.quote = Some(NewQuote {
            id: "Q".into(),
            sender: Some(b.into()),
            preview: Some("lunch?".into()),
        });
        let mut original = msg(g, "Q", false, 10, "lunch?");
        original.sender = b.into();
        store
            .insert_messages(&[original, reply], true)
            .await
            .unwrap();
        store.set_full_name(b, "Bea").await.unwrap();

        let r = store.message(g, "R").await.unwrap().unwrap();
        let q = r.quote.unwrap();
        assert_eq!(
            (q.id.as_str(), q.sender_name.as_deref()),
            ("Q", Some("Bea"))
        );
        assert!(!q.from_me);

        assert!(store.set_reaction(g, "Q", b, "👍", 30).await.unwrap());
        assert!(store.set_reaction(g, "Q", ME, "👍", 31).await.unwrap());
        // An older reaction does not replace a newer one.
        assert!(!store.set_reaction(g, "Q", ME, "😂", 29).await.unwrap());
        let q = store.message(g, "Q").await.unwrap().unwrap();
        assert_eq!(
            q.reactions,
            vec![Reaction {
                emoji: "👍".into(),
                count: 2,
                mine: true
            }]
        );
        assert!(store.set_reaction(g, "Q", ME, "", 32).await.unwrap());
        assert!(!store.message(g, "Q").await.unwrap().unwrap().reactions[0].mine);

        assert!(store.apply_edit(g, "R", Some("agreed!")).await.unwrap());
        let r = store.message(g, "R").await.unwrap().unwrap();
        assert!(r.edited);
        assert_eq!(
            store.chats(None).await.unwrap()[0].last_preview.as_deref(),
            Some("agreed!")
        );

        assert!(store.revoke(g, "Q").await.unwrap());
        let q = store.message(g, "Q").await.unwrap().unwrap();
        assert!(q.revoked && q.text.is_none() && q.reactions.is_empty());
        assert!(!store.apply_edit(g, "Q", Some("x")).await.unwrap());

        assert!(store.delete_message(g, "R").await.unwrap());
        assert!(store.message(g, "R").await.unwrap().is_none());
        assert_eq!(
            store.chats(None).await.unwrap()[0].last_preview.as_deref(),
            Some("This message was deleted")
        );
        store.close().await;
    }

    #[tokio::test]
    async fn search_flags_and_aliases() {
        let (_dir, store) = temp_store().await;
        let lid = "777@lid";
        let pn = "4917@s.whatsapp.net";
        store
            .insert_messages(
                &[
                    msg(lid, "1", false, 10, "Grüße aus Köln"),
                    msg(pn, "2", false, 20, "see you in koln"),
                    msg(pn, "3", true, 30, "tschüss \"quoted\" (x) OR y*"),
                ],
                true,
            )
            .await
            .unwrap();

        // Diacritics fold, prefixes match, FTS syntax in input is inert.
        let hits = store.search("kol", 10).await.unwrap();
        assert_eq!(hits.len(), 2);
        assert!(hits[0].snippet.contains('\u{1}'));
        assert_eq!(
            store.search("\"quoted\" (x) OR", 10).await.unwrap().len(),
            1
        );
        assert!(store.search("   ", 10).await.unwrap().is_empty());

        assert!(store.set_alias(lid, pn).await.unwrap());
        assert!(!store.set_alias(lid, pn).await.unwrap());
        assert_eq!(store.canonical(lid).await.unwrap(), pn);
        let chats = store.chats(None).await.unwrap();
        assert_eq!(chats.len(), 1);
        assert_eq!(chats[0].id, pn);
        assert_eq!(chats[0].unread, 2);
        assert_eq!(store.messages(pn, None, 10).await.unwrap().len(), 3);
        assert_eq!(store.search("gruß", 10).await.unwrap()[0].chat, pn);

        // Muted and archived chats leave the badge.
        store
            .set_chat_flags(pn, None, Some(true), Some(-1))
            .await
            .unwrap();
        assert_eq!(store.total_unread(100).await.unwrap(), 0);
        let meta = store.chat_meta(pn, 100).await.unwrap().unwrap();
        assert!(meta.muted && !meta.archived);
        assert!(store.chats(None).await.unwrap()[0].pinned);
        store
            .set_chat_flags(pn, Some(true), None, Some(0))
            .await
            .unwrap();
        assert_eq!(store.total_unread(100).await.unwrap(), 0);
        // A new incoming message unarchives an unmuted chat.
        store
            .insert_messages(&[msg(pn, "4", false, 40, "ping")], true)
            .await
            .unwrap();
        assert!(!store.chats(None).await.unwrap()[0].archived);
        assert_eq!(store.total_unread(100).await.unwrap(), 3);
        store.close().await;
    }

    #[tokio::test]
    async fn media_rows() {
        let (_dir, store) = temp_store().await;
        let c = "4917@s.whatsapp.net";
        let mut m = msg(c, "IMG", false, 10, "");
        m.kind = MessageKind::Image;
        m.body = Some("beach".into());
        m.media = Some(NewMedia {
            media_type: "image",
            mime: Some("image/jpeg".into()),
            width: Some(800),
            height: Some(600),
            thumb: Some(vec![0xff, 0xd8, 0xff]),
            direct_path: Some("/v/t62/x".into()),
            media_key: Some(vec![1; 32]),
            ..Default::default()
        });
        store.insert_messages(&[m], true).await.unwrap();
        let got = store.message(c, "IMG").await.unwrap().unwrap();
        let info = got.media.unwrap();
        assert_eq!(info.url, format!("courier-media://media/{c}/IMG/file"));
        assert!(info.thumb_url.is_some() && !info.downloaded);
        assert_eq!((info.width, info.height), (Some(800), Some(600)));
        assert_eq!(
            store.media_thumb(c, "IMG").await.unwrap(),
            Some(vec![0xff, 0xd8, 0xff])
        );

        store.set_media_path(c, "IMG", "/v/new").await.unwrap();
        let row = store.media(c, "IMG").await.unwrap().unwrap();
        assert_eq!(row.direct_path.as_deref(), Some("/v/new"));
        assert!(row.media_key.is_some());

        store
            .set_local_file(c, "IMG", Some("abc.jpg"), 20)
            .await
            .unwrap();
        assert!(
            store
                .message(c, "IMG")
                .await
                .unwrap()
                .unwrap()
                .media
                .unwrap()
                .downloaded
        );
        assert_eq!(store.cached_media().await.unwrap().len(), 1);
        store.forget_cached_media().await.unwrap();
        assert!(store.cached_media().await.unwrap().is_empty());

        // A text message carries no media block.
        store
            .insert_messages(&[msg(c, "T", false, 11, "hi")], true)
            .await
            .unwrap();
        assert!(
            store
                .message(c, "T")
                .await
                .unwrap()
                .unwrap()
                .media
                .is_none()
        );
        // Revoking drops what is needed to fetch the file.
        store.revoke(c, "IMG").await.unwrap();
        assert!(
            store
                .media(c, "IMG")
                .await
                .unwrap()
                .unwrap()
                .media_key
                .is_none()
        );
        store.close().await;
    }

    #[tokio::test]
    async fn call_history() {
        let (_dir, store) = temp_store().await;
        let p = "4917@s.whatsapp.net";
        let rec = |outcome, duration| CallRecord {
            id: "C1".into(),
            peer: p.into(),
            name: String::new(),
            incoming: true,
            video: false,
            ts: 100,
            duration,
            outcome,
        };
        store
            .add_call(&rec(CallOutcome::Answered, 42))
            .await
            .unwrap();
        // A late missed-call notice for the same call does not undo the answer.
        store.add_call(&rec(CallOutcome::Missed, 0)).await.unwrap();
        store.set_full_name(p, "Ada").await.unwrap();
        let calls = store.calls(10).await.unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(
            (calls[0].outcome, calls[0].duration),
            (CallOutcome::Answered, 42)
        );
        assert_eq!(calls[0].name, "Ada");
        assert_eq!(store.display(p).await.unwrap().0, "Ada");
        store.close().await;
    }

    #[test]
    fn names_previews_tokens() {
        assert_eq!(
            fallback_name("4917612345678:3@s.whatsapp.net"),
            "+4917612345678"
        );
        assert_eq!(fallback_name("1203630@g.us"), "1203630");
        assert_eq!(
            preview(Some("image"), Some("beach".into())).as_deref(),
            Some("Photo: beach")
        );
        assert_eq!(preview(Some("audio"), None).as_deref(), Some("Audio"));
        let t = avatar_token("4917@s.whatsapp.net");
        assert_eq!(t.len(), 16);
        assert!(t.bytes().all(|b| b.is_ascii_hexdigit()));
        assert_eq!(fts_query("a \"b"), Some("\"a\"* \"\"\"b\"*".into()));
    }
}
