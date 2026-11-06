-- Courier chat index. Protocol state lives in session.db (whatsapp-rust).

CREATE TABLE chats (
    jid          TEXT PRIMARY KEY NOT NULL,
    -- Group subject or contact name from history sync; NULL when unknown.
    name         TEXT,
    is_group     INTEGER NOT NULL DEFAULT 0,
    unread       INTEGER NOT NULL DEFAULT 0,
    -- Denormalised newest message, so the chat list is one indexed scan.
    last_ts      INTEGER NOT NULL DEFAULT 0,
    last_kind    TEXT,
    last_body    TEXT,
    last_from_me INTEGER NOT NULL DEFAULT 0
) WITHOUT ROWID;

CREATE INDEX chats_by_recent ON chats (last_ts DESC);

-- Push names announced by senders.
CREATE TABLE contacts (
    jid       TEXT PRIMARY KEY NOT NULL,
    push_name TEXT NOT NULL
) WITHOUT ROWID;

CREATE TABLE messages (
    chat_jid TEXT NOT NULL,
    id       TEXT NOT NULL,
    sender   TEXT NOT NULL,
    from_me  INTEGER NOT NULL,
    ts       INTEGER NOT NULL,
    kind     TEXT NOT NULL,
    body     TEXT,
    -- Receipt state for our own messages: 0 none, 1 sent, 2 delivered, 3 read.
    status   INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (chat_jid, id)
) WITHOUT ROWID;

CREATE INDEX messages_by_chat_ts ON messages (chat_jid, ts DESC);
