ALTER TABLE packs RENAME TO packs_0001;

-- The explicit id survives VACUUM, so it can be the rowid of pack_words.
CREATE TABLE packs (
    id INTEGER PRIMARY KEY,
    network TEXT NOT NULL,
    bot_key TEXT NOT NULL,
    number INTEGER NOT NULL,
    bot TEXT NOT NULL,
    file_name TEXT NOT NULL,
    approximate_size INTEGER NOT NULL,
    last_seen INTEGER NOT NULL,
    UNIQUE (network, bot_key, number)
) STRICT;

INSERT INTO packs
    (network, bot_key, number, bot, file_name, approximate_size, last_seen)
SELECT network, bot_key, number, bot, file_name, approximate_size, last_seen
FROM packs_0001;

DROP TABLE packs_0001;

CREATE VIRTUAL TABLE pack_words USING fts5(
    words,
    content = '',
    contentless_delete = 1,
    tokenize = "unicode61 remove_diacritics 2"
);

INSERT INTO pack_words (rowid, words)
SELECT id, search_words(file_name) FROM packs;

CREATE TRIGGER packs_words_insert AFTER INSERT ON packs BEGIN
    INSERT INTO pack_words (rowid, words) VALUES (new.id, search_words(new.file_name));
END;

CREATE TRIGGER packs_words_delete AFTER DELETE ON packs BEGIN
    DELETE FROM pack_words WHERE rowid = old.id;
END;

CREATE TRIGGER packs_words_update AFTER UPDATE OF file_name ON packs
WHEN old.file_name IS NOT new.file_name BEGIN
    UPDATE pack_words SET words = search_words(new.file_name) WHERE rowid = old.id;
END;
