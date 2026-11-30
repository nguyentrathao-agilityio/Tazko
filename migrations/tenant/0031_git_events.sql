ALTER TABLE git_connections ADD COLUMN events_secret TEXT;
ALTER TABLE git_connections ADD COLUMN last_event_at INTEGER;

CREATE TABLE card_code_links (
    id INTEGER PRIMARY KEY,
    card_id INTEGER NOT NULL REFERENCES cards (id) ON DELETE CASCADE,
    connection_id INTEGER NOT NULL REFERENCES git_connections (id) ON DELETE CASCADE,
    kind TEXT NOT NULL CHECK (kind IN ('change', 'commit', 'branch')),
    url TEXT NOT NULL,
    title TEXT NOT NULL,
    state TEXT NOT NULL DEFAULT '',
    updated_at INTEGER NOT NULL DEFAULT (unixepoch()),
    UNIQUE (card_id, url)
);

CREATE INDEX card_code_links_card ON card_code_links (card_id);

CREATE TABLE board_code_rules (
    board_id INTEGER PRIMARY KEY REFERENCES boards (id) ON DELETE CASCADE,
    merged_list_id INTEGER REFERENCES lists (id) ON DELETE SET NULL
);
