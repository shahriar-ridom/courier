-- Phase 5: call history kept by Courier (calls seen while it runs, plus
-- missed-call notices delivered on reconnect).
CREATE TABLE calls (
    id       TEXT PRIMARY KEY NOT NULL,
    peer     TEXT NOT NULL,
    incoming INTEGER NOT NULL,
    video    INTEGER NOT NULL DEFAULT 0,
    ts       INTEGER NOT NULL,
    -- Seconds of conversation; 0 if never answered.
    duration INTEGER NOT NULL DEFAULT 0,
    -- answered, missed, declined, cancelled, elsewhere, failed
    outcome  TEXT NOT NULL
) WITHOUT ROWID;

CREATE INDEX calls_by_ts ON calls (ts DESC);
