-- Phase 4: media attached to messages. Download parameters are what the
-- library needs to fetch and decrypt the file again; the decrypted file
-- itself lives in the media cache and may be evicted at any time.

CREATE TABLE media (
    chat_jid        TEXT NOT NULL,
    msg_id          TEXT NOT NULL,
    -- image, video, audio, document, sticker
    media_type      TEXT NOT NULL,
    mime            TEXT,
    file_name       TEXT,
    size            INTEGER,
    width           INTEGER,
    height          INTEGER,
    -- Seconds, for audio and video.
    duration        INTEGER,
    -- Recorded voice note (push to talk).
    voice           INTEGER NOT NULL DEFAULT 0,
    thumb           BLOB,
    direct_path     TEXT,
    media_key       BLOB,
    file_sha256     BLOB,
    file_enc_sha256 BLOB,
    -- File name inside the media cache; NULL until downloaded or after eviction.
    local_file      TEXT,
    last_access     INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (chat_jid, msg_id)
) WITHOUT ROWID;

CREATE INDEX media_cached ON media (last_access) WHERE local_file IS NOT NULL;
