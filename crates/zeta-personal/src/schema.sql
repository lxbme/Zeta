-- The SQLite schema is independent of the portable page version.
-- Unsigned 64-bit versions and sequence numbers use eight big-endian bytes.
CREATE TABLE meta (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    format INTEGER NOT NULL,
    store_id BLOB NOT NULL CHECK (length(store_id) = 16),
    generation BLOB NOT NULL CHECK (length(generation) = 8),
    seq BLOB NOT NULL CHECK (length(seq) = 8),
    legacy_imported INTEGER NOT NULL CHECK (legacy_imported IN (0, 1)),
    last_digest BLOB CHECK (length(last_digest) = 32)
) STRICT;

CREATE TABLE entry (
    fingerprint BLOB PRIMARY KEY CHECK (length(fingerprint) = 32),
    language INTEGER NOT NULL CHECK (language IN (0, 1)),
    reading TEXT NOT NULL,
    surface TEXT NOT NULL,
    explicit INTEGER NOT NULL,
    ordinary INTEGER NOT NULL,
    last_day INTEGER NOT NULL,
    retained INTEGER NOT NULL CHECK (retained IN (0, 1)),
    legacy INTEGER NOT NULL CHECK (legacy IN (0, 1)),
    mined INTEGER NOT NULL CHECK (mined IN (0, 1)),
    version BLOB NOT NULL CHECK (length(version) = 8),
    UNIQUE (language, reading, surface)
) STRICT, WITHOUT ROWID;

CREATE TABLE pair (
    left_id BLOB NOT NULL REFERENCES entry(fingerprint) ON DELETE CASCADE,
    right_id BLOB NOT NULL REFERENCES entry(fingerprint) ON DELETE CASCADE,
    count INTEGER NOT NULL,
    last_day INTEGER NOT NULL,
    PRIMARY KEY (left_id, right_id)
) STRICT, WITHOUT ROWID;
CREATE INDEX incoming ON pair (right_id);

-- Deletion metadata survives removal of the entry, without its spelling or text.
CREATE TABLE barrier (
    fingerprint BLOB PRIMARY KEY CHECK (length(fingerprint) = 32),
    version BLOB NOT NULL CHECK (length(version) = 8)
) STRICT, WITHOUT ROWID;
