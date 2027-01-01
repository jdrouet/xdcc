# One daemon owns the IRC connections, the database and the downloads

Indexing and downloading both need to be present on the same networks, with the same account. A single daemon does both and is the only program that opens the database. The web UI, and any other client, goes through the daemon's HTTP API.

## Considered options

- **Separate listener and downloader sharing the database**: less code, but two connections per network, with nickname conflicts and bots that see the request and the channel presence as two different users.
- **Command line client**: dropped. The web UI covers searching and downloading.

## Consequences

The daemon runs on a public server, so the API requires a token from its first version and listens on loopback by default. Remote use goes through something that encrypts the traffic, such as a reverse proxy or an SSH tunnel.

A download is `GET /api/download` with the network, bot and pack number. The response body is the file, and the daemon reads from the bot only as fast as the client reads. A `GET` that makes a bot send a file is deliberate: it needs the token in a header, so a link, an image or a prefetch cannot start one, and `curl` can.

There is one token. The browser sends it in a header and keeps it for one tab: there is no cookie, login or session. The page is off unless the configuration has a `[web]` table, so a daemon never starts to listen after an update alone.
