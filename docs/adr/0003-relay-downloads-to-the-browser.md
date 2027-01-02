# The daemon relays downloads to the browser and stores no file

The user wants the file on their own disk, not on the server. The daemon passes the bytes from the bot to the browser as they arrive. The browser writes them to its private storage, then the user saves the complete file to disk.

## Considered options

- **Keep files on the server until deleted**: survives a closed tab, but needs disk space and cleaning on the server.
- **Delete the server copy once fetched**: same flow with less disk, still needs room for the largest file.

## Consequences

- The page must stay open during a download, and a slow browser slows the bot down. Some bots drop slow transfers.
- The client is the only one that knows how many bytes it has, so it gives the position to resume from, with the name and exact size of its file. Without both, `Range` is ignored.
- A bot can reuse a pack number, so the daemon compares the name and size with the offer before it asks the bot to resume or connects to it. Two files with the same name and size cannot be told apart.
- `DCC RESUME` is sent with the literal name `file.ext`: iroffer matches on the port, so the offered name never goes back to IRC.
- A resumed download is answered with `206`, and another file with `409`. `If-Range` does not fit: when it does not match, HTTP sends the whole new file, which would replace what the client has.
- The browser limits how much a site can store. The page has to check there is enough room before starting.
- A worker writes each download with a synchronous access handle, so that bytes are in the file as they arrive, which resuming needs. `createWritable()` only commits on close.
- A partial file is kept until it is completed, or the user removes or cancels it, as it can hold hours of transfer. It can only be resumed with its record, so the page deletes data that has none. A failure to read the stored files deletes nothing.
- A download has its data in `<id>.data`, its record in `<id>.part` while it is partial and in `<id>.done` once complete, and an empty `<id>.other` when it must not be resumed. Version 0.4.0 used `<id>` and `<id>.json`, and deletes data without that record. With new names, an old tab leaves the new files alone. A complete file of 0.4.0 is still read.
- The partial record is written and closed before the first byte, so that whatever arrives can be resumed. The record of a complete file is written after the data is closed. A file without a valid record is never offered for saving.
- The worker flushes every 4 MiB and on a cut. After a crash, the end of a file may never have been written, so a resume asked by the user goes back 8 MiB. An automatic attempt follows a flush that succeeded and goes back by nothing.
- The automatic attempts and their waits run in the worker, which holds a Web Lock on the download from before its file exists until it is complete, failed, interrupted or cancelled, waits included, so that another tab neither resumes nor deletes it.
- The worker deletes the files of a cancelled download before it frees the lock, as only the tab that downloads can cancel. It never deletes for a cancel a file that has its exact size.
- The user saves a file through `<a download>` on a `blob:` address typed `application/octet-stream`, so that the browser never opens it in the origin of the page. The page does not learn when the copy is done, so only the user removes the file.
- Browser storage only works in a secure context, so the web UI needs HTTPS unless it is opened on localhost.
- The response announces the size of the offer. A failed transfer closes the connection before that size, so the client can tell it from a complete file.
- The daemon holds back the last bytes until the bot closes, or for 5 seconds, and fails the download if more arrive. Waiting only for the close would fail bots that wait for the receiver to close first. The price: after 5 seconds the daemon closes the connection and counts the file as complete, so a bot that sends too much later goes unnoticed. Nothing more is received or relayed.
- A running transfer is ended by closing its connection, with nothing sent on IRC. `XDCC CANCEL` stops every transfer to our nickname, so a late one could stop the next download. It is sent, after `XDCC REMOVE`, only for a request without a running transfer.
- A reader that closes, resets or half-closes its connection has left: the daemon hangs up on the bot at once, and the bot can be asked again. A slow or paused reader has not left, and the limit of 120 seconds without progress applies to it. A connection lost without a close is only noticed when a write fails or at that limit, so the bot can stay busy for up to 2 minutes. A client that sends extra bytes after its request, then leaves, is also only noticed at that limit: no browser is known to do it.
- A bot serves one download at a time. Offers carry no pack number and `XDCC CANCEL` is per nickname, so two requests to one bot could not be told apart. After a request is withdrawn, the bot stays reserved for 30 seconds against late offers.
