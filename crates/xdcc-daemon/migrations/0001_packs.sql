CREATE TABLE packs (
    network TEXT NOT NULL,
    bot_key TEXT NOT NULL,
    number INTEGER NOT NULL,
    bot TEXT NOT NULL,
    file_name TEXT NOT NULL,
    approximate_size INTEGER NOT NULL,
    last_seen INTEGER NOT NULL,
    PRIMARY KEY (network, bot_key, number)
) STRICT;
