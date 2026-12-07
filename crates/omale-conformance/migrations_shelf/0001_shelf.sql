CREATE TABLE tags (key TEXT PRIMARY KEY, label TEXT NOT NULL UNIQUE, color TEXT);
CREATE TABLE lists (key TEXT PRIMARY KEY, name TEXT NOT NULL,
    tags JSONB NOT NULL DEFAULT '[]', body TEXT);
-- One row per module start(): the read-only inspection boot must add none.
CREATE TABLE boots (at TIMESTAMPTZ NOT NULL DEFAULT now());
