# xdcc

> **Proof of concept.** Provided as is, without warranty: the author takes no responsibility for how it is used. You are responsible for what you download and for following the law and the rules of the networks you use. Only download files you have the right to get. See the [license](LICENSE).

Tools to find files offered by bots on IRC and download them:

- a daemon that stays connected to several IRC networks and channels, and indexes the announced packs in SQLite,
- a web UI to search the index and download packs through the browser. The server keeps no copy of the files.

So far the daemon connects to the configured networks, logs in to your accounts, joins the channels, stays there, indexes the announced packs, and serves a [web page](#web-ui) to search them and [download them](#downloading-in-the-page). [Downloading](#downloading) also works through its HTTP API. The work is planned in the [issues](https://github.com/jdrouet/xdcc/issues) and [milestones](https://github.com/jdrouet/xdcc/milestones).

## Configuration

The daemon reads one TOML file:

```toml
database = "xdcc.db"

[networks.example]
host = "irc.example.net"
nickname = "finder"
password_env = "XDCC_EXAMPLE_PASSWORD"

[[networks.example.channels]]
name = "#made-up"

[[networks.example.channels]]
name = "#made-up-private"
key_file = "made-up-private.key"
```

Each `[networks.NAME]` needs at least one channel. Unknown keys are refused. The optional `[web]` table turns on the [web UI](#web-ui).

`database` is the file of the [index](#index). It is optional and defaults to `xdcc.db`. A relative path is relative to the working directory, not to the configuration file. The key must come before the first table, such as `[web]` or `[networks...]`. The daemon creates the file, but its directory must exist.

| Network key | Default | Meaning |
| --- | --- | --- |
| `host` | required | Host name or IP address |
| `nickname` | required | At most 30 characters: letters, digits, `-` and ``[]\`_^{\|}``, not starting with a digit or `-` |
| `port` | `6697`, or `6667` without TLS | Port |
| `tls` | `true` | `false` connects in plaintext, which also sends the password and keys in clear. An [account](#account-login) password then needs `allow_plaintext` too |
| `ca_file` | none | PEM certificates to trust instead of the public roots |
| `password_env` or `password_file` | none | Server password (`PASS`), not the account password |
| `account` | none | Table, see [Account login](#account-login) |
| `allow_private_addresses` | `false` | `true` lets the daemon fetch files from loopback, private and other non-public addresses, for local setups |

| Channel key | Default | Meaning |
| --- | --- | --- |
| `name` | required | Starts with `#`, `&`, `+` or `!` |
| `key_env` or `key_file` | none | Channel key, without spaces or commas |

Secrets cannot be written in the file itself. Name an environment variable (`*_env`) or a file (`*_file`), not both. One trailing newline is removed from a secret file. Relative paths, including `ca_file`, are relative to the working directory, not to the configuration file.

With `ca_file`, the server certificate can be signed by a private authority or be self-signed. A self-signed server certificate flagged as an authority (`CA:TRUE`) is refused.

### Account login

With an `account` table, the daemon logs in before it joins any channel. It uses SASL PLAIN:

```toml
[networks.example.account]
name = "keeper"
password_env = "XDCC_EXAMPLE_ACCOUNT_PASSWORD"
```

On a network without SASL, add a `nickserv` table. The daemon then uses NickServ and does not try SASL:

```toml
[networks.example.account.nickserv]
address = "NickServ@services.example.net"
prefix = "NickServ!NickServ@services.example.net"
```

| Account key | Default | Meaning |
| --- | --- | --- |
| `name` | required | Account name, without spaces. It is sent even when the daemon uses another nickname |
| `password_env` or `password_file` | required | Account password. With `nickserv`, it has no spaces and fits with the name and address in one IRC line of 512 bytes |
| `allow_plaintext` | `false` | Must be `true` to log in with `tls = false`, and is refused with TLS |
| `nickserv` | none | Table. Without it, the daemon uses SASL |

| NickServ key | Default | Meaning |
| --- | --- | --- |
| `address` | required | `nickname@server` of the service. The password is sent there |
| `prefix` | required | `nickname!user@host` of the service, with the same nickname as `address`. Only messages with exactly this prefix can confirm or refuse the login |

To find both values, run `/whois NickServ` in a normal IRC client, and check the answer against the documentation of the network. `address` is the nickname followed by `@` and the server NickServ is on. Copy `prefix` exactly, including upper and lower case.

After the welcome, the daemon sends `IDENTIFY name password` to `address`. The login is confirmed by numeric `900`, or by a message from `prefix` that contains `you are now identified`, `password accepted` or `you are now logged in`. Case is ignored.

The login counts as refused:

- with SASL, on numeric `902`, or on `904` after the password was sent,
- with NickServ, on a message from `prefix` that contains `invalid password`, `password incorrect`, `incorrect password` or `authentication failed`,
- with NickServ, when 30 seconds pass without confirmation although a user with the nickname of NickServ answered. This covers an unknown account, wording the daemon does not know, and a wrong `prefix`.

Not covered:

- registering an account,
- SASL EXTERNAL,
- services that do not accept `IDENTIFY name password`,
- networks that refuse a message to `nickname@server`,
- a confirmation in other words, without numeric `900`,
- colour codes inside one of the phrases above,
- a network that lets users take the user and host of NickServ,
- a server that logs you in before `IDENTIFY` is sent, for example through the server password, and then sends no new confirmation,
- being logged out after joining: the daemon does not notice.

## Index

The daemon indexes the packs that bots announce in the configured channels. It indexes nothing from private messages and notices, and reads them only from a bot it [asked for a pack](#downloading). It recognises this line format:

```text
#12   30x [ 45M] Made-up.File.tar
```

That is `#` and the pack number, a count followed by `x`, the size in brackets with the unit `K`, `M`, `G` or `T`, then the file name. Colour and style codes are removed first. Lines in any other format are ignored.

The index is the SQLite table `packs`, with one row per network, bot and pack number. A new announcement for the same three updates the row. The table `pack_words` holds the words of the file names for the search.

The first start after an update from 0.2.0 indexes the words of the packs already there. You cannot go back afterwards: 0.2.0 refuses the upgraded database.

| Column | Meaning |
| --- | --- |
| `id` | Internal key, which links the row to its words. It is not the pack number |
| `network` | Network name from the configuration |
| `bot_key` | Nickname of the bot, lower-cased by the rules of the network |
| `number` | Pack number |
| `bot` | Nickname of the bot, as last written |
| `file_name` | File name |
| `approximate_size` | Size in bytes. It is approximate: bots round the size they announce |
| `last_seen` | Time of the last announcement, in seconds since 1970 (UTC) |

To list the packs seen last, run this from the working directory of the daemon, as the same user. Only read from the database: adding a pack or changing a file name with `sqlite3` fails, because the search words are computed by the daemon. The `sqlite3` tool must be version 3.37 or later, and 3.43 or later to query `pack_words`.

```sh
sqlite3 xdcc.db "SELECT network, bot, number, file_name, approximate_size, datetime(last_seen, 'unixepoch') FROM packs ORDER BY last_seen DESC LIMIT 20"
```

SQLite keeps `xdcc.db-wal` and `xdcc.db-shm` files next to the database. They belong with it: do not delete or move one without the others.

Nothing is removed from the index yet. Some changes leave old rows behind:

- Renaming a network in the configuration creates new rows under the new name. The old rows stay.
- Bot nicknames are compared with the `CASEMAPPING` of the network: `rfc1459` until the network announces one, and `ascii` if it announces an unknown one. If a network changes it, the old rows of the affected nicknames stay.

## Web UI

The daemon can serve a page to search the index from a browser. It is off unless the configuration has a `[web]` table:

```toml
[web]
token_env = "XDCC_WEB_TOKEN"
```

| Web key | Default | Meaning |
| --- | --- | --- |
| `listen` | `127.0.0.1:8080` | IP address and port. A host name is refused |
| `token_env` or `token_file` | required | Token that the page asks for: 16 to 256 ASCII letters, digits and punctuation, without spaces |

Create a token with:

```sh
openssl rand -hex 32
```

The variable or the file follows the same rules as the other [secrets](#configuration). Restart the daemon after you change the configuration or the token.

Without `[web]`, the daemon logs `web UI off` and works as before, so a 0.2.0 configuration keeps working. With `[web]`, the daemon does not start if it cannot take the port: it prints `cannot listen on` with the reason.

The daemon speaks plain HTTP. On the same machine, open `http://127.0.0.1:8080` and enter the token. The browser keeps it until you close the tab or choose "Forget token". Downloaded files stay: see [Downloading in the page](#downloading-in-the-page).

### Searching

Type words of the file name:

- A file must have all of them, in any order. Case and accents are ignored.
- The beginning of a word is enough: `s01` finds `S01E02`, `e02` does not.
- Every character that is not a letter or a digit separates words, so `made-up` is two words.
- Text written without spaces, such as Chinese or Japanese, counts as one word: only its beginning matches.

A search has at most 200 characters and 20 words. Results are ordered by file name and come 50 at a time.

### Downloading in the page

1. Choose "Download" on a result. The page asks the bot through the daemon and writes the file to the private storage of the browser.
2. When the file is complete, choose "Save to disk". The browser copies it to your disk, so you need room for it twice.
3. Check that the copy is complete, then choose "Remove from browser".

- The page needs HTTPS, or `http://127.0.0.1` or `http://localhost`. Otherwise it can only search.
- Keep the page open during a download. Closing or reloading it stops the download. The browser warns first, except Safari on iOS. The partial file is kept.
- Complete and partial files stay in the browser after a reload and after "Forget token", until you remove them. On a borrowed computer, remove them yourself. The browser may also delete them.
- The page checks the room before it asks the bot, from what the browser reports. The report can be wrong. Safari before 17 reports nothing, so there the page cannot check before asking.
- Firefox limits what a site may store, to at most 10 GiB unless you accept when it asks to store more. The private windows of Firefox and Safari cannot store files.
- Closing the page frees the bot at once. When the connection is lost without being closed, for example because the network is gone or the computer sleeps, the daemon may only notice when it next writes to the page. The bot can then stay busy for up to 2 minutes.

#### Progress and cancelling

A running download shows its percentage, then its speed after 3 seconds and the time left after 10. When no byte arrives for 10 seconds, it says "no data arriving".

**Cancel.** Choose "Cancel" while the page asks the bot or receives the file. The page deletes the partial file, after a confirmation if part of the file is kept. To keep that part, close the page instead, which stops every download of the page. While the page waits to try again, choose "Stop trying", then "Remove from browser". If you cancel before the bot sends anything, it may need 30 seconds before it can be asked again.

#### Interrupted downloads

A download that stops after its file started to arrive, and that you did not cancel, keeps its partial file, which the page lists with the number of bytes it has.

**Automatic attempts.** When a transfer is cut and the page is still open, the page resumes it by itself. It waits 35 seconds, then 1, 2, 4 and 5 minutes after each attempt that added nothing to the file. An attempt that adds bytes brings the wait back to 35 seconds. The page stops after 5 attempts in a row without progress, after 50 attempts in all, or at once for a cause that cannot go away by itself. "Stop trying" ends them too. A hidden tab or a sleeping computer only delays an attempt.

**Resume.** Choose "Resume" on the entry, or "Download" on a result with the same network, bot, pack number and file name. The page asks the bot to continue the file, and may ask again for the last 8 MiB of what it has. Opening the page never resumes anything by itself. Resuming needs the token.

**Start again.** If the bot does not continue the file, you can try "Resume" again or choose "Start again" to get the whole file. The partial file is deleted only when the bot sends the file again.

**Another file.** If the bot now offers another file under that pack number, nothing of it is added to yours, and the partial file cannot be resumed. "Start again" replaces it with the new file, and "Remove from browser" deletes it.

Only one tab works on a download at a time. The others show that another tab has it.

#### Files of another version

A complete file stored by version 0.4.0 can still be saved and removed. The partial files that 0.4.0 left are deleted when the page opens, as they cannot be resumed. If you go back to 0.4.0, its page does not see the files that a newer page stored. They still use room, and only a newer page or clearing the site data of the browser removes them.

#### Requirements

The page needs at least Chrome 102, Firefox 111 or Safari 15.4. Only Chromium was tested: what this section says of Firefox and Safari comes from their documentation.

### From another machine

Never open the port itself to other machines: the token would travel unencrypted. Use a reverse proxy with HTTPS, or an SSH tunnel. Downloading in the page also needs one of the two, as browsers only store files for HTTPS and local addresses.

**Reverse proxy.** This example uses [Caddy](https://caddyserver.com) on the machine of the daemon. It works with the package, the archive and [Docker](#docker). You need a DNS name that points to the machine, with ports 80 and 443 open, so that Caddy can get a certificate.

```sh
sudo apt install caddy
```

Replace the content of `/etc/caddy/Caddyfile` with your name:

```text
xdcc.example.net {
    reverse_proxy 127.0.0.1:8080
}
```

```sh
sudo systemctl reload caddy
```

A proxy must not compress `/api/download`: the page refuses a compressed answer, as it could not tell whether the file is complete. The example above does not compress.

Then open `https://xdcc.example.net`. Caddy keeps no access log unless you add one. An access log contains the searched words, which are part of the address. It does not contain the token, which is sent in a header whose value Caddy redacts by default.

**SSH tunnel.** Without a DNS name, run this on your computer and keep it open, then open `http://127.0.0.1:8080` there:

```sh
ssh -L 8080:127.0.0.1:8080 you@your-server
```

## Downloading

`GET /api/download` asks a bot for one pack and relays the file as it arrives. The daemon keeps no copy. It needs the `[web]` table and the same token as the [web UI](#web-ui). The [page](#downloading-in-the-page) uses it.

| Parameter | Value |
| --- | --- |
| `network` | Network name from the configuration |
| `bot` | Nickname of the bot, written as in the [index](#index) |
| `number` | Pack number |

All three are required, and the pack must be in the index. With `curl`:

```sh
printf 'Authorization: Bearer %s\n' "$(cat web.token)" |
  curl -H @- --fail --dump-header made-up.headers --output made-up.mkv --get \
    --data-urlencode network=example \
    --data-urlencode bot=PackBot \
    --data-urlencode number=12 \
    http://127.0.0.1:8080/api/download
```

Here `web.token` is a file that holds the token. The token is read from standard input, so it does not show in the list of processes.

The whole file is answered with `200`, and `Content-Length` has the size that the bot announced. Its `Content-Disposition` has the file name from the bot's offer, made safe, or `pack-` and the number when nothing is left of that name. The offered file can differ from the search result if the bot has reused the pack number.

**A `curl` that fails means there is no complete file.** When a transfer fails, the daemon closes the connection before the announced size, and `curl` exits with an error, normally 18. Keep the file and [resume](#resuming). An error before the file starts makes `curl` exit with 22 and print the status, see [Errors](#errors).

The daemon holds back the last bytes until the bot closes the connection, or for 5 seconds. If the bot sends more than it announced in that time, the download fails. After that, the daemon closes the connection to the bot and counts the download as complete. It never relays more than the announced size, but it cannot tell whether a bot would have sent more later.

### Resuming

To get the rest of a file, send the same request with:

- a `Range: bytes=N-` header, where `N` is the number of bytes you have,
- `name`: the file name of the first answer, which is the `filename*` value of `Content-Disposition`, percent-decoded,
- `size`: the `Content-Length` of the first, whole answer.

The daemon answers `206` with `Content-Range`, and the bytes from `N`. It first checks that the bot still offers a file with that name and that exact size. Two files that have both in common cannot be told apart.

With `bash`, after the command above failed during the transfer:

```bash
size=$(sed -n 's/^[Cc]ontent-[Ll]ength: *//p' made-up.headers | tr -d '\r')
encoded=$(sed -n "s/.*filename\*=UTF-8''//p" made-up.headers | tr -d '\r')
name=$(printf '%b' "${encoded//\%/\\x}")
printf 'Authorization: Bearer %s\n' "$(cat web.token)" |
  curl -H @- --fail -C - --output made-up.mkv --get \
    --data-urlencode network=example \
    --data-urlencode bot=PackBot \
    --data-urlencode number=12 \
    --data-urlencode "name=$name" \
    --data-urlencode "size=$size" \
    http://127.0.0.1:8080/api/download
```

`-C -` takes `N` from the size of `made-up.mkv`. If the transfer is cut again, run the `curl` command again.

- The plain `filename` value differs from `filename*` when the name is not ASCII, and gets `other_file`. `curl -J` saves under that plain name.
- Without `name` and `size`, the daemon ignores `Range` and sends the whole file. `curl` then stops and leaves your file as it is.
- Do not resume with `--fail-with-body`: curl 8.14.1 then reports an error such as `other_file` as "Cannot resume", and hides the status.
- The daemon ignores any other form of `Range`, and `bytes=0-` asks for the whole file.

### Limits

- 8 downloads at once.
- One at a time from each bot on a network.
- The bot has 60 seconds to offer the file. This includes the time the request waits for its turn to be sent: requests and `JOIN` share the [same pace](#running).
- To resume, the bot then has 20 seconds to agree.
- Then 30 seconds to accept our connection, and 30 seconds to send the first byte.
- A transfer is cut after 120 seconds without progress, whether the bot sends nothing or you read nothing.
- Stopping the daemon cuts the running downloads after 2 seconds.

When you give up before the file arrives, or the daemon does, it tells the bot to forget the request (`XDCC REMOVE`, then `XDCC CANCEL`). It then refuses requests for that bot for 30 seconds with `bot_busy`, so that a late offer cannot answer the next request. A transfer that is already running is ended by closing its connection.

### Errors

Before the file starts, an error is a JSON body such as `{"error":"bot_busy"}`. Nothing in the body tells about a failure later on: the connection closes early.

| Status | `error` | When |
| --- | --- | --- |
| 400 | `invalid_pack` | `network`, `bot` or `number` is missing or malformed. Or only one of `name` and `size` is there, one is empty or malformed, `size` is 0, or `Range` starts after `size` |
| 401 | `invalid_token` | The token is missing or wrong |
| 404 | `unknown_pack` | The pack is not in the index |
| 409 | `bot_busy` | A download from this bot is running, or a request was withdrawn less than 30 seconds ago |
| 409 | `other_file` | The offer has another name or size than `name` and `size` |
| 416 | `invalid_range` | `Range` starts at `size`: there is nothing left to send. `Content-Range` is `bytes */size` |
| 500 | `internal` | The daemon cannot read the index. The log says why |
| 502 | `bot_offline` | The bot is not on the network, quit, or has a name that cannot receive a private message |
| 502 | `no_such_pack` | The bot says that the pack number is invalid |
| 502 | `bot_queued` | The bot put the request in its queue. The daemon leaves the queue. `message` has the bot's answer |
| 502 | `bot_refused` | The bot or the server refused. `message` has the answer |
| 502 | `offer_refused` | The offer is malformed, passive, without a size, or uses a port below 1024 |
| 502 | `address_refused` | The offer has a non-public address and the network does not set `allow_private_addresses` |
| 502 | `transfer_failed` | The daemon cannot connect to the bot, or receives no first byte |
| 502 | `not_resumed` | The bot did not agree to continue the file within 20 seconds, or from another position. `message`, if present, has the last thing the bot said |
| 503 | `network_down` | The network is not configured, not connected or not logged in yet, or the connection was lost while asking |
| 503 | `too_many_downloads` | 8 downloads are running. `max` gives the limit |
| 503 | `unavailable` | The index is busy or too slow to answer. Try again |
| 504 | `bot_silent` | No offer within 60 seconds. `message`, if present, has the last thing the bot said |

`message` is cut at 300 characters, without colour codes, and with your passwords and channel keys replaced.

The daemon recognises the refusals of [iroffer-dinoex](https://github.com/dinoex/iroffer-dinoex) bots. A refusal worded differently ends as `bot_silent`, with the text in `message`.

The log has `download complete` or `download failed` for each file that started.

### Network access

Besides the IRC ports, the daemon opens TCP connections to the address and port that each bot offers, on port 1024 or above. The firewall must allow them. Reaching a bot on an IPv6 address needs IPv6 on the machine, and in [Docker](#docker) IPv6 enabled for the container.

Only public addresses are accepted. To try the daemon with a bot on your own machine or local network, set `allow_private_addresses = true` on that network. Ports below 1024 are refused all the same.

### Not supported

- waiting in the queue of a bot,
- packs or bots that ask for a password,
- passive offers, where the bot connects to the daemon.

## Running

```sh
cargo run --release -p xdcc-daemon -- xdcc.toml
```

Logs go to stderr. Stop the daemon with Ctrl-C or `SIGTERM`: it sends `QUIT`, cuts the running [downloads](#downloading) and exits within a few seconds.

The daemon does not start if it cannot open the database. If storing a pack fails later, it logs `pack not stored` for that pack and keeps its connections. It does the same when 1024 packs are already waiting to be stored.

On stop, the daemon writes the waiting packs. It waits at most 2 seconds for the database, then logs that packs still queued may be lost. Lines it has not read when it stops are not indexed.

The daemon recovers on its own:

- **Lost connection**: running downloads continue, as each has its own connection. It reconnects after 10 seconds, doubling up to 10 minutes. The delay starts over once a connection has stayed registered for 10 minutes.
- **Refused login**: it disconnects and tries again after 10 minutes.
- **Other login failure**, such as a server without SASL or a NickServ that does not answer: it disconnects and tries again with the same delays as for a lost connection. With an account configured, it never joins without the login, and it never falls back from SASL to NickServ.
- **Silent server**: after 60 seconds without a line it sends `PING`, and reconnects if nothing arrives in the next 30 seconds.
- **Unresponsive server**: it gives up on a connection that takes more than 30 seconds to open, 60 seconds to welcome us, or 10 seconds to accept a line.
- **Refused or kicked from a channel**: it logs why and joins again after 30 seconds, doubling up to 1 hour. The delay starts over after 10 minutes in the channel. A `JOIN` without answer for 60 seconds counts as refused.
- **Nickname taken**: it tries the first 8 characters of the nickname followed by `1` to `9`. Each new connection starts with the configured nickname again.

It sends at most 4 `JOIN` and pack requests at once, then one line every 2 seconds.

### Debian and Ubuntu

The package installs the daemon as a systemd service on 64-bit Intel/AMD or ARM.

Tested on 64-bit ARM, in systemd containers: Debian 12, Debian 13 and Ubuntu 24.04. CI installs, updates, removes and purges it on Ubuntu 24.04, on both architectures.

**Install.** Download the package, check it and install it:

```sh
url=https://github.com/jdrouet/xdcc/releases/latest/download
curl -fLO "$url/xdcc-daemon_$(dpkg --print-architecture).deb"
curl -fLO "$url/SHA256SUMS"
sha256sum --check --ignore-missing SHA256SUMS
sudo apt install "./xdcc-daemon_$(dpkg --print-architecture).deb"
```

Write `xdcc.toml` in the current directory (see [Configuration](#configuration)), then:

```sh
sudo install -g xdcc -m 640 xdcc.toml /etc/xdcc/xdcc.toml
sudo systemctl start xdcc-daemon
```

Secrets, key files, logs and the database are at the same places as with [systemd](#systemd).

**Update.** Download, check and install the newer package as above. The configuration and the index are kept, and the service restarts. An older version refuses a database whose schema a newer one has upgraded.

**Remove.** `sudo apt remove xdcc-daemon` keeps the configuration and the index. `sudo apt purge xdcc-daemon` deletes `/etc/xdcc`, including the keys and certificates you put there, and `/var/lib/xdcc`. The user `xdcc` stays: `sudo userdel xdcc` removes it.

**Coming from the archive.** The package refuses to install over a manual installation. It changes nothing and prints these commands. Run them, then install the package again. Your configuration and index are kept.

```sh
sudo systemctl disable --now xdcc-daemon
sudo rm /etc/systemd/system/xdcc-daemon.service /usr/local/bin/xdcc-daemon
sudo systemctl daemon-reload
```

If the service is not running after the install, for example because you had disabled it:

```sh
sudo systemctl enable --now xdcc-daemon
```

**Going back to the archive.** Run `sudo apt remove xdcc-daemon` first. Download and extract the archive as below, then run only these commands: the user, the configuration and `xdcc.env` already exist.

```sh
sudo install xdcc-daemon/xdcc-daemon /usr/local/bin/
sudo install -m 644 xdcc-daemon/xdcc-daemon.service /etc/systemd/system/
sudo systemctl daemon-reload
sudo systemctl enable --now xdcc-daemon
```

While this installation is there, `sudo apt purge xdcc-daemon` keeps `/etc/xdcc` and `/var/lib/xdcc`.

### systemd

These steps use the archive. On Debian and Ubuntu, you can use the [package](#debian-and-ubuntu) instead.

You need a Linux server on 64-bit Intel/AMD or ARM, with systemd 239 or later. Before systemd 245, some sandboxing options are ignored with `Unknown lvalue` warnings, so the protection is weaker. The program is statically linked: it needs no particular libc.

Tested on 64-bit ARM:

- as a systemd service: Debian 12 and Rocky Linux 9,
- program only: Debian 11 and 13, Ubuntu 20.04, Rocky Linux 8 and 9, Fedora 45, Alpine 3.18.

**Download** the archive, check it and extract it:

```sh
url=https://github.com/jdrouet/xdcc/releases/latest/download
curl -fLO "$url/xdcc-daemon-$(uname -m).tar.gz"
curl -fLO "$url/SHA256SUMS"
sha256sum --check --ignore-missing SHA256SUMS
tar -xzf "xdcc-daemon-$(uname -m).tar.gz"
```

**Create the user** of the service:

```sh
sudo useradd --system --user-group --no-create-home --home-dir /var/lib/xdcc --shell /usr/sbin/nologin xdcc
```

**Install.** Write `xdcc.toml` in the current directory (see [Configuration](#configuration)), then:

```sh
sudo install xdcc-daemon/xdcc-daemon /usr/local/bin/
sudo install -d -g xdcc -m 750 /etc/xdcc
sudo install -g xdcc -m 640 xdcc.toml /etc/xdcc/xdcc.toml
sudo install -m 600 /dev/null /etc/xdcc/xdcc.env
sudo install -m 644 xdcc-daemon/xdcc-daemon.service /etc/systemd/system/
```

The `*_env` keys read variables from `/etc/xdcc/xdcc.env`. Edit it with `sudoedit`, one `NAME='value'` per line. The single quotes keep spaces, `"`, `$` and `\` as they are. The file may stay empty. systemd reads it, so only root needs access.

For the [web UI](#web-ui), either add `XDCC_WEB_TOKEN='your token'` to `/etc/xdcc/xdcc.env` and set `token_env = "XDCC_WEB_TOKEN"`, or create a file and set `token_file = "/etc/xdcc/web.token"`:

```sh
openssl rand -hex 32 | sudo install -g xdcc -m 640 /dev/stdin /etc/xdcc/web.token
sudo cat /etc/xdcc/web.token  # to enter it in the page
```

This is the same with the [package](#debian-and-ubuntu). After a change on a running service, run `sudo systemctl restart xdcc-daemon`.

A `*_file` or `ca_file` key needs an absolute path to a file that the group `xdcc` can read:

```sh
sudo install -g xdcc -m 640 made-up-private.key /etc/xdcc/
```

**Start** the service, now and at each boot:

```sh
sudo systemctl daemon-reload
sudo systemctl enable --now xdcc-daemon
```

**Logs.**

```sh
sudo journalctl -u xdcc-daemon -f
```

A working setup shows lines like these:

```text
Dec 31 15:16:55 d06025bd9eeb xdcc-daemon[122]: 2026-12-31T15:16:55.836156Z  INFO xdcc_daemon::network: registered network=example nickname="finder"
Dec 31 15:16:55 d06025bd9eeb xdcc-daemon[122]: 2026-12-31T15:16:55.836274Z  INFO xdcc_daemon::network: joined network=example channel=#made-up
Dec 31 15:16:55 d06025bd9eeb xdcc-daemon[122]: 2026-12-31T15:16:55.836384Z  INFO xdcc_daemon::network: joined network=example channel=#made-up-private
```

A configuration error stops the daemon, and systemd starts it again every 10 seconds. The journal says what is wrong.

**Database.** Leave `database` out, or keep it relative: the index is then `/var/lib/xdcc/xdcc.db`. To read it, with `sqlite3` 3.37 or later:

```sh
sudo -u xdcc sqlite3 /var/lib/xdcc/xdcc.db "SELECT network, bot, number, file_name FROM packs ORDER BY last_seen DESC LIMIT 20"
```

The `xdcc.db-wal` and `xdcc.db-shm` files next to it belong with it.

**Crashes.** systemd restarts the daemon after 10 seconds.

**Update.** Download and extract the new archive as above, then:

```sh
sudo install xdcc-daemon/xdcc-daemon /usr/local/bin/
sudo install -m 644 xdcc-daemon/xdcc-daemon.service /etc/systemd/system/
sudo systemctl daemon-reload
sudo systemctl restart xdcc-daemon
```

### Docker

The image `ghcr.io/jdrouet/xdcc` runs on 64-bit Intel/AMD and ARM. Here is a `compose.yaml`:

```yaml
services:
  xdcc:
    image: ghcr.io/jdrouet/xdcc:latest
    restart: unless-stopped
    env_file: xdcc.env
    ports:
      - "127.0.0.1:8080:8080"
    volumes:
      - ./xdcc.toml:/etc/xdcc.toml:ro
      - index:/data

volumes:
  index:
```

Before the first start, create `xdcc.toml` (see [Configuration](#configuration)) and `xdcc.env` next to it. `xdcc.env` may be empty. If `xdcc.toml` is missing, Docker creates a directory in its place.

```sh
docker compose up -d
docker compose logs -f
docker compose pull && docker compose up -d  # update
```

**Web UI.** The port of `compose.yaml` serves the [web UI](#web-ui). Without a `[web]` table nothing listens there, and you can remove `ports`. To turn the page on, the daemon must listen on every address of the container:

```toml
[web]
listen = "0.0.0.0:8080"
token_env = "XDCC_WEB_TOKEN"
```

Put `XDCC_WEB_TOKEN='your token'` in `xdcc.env` and run `chmod 600 xdcc.env`. To use a file instead, set `token_file = "/etc/xdcc.token"`, add `- ./web.token:/etc/xdcc.token:ro` to `volumes`, and give the file to the user of the image:

```sh
openssl rand -hex 32 > web.token
sudo chown 65532:65532 web.token
sudo chmod 400 web.token
```

Then open `http://127.0.0.1:8080` on the server, or see [From another machine](#from-another-machine).

Keep `127.0.0.1:` in `ports`. With `"8080:8080"`, Docker publishes the page without encryption on every address of the server, and can bypass the host firewall.

Stopping the container sends `SIGTERM`, and the daemon sends `QUIT` within Docker's default 10 seconds.

**Secrets.** The `*_env` keys read variables from `xdcc.env`, one `NAME='value'` per line. The single quotes stop Compose from expanding `$`. `xdcc.env` can have mode 600.

**Files.** The daemon runs as user 65532. That user must be able to read `xdcc.toml` and every file named by a `*_file` or `ca_file` key. Mount each of those files too, and use its path inside the container, as an absolute path, in the configuration.

**Database.** Leave `database` out, or keep it relative: the working directory is `/data`. A database outside `/data` is lost with the container.

**Volumes.** The named volume works as is. To use a host directory instead (`./data:/data`), first create it and give it to the user of the image:

```sh
mkdir data && sudo chown 65532:65532 data
```

The `xdcc.db-wal` and `xdcc.db-shm` files are in the same directory as the database. `docker compose down -v` deletes the named volume, and the index with it.

**Reading the index.** Copy `/data` out of the stopped container into a directory that does not exist yet, then run `sqlite3` on the copy:

```sh
docker compose stop
docker compose cp xdcc:/data ./copy
docker compose start
sqlite3 copy/xdcc.db "SELECT network, bot, number, file_name FROM packs ORDER BY last_seen DESC LIMIT 20"
```

**Tags.** `X.Y.Z` is one version, `latest` is the highest version published. An older version refuses a database whose schema a newer one has upgraded.

## Licenses

The licenses of the code linked into the program are in `licenses/` in the archive, and in `/usr/share/doc/xdcc-daemon/` in the package and the image. SQLite is in the public domain. To copy them out of the image:

```sh
id=$(docker create ghcr.io/jdrouet/xdcc)
docker cp "$id:/usr/share/doc/xdcc-daemon" .
docker rm "$id"
```

## Contributing

Install [rustup](https://rustup.rs), [cargo-nextest](https://nexte.st) and [cargo-deny](https://github.com/EmbarkStudios/cargo-deny), then run the gate from [AGENTS.md](AGENTS.md#gate). Changes to the web page also need Node and the browser tests described there.

- [AGENTS.md](AGENTS.md): how we work, definition of done, code rules
- [CONTEXT.md](CONTEXT.md): vocabulary
- [docs/adr](docs/adr): decisions

To test the Docker image, you need Docker with host networking:

```sh
docker build -t xdcc . && cargo test -p xdcc-daemon --test it -- --ignored
```

This also runs the test that relays more than 4 GiB over loopback.

To save a file of more than 4 GiB from the browser, run this in `crates/xdcc-daemon/tests/browser`, after the setup of the gate. It needs 10 GB free on the disk.

```sh
XDCC_LARGE=1 node --test download.test.mjs
```

To build the Debian package from an archive, run `packaging/deb/build.sh <archive> <output.deb>` on Linux of the same architecture, with cargo-deb 3.8.0.

To release, change the version in `crates/xdcc-daemon/Cargo.toml` and `Cargo.lock`, merge, then push the tag `vX.Y.Z`. The tag publishes the image, and a GitHub release with the programs, the Debian packages and their checksums. If a job fails, you can safely re-run the failed jobs within 7 days.
