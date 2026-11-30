CREATE TABLE git_connections (
    id INTEGER PRIMARY KEY,
    provider TEXT NOT NULL,
    host TEXT NOT NULL UNIQUE,
    account TEXT NOT NULL,
    token TEXT NOT NULL,
    created_by INTEGER REFERENCES people (id) ON DELETE SET NULL,
    created_at INTEGER NOT NULL DEFAULT (unixepoch())
);
