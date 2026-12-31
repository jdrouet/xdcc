# The daemon relays downloads to the browser and stores no file

The user wants the file on their own disk, not on the server. The daemon passes the bytes from the bot to the browser as they arrive. The browser writes them to its private storage, then the user saves the complete file to disk.

## Considered options

- **Keep files on the server until deleted**: survives a closed tab, but needs disk space and cleaning on the server.
- **Delete the server copy once fetched**: same flow with less disk, still needs room for the largest file.

## Consequences

- The page must stay open during a download, and a slow browser slows the bot down. Some bots drop slow transfers.
- The browser is the only one that knows how many bytes it has, so it gives the position to resume from.
- The browser limits how much a site can store. The page has to check there is enough room before starting.
- Browser storage only works in a secure context, so the web UI needs HTTPS unless it is opened on localhost.
