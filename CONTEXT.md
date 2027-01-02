# XDCC

Finding files offered by bots on IRC and getting them on the user's disk.

## Language

### IRC side

**Network**:
A group of IRC servers sharing the same users and channels. We hold one connection per network.
_Avoid_: Server, host

**Channel**:
A room on a network where bots announce their packs.
_Avoid_: Room, chan

**Channel key**:
The secret some channels ask for when joining.
_Avoid_: Channel password

**Bot**:
An IRC user that offers packs, identified by its nickname on a network. Nicknames that differ only by case, by the rules of the network, are the same bot.
_Avoid_: Sender, peer, seeder

**Announcement**:
A channel message in which a bot describes one of its packs.
_Avoid_: Event, ad, listing

**Account**:
Our registered identity on a network, used to log in.
_Avoid_: User, login

**Nickname**:
The name we use on a network. It can differ from the configured one when that one is taken. It is not the account.
_Avoid_: Username, handle

### Index

**Pack**:
A file offered by a bot under a pack number. It is identified by its network, bot and pack number, whatever the channel it was announced in. Its announced size is approximate.
_Avoid_: Item, file, release

**Pack number**:
The number to give a bot to get a pack. A bot can reuse it later for another file.
_Avoid_: Slot, id

**Last seen**:
The last time a pack was announced.
_Avoid_: Updated at

### Getting files

**Download**:
A user's request to get one pack, from the moment it is asked until the browser has the whole file, or it failed or was cancelled. An interrupted download is not over: it can be resumed. It remembers the file it was asked for, even if the pack changes afterwards.
_Avoid_: Job, task

**Cancel**:
Ending a download at the user's request and deleting its partial file.
_Avoid_: Abort, stop

**Offer**:
A bot's reply to a request, saying how to fetch the file.
_Avoid_: Send, response

**Withdraw**:
Telling a bot to forget a request for which no transfer is running.
_Avoid_: Cancel, abort

**Transfer**:
One connection between a bot and the daemon that carries the bytes of a download. A download that is interrupted and resumed has several.
_Avoid_: Download, stream

**Resume**:
Continuing a download with a new transfer, from the bytes the browser already has.
_Avoid_: Retry, restart

**Position**:
The number of bytes of a file that a resumed transfer continues from. It is at most what the client has.
_Avoid_: Offset

**Start again**:
Downloading the pack of a partial file from the beginning, when the file cannot be continued.
_Avoid_: Restart, retry

**Relay**:
Passing the bytes of a transfer to the browser as they arrive, without keeping them on the server.
_Avoid_: Proxy, cache

**Browser storage**:
The private space of the browser where a download is written. A file, complete or partial, stays there until the user removes it.
_Avoid_: Browser fs, cache

**Partial file**:
The bytes of an interrupted download that are in the browser storage.
_Avoid_: Temporary file, cache

**Save**:
Copying a complete download from the browser storage to the user's disk.
_Avoid_: Export, download

**Passive transfer**:
A transfer where the bot connects to us, instead of us connecting to the bot.
_Avoid_: Reverse DCC

### Programs

**Daemon**:
The long-running program that holds the connections and the index, relays the downloads, and serves the web UI.
_Avoid_: Server, listener

**Package**:
The `.deb` file that installs the daemon on Debian or Ubuntu.
_Avoid_: Pack (a pack is a file a bot offers)

**Token**:
The secret a user enters to use the web UI. The daemon reads it from its configuration.
_Avoid_: Password, API key

**Web UI**:
The page served by the daemon to search packs and download them.
_Avoid_: Frontend, client, app
