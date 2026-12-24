-- Library schema before content revisions. Keep independent of current startup SQL.
CREATE TABLE IF NOT EXISTS documents (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    title       TEXT NOT NULL,
    author      TEXT NOT NULL,
    publisher   TEXT NOT NULL,
    description TEXT NOT NULL,
    lang_code   TEXT NOT NULL,
    created_at  INTEGER NOT NULL,
    source      TEXT NOT NULL DEFAULT 'null',
    missing     TEXT NOT NULL DEFAULT '[]',
    reserved    TEXT NOT NULL DEFAULT '[]'
);
CREATE TABLE IF NOT EXISTS sections (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    document_id   INTEGER NOT NULL REFERENCES documents(id) ON DELETE CASCADE,
    parent_id     INTEGER REFERENCES sections(id) ON DELETE CASCADE,
    display_order INTEGER NOT NULL,
    title         TEXT NOT NULL,
    attribution   TEXT NOT NULL,
    blocks        TEXT NOT NULL,
    UNIQUE (document_id, display_order)
);
CREATE TABLE IF NOT EXISTS assets (
    id        INTEGER PRIMARY KEY AUTOINCREMENT,
    document_id INTEGER NOT NULL REFERENCES documents(id) ON DELETE CASCADE,
    path      TEXT NOT NULL,
    mime_type TEXT NOT NULL,
    data      BLOB NOT NULL,
    UNIQUE (document_id, path)
);
CREATE INDEX IF NOT EXISTS sections_parent ON sections(parent_id);

CREATE VIRTUAL TABLE IF NOT EXISTS section_text USING fts5(
    title, text, tokenize = 'trigram remove_diacritics 1'
);
CREATE TRIGGER IF NOT EXISTS section_text_removed AFTER DELETE ON sections BEGIN
    DELETE FROM section_text WHERE rowid = old.id;
END;

INSERT INTO documents (id, title, author, publisher, description, lang_code, created_at, missing)
VALUES (7, 'Saved book', '', '', '', 'en', 1234567890,
        '[{"address":"https://example.org/two","kind":"page","reason":"Timed out"}]');
INSERT INTO sections (id, document_id, display_order, title, attribution, blocks) VALUES
    (10, 7, 1, 'Opening', '{"source":"https://example.org/one"}',
     '[{"type":"paragraph","content":[{"type":"text","text":"Original text."}]}]'),
    (11, 7, 2, 'Closing', '{"source":"https://example.org/two"}', '[]');
INSERT INTO section_text (rowid, title, text) VALUES (10, 'Opening', 'Original text.'), (11, 'Closing', '');
