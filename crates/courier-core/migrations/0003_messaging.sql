-- Phase 3: replies, edits, deletes, reactions, chat state, aliases, avatars, search.

ALTER TABLE messages ADD COLUMN quoted_id TEXT;
ALTER TABLE messages ADD COLUMN quoted_sender TEXT;
-- Text (or media label) of the quoted message, as sent in the quote itself.
ALTER TABLE messages ADD COLUMN quoted_preview TEXT;
ALTER TABLE messages ADD COLUMN edited INTEGER NOT NULL DEFAULT 0;
-- Deleted for everyone: the body is cleared, the row stays as a marker.
ALTER TABLE messages ADD COLUMN revoked INTEGER NOT NULL DEFAULT 0;

-- One reaction per sender per message; an empty emoji removes it.
CREATE TABLE reactions (
    chat_jid TEXT NOT NULL,
    msg_id   TEXT NOT NULL,
    sender   TEXT NOT NULL,
    emoji    TEXT NOT NULL,
    ts       INTEGER NOT NULL,
    PRIMARY KEY (chat_jid, msg_id, sender)
) WITHOUT ROWID;

ALTER TABLE chats ADD COLUMN archived INTEGER NOT NULL DEFAULT 0;
ALTER TABLE chats ADD COLUMN pinned INTEGER NOT NULL DEFAULT 0;
-- Unix seconds; 0 = not muted, -1 = muted until unmuted.
ALTER TABLE chats ADD COLUMN muted_until INTEGER NOT NULL DEFAULT 0;

-- A person can appear under a LID and a phone-number JID. Chats are stored
-- under the phone-number JID once the pair is known.
CREATE TABLE aliases (
    lid TEXT PRIMARY KEY NOT NULL,
    pn  TEXT NOT NULL
) WITHOUT ROWID;

-- Profile photo cache index; the image lives in the cache directory.
CREATE TABLE avatars (
    jid        TEXT PRIMARY KEY NOT NULL,
    -- WhatsApp's picture id; NULL when the contact has no photo or hides it.
    picture_id TEXT,
    checked_at INTEGER NOT NULL
) WITHOUT ROWID;

-- Full-text index over message bodies (external content: no second copy).
CREATE VIRTUAL TABLE messages_fts USING fts5 (
    body,
    chat_jid UNINDEXED,
    id UNINDEXED,
    tokenize = 'unicode61 remove_diacritics 2'
);

INSERT INTO messages_fts (body, chat_jid, id)
    SELECT body, chat_jid, id FROM messages WHERE body IS NOT NULL AND body != '';

CREATE TRIGGER messages_fts_insert AFTER INSERT ON messages
WHEN new.body IS NOT NULL AND new.body != '' BEGIN
    INSERT INTO messages_fts (body, chat_jid, id) VALUES (new.body, new.chat_jid, new.id);
END;

-- Also on chat_jid: merging a LID chat into its phone-number chat moves rows.
CREATE TRIGGER messages_fts_update AFTER UPDATE OF body, chat_jid ON messages BEGIN
    DELETE FROM messages_fts WHERE chat_jid = old.chat_jid AND id = old.id;
    INSERT INTO messages_fts (body, chat_jid, id)
        SELECT new.body, new.chat_jid, new.id WHERE new.body IS NOT NULL AND new.body != '';
END;

CREATE TRIGGER messages_fts_delete AFTER DELETE ON messages BEGIN
    DELETE FROM messages_fts WHERE chat_jid = old.chat_jid AND id = old.id;
END;
