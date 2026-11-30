CREATE TABLE undo_steps (
    id INTEGER PRIMARY KEY,
    user_id INTEGER NOT NULL,
    board_id INTEGER NOT NULL,
    card_id INTEGER NOT NULL,
    kind TEXT NOT NULL,
    before TEXT NOT NULL,
    after TEXT NOT NULL,
    created_at INTEGER NOT NULL DEFAULT (unixepoch()),
    undone_at INTEGER
);

CREATE INDEX undo_steps_user ON undo_steps (user_id, id);
