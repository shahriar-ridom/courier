//! `chats.db`: Courier's own chat and message index (TD-004), SQLCipher-keyed.
//!
//! Queries are runtime-checked (`sqlx::query`), so building needs no database.

use courier_ipc::{ChatMessage, ChatSummary, MessageKind, MessageStatus};
use sqlx::{
    Row, SqlitePool,
    sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous},
};
use std::{collections::HashSet, path::Path, str::FromStr};

use crate::keys::DbKey;

static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("./migrations");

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

/// A message ready to be stored.
#[derive(Debug, Clone)]
pub struct NewMessage {
    pub chat: String,
    pub id: String,
    pub sender: String,
    pub from_me: bool,
    pub ts: i64,
    pub kind: MessageKind,
    pub body: Option<String>,
    pub status: MessageStatus,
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

/// Chat list preview: the body for text, a word for media.
fn preview(kind: Option<&str>, body: Option<String>) -> Option<String> {
    let label = match kind? {
        "text" => return body,
        "image" => "Photo",
        "video" => "Video",
        "audio" => "Audio",
        "document" => "Document",
        "sticker" => "Sticker",
        "location" => "Location",
        "contact" => "Contact",
        "poll" => "Poll",
        _ => return body,
    };
    Some(match body.filter(|b| !b.is_empty()) {
        Some(caption) => format!("{label}: {caption}"),
        None => label.to_owned(),
    })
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

    /// Chat metadata from history sync. `unread` overwrites when given.
    pub async fn upsert_chat(
        &self,
        jid: &str,
        name: Option<&str>,
        is_group: bool,
        unread: Option<u32>,
        ts: i64,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO chats (jid, name, is_group, unread, last_ts) VALUES (?1, ?2, ?3, COALESCE(?4, 0), ?5)
             ON CONFLICT (jid) DO UPDATE SET
               name = COALESCE(excluded.name, chats.name),
               is_group = excluded.is_group,
               unread = COALESCE(?4, chats.unread),
               last_ts = MAX(chats.last_ts, excluded.last_ts)",
        )
        .bind(jid)
        .bind(name.filter(|n| !n.is_empty()))
        .bind(is_group)
        .bind(unread.map(i64::from))
        .bind(ts)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Insert messages in one transaction. Duplicates are skipped. When
    /// `count_unread` is set, new incoming messages raise their chat's count.
    /// Returns the rows that were actually new, and the chats they touched.
    pub async fn insert_messages(
        &self,
        messages: &[NewMessage],
        count_unread: bool,
    ) -> Result<(Vec<NewMessage>, Vec<String>), StoreError> {
        let mut tx = self.pool.begin().await?;
        let mut added = Vec::new();
        let mut chats: Vec<String> = Vec::new();
        for m in messages {
            let inserted = sqlx::query(
                "INSERT INTO messages (chat_jid, id, sender, from_me, ts, kind, body, status)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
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
            .execute(&mut *tx)
            .await?
            .rows_affected()
                > 0;
            if !inserted {
                continue;
            }
            let unread_inc = i64::from(count_unread && !m.from_me);
            sqlx::query(
                "INSERT INTO chats (jid, is_group, unread, last_ts, last_kind, last_body, last_from_me)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT (jid) DO UPDATE SET
                   unread = chats.unread + ?3,
                   last_kind = CASE WHEN ?4 >= chats.last_ts OR chats.last_kind IS NULL THEN ?5 ELSE chats.last_kind END,
                   last_body = CASE WHEN ?4 >= chats.last_ts OR chats.last_kind IS NULL THEN ?6 ELSE chats.last_body END,
                   last_from_me = CASE WHEN ?4 >= chats.last_ts OR chats.last_kind IS NULL THEN ?7 ELSE chats.last_from_me END,
                   last_ts = MAX(chats.last_ts, ?4)",
            )
            .bind(&m.chat)
            .bind(m.chat.ends_with("@g.us"))
            .bind(unread_inc)
            .bind(m.ts)
            .bind(kind_str(m.kind))
            .bind(&m.body)
            .bind(m.from_me)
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

    /// Raise the receipt state of our own messages; never lowers it.
    /// Returns the ids that changed.
    pub async fn raise_status(
        &self,
        chat: &str,
        ids: &[String],
        status: MessageStatus,
    ) -> Result<Vec<String>, StoreError> {
        let mut changed = Vec::new();
        let mut tx = self.pool.begin().await?;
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

    /// The newest `unread` incoming messages, as `(id, sender)`, then zero the count.
    pub async fn take_unread(&self, chat: &str) -> Result<Vec<(String, String)>, StoreError> {
        let mut tx = self.pool.begin().await?;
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

    pub async fn total_unread(&self) -> Result<u32, StoreError> {
        let n: i64 = sqlx::query_scalar("SELECT COALESCE(SUM(unread), 0) FROM chats")
            .fetch_one(&self.pool)
            .await?;
        Ok(u32::try_from(n).unwrap_or(u32::MAX))
    }

    pub async fn chats(&self, only: Option<&[String]>) -> Result<Vec<ChatSummary>, StoreError> {
        macro_rules! select {
            ($tail:literal) => {
                concat!(
                    "SELECT c.jid, COALESCE(c.name, NULLIF(ct.full_name, ''), NULLIF(ct.push_name, '')), c.is_group, c.last_ts,
                        c.last_kind, c.last_body, c.last_from_me, c.unread
                     FROM chats c LEFT JOIN contacts ct ON ct.jid = c.jid ",
                    $tail
                )
            };
        }
        let rows = match only {
            None => {
                sqlx::query(select!("ORDER BY c.last_ts DESC"))
                    .fetch_all(&self.pool)
                    .await?
            }
            Some(jids) => {
                let mut rows = Vec::new();
                let unique: HashSet<&String> = jids.iter().collect();
                for jid in unique {
                    if let Some(row) = sqlx::query(select!("WHERE c.jid = ?1"))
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
        Ok(rows
            .into_iter()
            .map(|r| {
                let jid: String = r.get(0);
                let name: Option<String> = r.get(1);
                let kind: Option<String> = r.get(4);
                ChatSummary {
                    name: name
                        .filter(|n| !n.is_empty())
                        .unwrap_or_else(|| fallback_name(&jid)),
                    is_group: r.get(2),
                    last_ts: r.get(3),
                    last_preview: preview(kind.as_deref(), r.get(5)),
                    last_from_me: r.get(6),
                    unread: u32::try_from(r.get::<i64, _>(7)).unwrap_or(0),
                    id: jid,
                }
            })
            .collect())
    }

    pub async fn messages(
        &self,
        chat: &str,
        before: Option<i64>,
        limit: u32,
    ) -> Result<Vec<ChatMessage>, StoreError> {
        let rows = sqlx::query(
            "SELECT m.chat_jid, m.id, m.sender, COALESCE(NULLIF(ct.full_name, ''), NULLIF(ct.push_name, '')), m.from_me, m.ts, m.kind, m.body, m.status
             FROM messages m LEFT JOIN contacts ct ON ct.jid = m.sender
             WHERE m.chat_jid = ?1 AND m.ts < ?2
             ORDER BY m.ts DESC LIMIT ?3",
        )
        .bind(chat)
        .bind(before.unwrap_or(i64::MAX))
        .bind(i64::from(limit))
        .fetch_all(&self.pool)
        .await?;
        Ok(rows.into_iter().map(|r| row_to_message(&r)).collect())
    }

    pub async fn message(&self, chat: &str, id: &str) -> Result<Option<ChatMessage>, StoreError> {
        let row = sqlx::query(
            "SELECT m.chat_jid, m.id, m.sender, COALESCE(NULLIF(ct.full_name, ''), NULLIF(ct.push_name, '')), m.from_me, m.ts, m.kind, m.body, m.status
             FROM messages m LEFT JOIN contacts ct ON ct.jid = m.sender
             WHERE m.chat_jid = ?1 AND m.id = ?2",
        )
        .bind(chat)
        .bind(id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.as_ref().map(row_to_message))
    }
}

fn row_to_message(r: &sqlx::sqlite::SqliteRow) -> ChatMessage {
    let kind: String = r.get(6);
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
    }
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
            sender: if from_me { "me@s.whatsapp.net" } else { chat }.into(),
            from_me,
            ts,
            kind: MessageKind::Text,
            body: Some(body.into()),
            status: if from_me {
                MessageStatus::Sent
            } else {
                MessageStatus::None
            },
        }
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
        assert!(Store::open(&path, &key).await.is_ok());
    }

    #[tokio::test]
    async fn chats_unread_status_and_paging() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("c.db"), &DbKey::random())
            .await
            .unwrap();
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
        assert_eq!(store.total_unread().await.unwrap(), 2);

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
        assert_eq!(store.total_unread().await.unwrap(), 0);
    }

    #[test]
    fn names_and_previews() {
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
    }
}
