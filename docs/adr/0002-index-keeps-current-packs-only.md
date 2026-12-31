# The index keeps the current state of packs, not their history

Bots repeat the same announcements all day and reuse pack numbers for other files. We store one row per network, bot and pack number. A repeated announcement only moves its last seen date, and a reused number replaces the previous file. Other channel messages are not stored. The bot part of the key follows the case mapping of the network.

## Considered options

- **Keep replaced packs**: shows what a bot used to offer, but those files can't be requested anymore.
- **Store every message**: allows parsing again later, but the database grows without limit and holds other people's conversations.

## Consequences

- Past announcements can't be parsed again when the parser improves. The index catches up as bots announce again.
- Renaming a network in the configuration, or a change of its case mapping, leaves the old entries in place.
- A download keeps its own copy of the file name and size, because its pack can be replaced while it runs.
