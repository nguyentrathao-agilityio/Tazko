ALTER TABLE cards ADD COLUMN number INTEGER;

UPDATE cards SET number = ranked.n
FROM (SELECT id, row_number() OVER (ORDER BY id) AS n FROM cards) AS ranked
WHERE ranked.id = cards.id;

CREATE UNIQUE INDEX cards_number ON cards (number);

CREATE TABLE counters (
    name TEXT PRIMARY KEY,
    value INTEGER NOT NULL
) WITHOUT ROWID;

INSERT INTO counters (name, value) VALUES ('card', (SELECT coalesce(max(number), 0) FROM cards));

CREATE TRIGGER cards_get_a_number AFTER INSERT ON cards
WHEN NEW.number IS NULL
BEGIN
    UPDATE counters SET value = value + 1 WHERE name = 'card';
    UPDATE cards SET number = (SELECT value FROM counters WHERE name = 'card') WHERE id = NEW.id;
END;
