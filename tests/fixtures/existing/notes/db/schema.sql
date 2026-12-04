-- Kelpwick Notes — SQLite schema (the file the API opens; see NOTES_DB).
-- Timestamps are UTC, stored as ISO 8601 text: 2026-11-30T17:05:00Z.

PRAGMA foreign_keys = ON;

CREATE TABLE notes (
  id          INTEGER PRIMARY KEY,
  slug        TEXT NOT NULL UNIQUE,
  title       TEXT NOT NULL,
  body        TEXT NOT NULL,              -- the handbook's light Markdown: ## headings, - lists, **bold**, `code`, [links](/notes/x)
  author      TEXT NOT NULL,              -- who saved the current revision (owner of the API key)
  rev         INTEGER NOT NULL DEFAULT 1, -- bumped on every save; earlier revisions are in revisions
  created_at  TEXT NOT NULL,
  updated_at  TEXT NOT NULL,
  deleted_at  TEXT                        -- soft delete; the nightly job removes rows deleted 30+ days ago
);
CREATE INDEX notes_updated ON notes (updated_at DESC, id DESC);

CREATE TABLE tags (
  id    INTEGER PRIMARY KEY,
  name  TEXT NOT NULL UNIQUE
);

CREATE TABLE note_tags (
  note_id  INTEGER NOT NULL REFERENCES notes (id) ON DELETE CASCADE,
  tag_id   INTEGER NOT NULL REFERENCES tags (id) ON DELETE CASCADE,
  PRIMARY KEY (note_id, tag_id)
);

CREATE TABLE revisions (
  id          INTEGER PRIMARY KEY,
  note_id     INTEGER NOT NULL REFERENCES notes (id) ON DELETE CASCADE,
  rev         INTEGER NOT NULL,
  title       TEXT NOT NULL,
  body        TEXT NOT NULL,
  author      TEXT NOT NULL,
  created_at  TEXT NOT NULL,              -- when that revision was saved
  UNIQUE (note_id, rev)
);

CREATE TABLE api_keys (
  id            INTEGER PRIMARY KEY,
  name          TEXT NOT NULL,
  owner         TEXT NOT NULL,
  key_prefix    TEXT NOT NULL,            -- first 8 characters, shown in the harbour office's key list
  key_hash      TEXT NOT NULL UNIQUE,     -- sha256 of the whole key, hex
  scope         TEXT NOT NULL CHECK (scope IN ('read', 'write')),
  created_at    TEXT NOT NULL,
  last_used_at  TEXT,
  revoked_at    TEXT
);

CREATE TABLE job_runs (
  id           INTEGER PRIMARY KEY,
  name         TEXT NOT NULL,
  started_at   TEXT NOT NULL,
  finished_at  TEXT NOT NULL,
  summary      TEXT NOT NULL             -- JSON
);

-- Full-text index over title and body, kept in step by triggers. Postgres uses a tsvector column and
-- MySQL a FULLTEXT index instead (postgres.sql, mysql.sql).
CREATE VIRTUAL TABLE notes_fts USING fts5 (title, body, content = 'notes', content_rowid = 'id', tokenize = 'porter unicode61');
CREATE TRIGGER notes_ai AFTER INSERT ON notes BEGIN
  INSERT INTO notes_fts (rowid, title, body) VALUES (new.id, new.title, new.body);
END;
CREATE TRIGGER notes_ad AFTER DELETE ON notes BEGIN
  INSERT INTO notes_fts (notes_fts, rowid, title, body) VALUES ('delete', old.id, old.title, old.body);
END;
CREATE TRIGGER notes_au AFTER UPDATE OF title, body ON notes BEGIN
  INSERT INTO notes_fts (notes_fts, rowid, title, body) VALUES ('delete', old.id, old.title, old.body);
  INSERT INTO notes_fts (rowid, title, body) VALUES (new.id, new.title, new.body);
END;
