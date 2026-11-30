CREATE TABLE inbound_hooks (
    id INTEGER PRIMARY KEY,
    board_id INTEGER NOT NULL REFERENCES boards (id) ON DELETE CASCADE,
    list_id INTEGER NOT NULL REFERENCES lists (id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    token_hash TEXT NOT NULL UNIQUE,
    mapping TEXT NOT NULL DEFAULT '{}',
    created_by INTEGER REFERENCES people (id) ON DELETE SET NULL,
    created_at INTEGER NOT NULL DEFAULT (unixepoch()),
    revoked_at INTEGER
);

CREATE INDEX inbound_hooks_board ON inbound_hooks (board_id);

CREATE TABLE inbound_deliveries (
    id INTEGER PRIMARY KEY,
    hook_id INTEGER NOT NULL REFERENCES inbound_hooks (id) ON DELETE CASCADE,
    received_at INTEGER NOT NULL DEFAULT (unixepoch()),
    status INTEGER NOT NULL,
    card_id INTEGER,
    external_id TEXT,
    note TEXT NOT NULL DEFAULT ''
);

CREATE INDEX inbound_deliveries_hook ON inbound_deliveries (hook_id, id);

CREATE TABLE inbound_cards (
    hook_id INTEGER NOT NULL REFERENCES inbound_hooks (id) ON DELETE CASCADE,
    external_id TEXT NOT NULL,
    card_id INTEGER NOT NULL REFERENCES cards (id) ON DELETE CASCADE,
    PRIMARY KEY (hook_id, external_id)
) WITHOUT ROWID;
