# Downloads

Design of the downloads in the web UI, for issues #10, #11 and #12. It adds to the [search page](search-page.md): its tokens, its names and its rules apply here and are not repeated. The queue of a bot (#13) is not designed, only [given a place](#room-for-the-next-story).

**Job:** when I have found a pack, I want to get its file on my disk from the same page, so I don't need another program. When it is interrupted, I want it to continue where it stopped, so a network problem doesn't cost me hours. While it runs, I want to know when it will be ready, and to stop it if it isn't worth the wait.

**State:** built, for #10, #11 and #12: the [daemon part](#daemon-api) and the page.

## Decisions

| Subject | Decision | Why |
| --- | --- | --- |
| Place | A "Downloads" section at the end of the page, outside the token and search views | Starting a download moves nothing under the pointer, and a stored file can be saved without a token |
| Result | One button. It starts the download, then leads to it | The result can be far from the section |
| Saving | `<a download>` on a `blob:` address, in every browser | See [Saving](#saving) |
| Removing | Always the user's choice, with a confirmation | The page can't know that the copy on the disk is complete |
| Interrupted download | Its partial file is kept, with an entry, until it is completed or the user removes it | It can hold hours of transfer, and it must not use room unseen |
| Cut transfer | The page resumes by itself, until 5 attempts in a row add nothing or 50 attempts in all, then lets the user do it | See [Automatic attempts](#automatic-attempts) |
| Bot that can't resume | "Start again", with a confirmation. The partial file goes only when the bot sends the file again | If the bot is gone by then, nothing is lost |
| Pack that offers another file | The download stops and the partial file stays, but is never resumed again. "Start again", with a confirmation, or "Remove from browser" | The bot no longer has the rest under that number. What is there stays until the user decides |
| Partial file of a closed page | Listed as "Interrupted" when the page opens. Nothing resumes by itself then | Opening the page to search must not start a transfer |
| Forgotten or refused token | Running downloads continue, stored files stay, complete or not. No new attempt without a token | The daemon checks the token when a transfer starts. Losing hours of transfer needs a clearer request |
| Progress | One line of text in the entry: percentage, speed, time left. No bar | The percentage says the same as a bar, and some screen readers beep or talk while a `<progress>` moves |
| Cancel | Deletes the partial file, with a confirmation if there is one. "Stop trying" keeps it | A wrong click must not cost hours. With nothing kept, there is nothing to confirm |
| Download that ends during the confirmation | The dialog closes by itself and nothing is deleted | The question was about a running download. A file that became complete must stay |
| Writing | `createSyncAccessHandle()` in a worker, `download.js`, not `createWritable()` | Bytes land in the file as they arrive, which resuming needs, and Safari 15.2 has it. `createWritable()` only commits on `close()`, Safari has it from 26, and [WebKit bug 337393](https://bugs.webkit.org/show_bug.cgi?id=337393) leaves a second copy that is never deleted |

## Worker

Each thing done with the files of a download has its own worker: a transfer with its automatic attempts, the listing on opening, and a removal. The worker checks the room, calls `fetch`, reads the records, writes and deletes. A failed download keeps its file if it has a partial record. The page does the UI and the saving.

The page sends the token with `postMessage`, and the worker uses it only in the `Authorization` header. While a transfer worker runs, the page can send it:

| Message | Meaning |
| --- | --- |
| `{n, token, reserved}` | The answer to `ask`, sent before each automatic attempt: the token of the tab now, and the room that its other downloads still need |
| `{stop: true}` | "Stop trying". It ends a wait, an ask, a request or a transfer. Once every byte is received and flushed, the download completes all the same |
| `{cancel: true}` | "Cancel". It stops like `stop`, then deletes the files of the download. See [Cancelling](#cancelling) |
| `{now: n}` | Ends wait number `n` at once, and is ignored for any other wait. Sent by "Download" on a [matching result](#download) |

`new Worker()` is a trusted types sink. The page creates one policy, `download`, whose `createScriptURL` ignores its input and returns `"download.js"`. A browser without `trustedTypes` gets the plain string. The [content security policy](search-page.md#security) allows no other policy.

## Flow

1. The page opens, and lists the files stored in the browser, complete or interrupted. If it can't download, it says why and shows no "Download" button.
2. The user chooses "Download" on a result. An entry appears in "Downloads".
3. The page checks the room with the announced size. If it is too small, the download fails there: nothing is asked of the bot.
4. The page asks the daemon, and waits for the bot.
5. The answer arrives. The page checks the room again with the exact size, then writes the bytes as they come.
6. The file is complete. The user chooses "Save to disk", and the browser shows its own progress or question.
7. The user checks the file on the disk, then chooses "Remove from browser" and confirms.

Steps 3 to 5 can end in a [failure](#failures):

- **Before the file started**: the download has failed. "Download" on the result starts again from step 3.
- **After**: the download is interrupted, and its partial file stays.

An interrupted download continues like this:

1. After a cut, the page waits, then resumes by itself. After a page or a browser was closed, the user chooses "Resume".
2. The page checks the room for the missing bytes, then asks the daemon for the rest of the same file.
3. The bytes go after those already there, until the file is complete. Another cut goes back to step 1.

It can also stop there:

- **The attempts are used up, or the cause can't go away by itself**: the entry says why, with "Resume" and "Remove from browser".
- **The bot does not continue the file**: "Start again" is offered too.
- **The pack offers another file**: nothing is written. The partial file stays, and the user starts again with the new file or removes it. "Resume" is never offered for it again, also after a reload.

While the page asks the bot or receives the file, the user can choose "Cancel". The download is then over, and nothing of it is kept.

## Structure

```text
xdcc               [Downloads (2)] [Forget token]

Search packs
...
Made-up.File.tar
Size about 45 MB   Bot ExampleBot   Network example
Pack #12   Last seen 31 Dec 2026, 15:16
[ Show in Downloads ]
Complete. Save it to keep it: ...
----------------------------------------------------
...

Downloads
----------------------------------------------------
Made-up.File.tar
Size 45 MB (47,185,920 bytes)   Bot ExampleBot
Network example   Pack #12
Complete. Save it to keep it: ...
[ Save to disk ] [ Remove from browser ]
----------------------------------------------------
Other.File.zip
Size about 7 MB   Bot OtherBot   Network example   Pack #3
The bot did not offer the file within 60 seconds. ...
Received from IRC: "All slots busy"
[ Dismiss ]
----------------------------------------------------
Large.File.mkv
Size 2.1 GB (2,254,857,830 bytes)   Bot ExampleBot
Network example   Pack #7
1.4 GB of 2.1 GB are kept in this browser. "Resume"
continues the download.
[ Resume ] [ Remove from browser ]
----------------------------------------------------
Running.File.mkv
Size 1.3 GB (1,395,864,371 bytes)   Bot ThirdBot
Network example   Pack #9
Downloading. Keep this page open: ...
62%, 2.4 MB/s, about 4 min left
[ Cancel ]
```

```html
<header>
  <p class="brand">xdcc</p>
  <button id="show-downloads" type="button" hidden></button>
  <button id="forget" type="button" hidden>Forget token</button>
</header>
<main>
  <p id="downloads-notice" class="notice" hidden></p>
  <!-- token-view, search-view -->
  <section id="downloads" aria-labelledby="downloads-title" hidden>
    <h2 id="downloads-title" tabindex="-1">Downloads</h2>
    <p id="downloads-note"></p>
    <ul id="entries" role="list"></ul>
  </section>
  <p id="downloads-status" class="unseen" role="status"></p>
  <dialog id="remove-dialog" aria-labelledby="remove-title" aria-describedby="remove-text">
    <h2 id="remove-title">Remove this file from the browser?</h2>
    <p id="remove-text"></p>
    <div class="field">
      <button id="keep" type="button" autofocus>Keep</button>
      <button id="remove" type="button">Remove</button>
    </div>
  </dialog>
</main>
```

A result gets this after its `dl`, and an entry the same with its own buttons. The `progress` line is only in an entry:

```html
<p class="state">Complete. Save it to keep it: ...</p>
<p class="answer">Received from IRC: "<bdi>All slots busy</bdi>"</p>
<p class="progress">62%, 2.4 MB/s, about 4 min left</p>
<div class="field"><button type="button">...</button></div>
```

In a result, the button comes before the state, so it doesn't move when the text changes. In an entry, the buttons come last.

- **Entries**: the newest first. Each is a `li` with `tabindex="-1"`, the name and a `dl` built like those of a result, without "Last seen".
- **Order of the buttons**: "Save to disk", "Resume", "Start again", "Stop trying", "Cancel", "Remove from browser", "Dismiss". Only those of the state are shown.
- **Name**: the announced one until the answer arrives, then the one of the answer. An interrupted download keeps the one of its first answer.
- **Size**: as in a result until the answer arrives, then the exact one without "about", followed by the bytes: "45 MB (47,185,920 bytes)", or "0.5 KB (512 bytes)". An exact size of 0 shows "0 KB".
- **Result**: its state repeats the text of its entry for as long as the result is on the page, but not its progress: one place that changes each second is enough. Results of a new search start without state.
- **"Downloads (n)"**: shown in both views while there are entries. `n` counts them all.

## States and copy

`{name}` is always passed through `clean`, for display and in `aria-label`.

### Page

| State | What the user sees |
| --- | --- |
| Nothing stored | No "Downloads" section, no button in the header |
| Stored files | The section, one "Complete" entry per file, in both views |
| Interrupted downloads | The section, one "Interrupted" entry per partial file, in both views |
| A stored download cannot be listed, as its worker does not start | Section with the note "Some stored downloads could not be listed. Reload the page." Nothing is deleted |
| Partial files without a readable record deleted | Section with the note "Incomplete downloads that cannot be resumed were deleted." These come from an earlier version of the page, or from a crash before the first bytes |
| Last entry removed or dismissed | The section stays until the page is reloaded, with the note "No downloads in this browser." |
| Not a secure context | Notice: "Downloads need HTTPS. This page was opened without it, so it can only search. Open it with HTTPS or through an SSH tunnel: see "From another machine" in the README." |
| Missing storage functions | Notice: "This browser cannot store downloads, so this page can only search. Update the browser or use another one." |
| Storage refused (`getDirectory()` or listing the files fails) | Notice: "The browser refused to store downloads, so this page can only search. If this is a private window, try a normal one." Nothing is deleted |

With a notice, results have no "Download" button, and searching works as before. Test `isSecureContext` first: without it the storage functions are missing too. The notice is under the header in both views, before any search.

### Download

| State | Text | Button of the result | Buttons of the entry |
| --- | --- | --- | --- |
| Not started | None | Download | No entry |
| Checking | "Checking the room in the browser." | Show in Downloads | None |
| Waiting | "Asking the bot for the file. The answer can take 2 minutes. Keep this page open." | Show in Downloads | Cancel |
| Running | "Downloading. Keep this page open: closing it stops the download. You can then resume it, if the bot can continue a file." | Show in Downloads | Cancel |
| Will resume | "The download was interrupted. {stored} of {size} are kept. The page tries again after {time}, attempt {n} of 5. Keep this page open." | Show in Downloads | Stop trying |
| Asking again | "Asking the bot to continue the file. The answer can take 2 minutes. Keep this page open." | Show in Downloads | Cancel |
| Interrupted | {kept}, after the reason if there is one. See [Failures](#failures) | Show in Downloads | Resume, Remove from browser |
| Not continued | "The bot did not continue the file from where it stopped. It may not be able to. Wait 30 seconds, then choose "Resume" to ask once more, or "Start again" to download the whole file. {stored} of {size} are kept until then." | Show in Downloads | Resume, Start again, Remove from browser |
| Another file | "The bot now offers another file under this pack number. Nothing of it was added to yours. {stored} of {size} of the first file are kept, but this page cannot complete them. Wait 30 seconds, then choose "Start again" to replace them with the new file, or remove them." | Download | Start again, Remove from browser |
| In another tab | "Another tab of this browser is downloading this file, or is about to. This entry changes when that tab stops." | Show in Downloads | None |
| Complete | "Complete. Save it to keep it: the browser may delete its copy. Saving needs the same room again on your disk." | Show in Downloads | Save to disk, Remove from browser |
| Asked to save | "The browser was asked to save this file. This page cannot see when it is done: look at the downloads of the browser, and keep this page open until then." | Show in Downloads | Save to disk, Remove from browser |
| Failed | See [Failures](#failures) | Download | Dismiss |
| Cancelled | "Cancelled. Nothing of this download is kept in this browser. The bot may need 30 seconds before it can be asked again." | Download | Dismiss |
| Gone | "This file is no longer in the browser storage. Another tab or the browser may have removed it." | Download | Dismiss |
| Removed or dismissed | None | Download | No entry |

- `{stored}` and `{size}` are written like the exact size, without "about" and without the bytes: "1.4 GB of 2.1 GB".
- `{kept}` is: "{stored} of {size} are kept in this browser. "Resume" continues the download."
- `{time}` is the time of day with its seconds, "15:16:05": `Intl.DateTimeFormat("en-GB", { timeStyle: "medium" })`. No countdown: it would change each second for nothing. "After", because a background tab can be late.
- `{n}` is 1 more than the attempts in a row that added nothing, so it goes back to 1 after [progress](#automatic-attempts).
- "Interrupted" has no reason when the page finds the file on opening, and after "Stop trying".
- "Not continued" lasts until the page closes. The file then opens as "Interrupted", and resuming it tells again.
- "Another file" lasts until the user starts again or removes the file, also after a reload. An empty file `<identifier>.other` next to the partial one [keeps it](#complete-or-not).
- "Running" also shows its [progress](#progress), between the state and the buttons.
- "Cancelled" lasts until the user dismisses it, downloads the same pack again, or reloads the page. The 30 seconds are those for which the daemon reserves a bot after a withdrawn request. A bot that was sending is free at once.

"Asked to save" is never written as "Saved". It lasts until the page closes: a stored file opens as "Complete".

The page finds a file "Gone" when the user saves, resumes or removes it. Another tab's new files appear after a reload: the list isn't kept in step between tabs, except for an entry "In another tab".

Choosing "Download" for a pack whose entry has failed, was cancelled or is gone replaces that entry. For a complete one it starts another download, with its own file: the pack may have changed.

Results of a new search don't know the entries. So "Download" first looks for an "Interrupted" or "Will resume" or "In another tab" entry of the same network, bot, pack number and file name, the newest first. The file name of the result matches the name of the entry, which the daemon may have cleaned, or the name that the first result announced, which the record keeps as `announced`. A record without `announced` matches by its name only. If there is one, "Download" resumes it at once, and the result follows that entry. For "Will resume", this ends the wait, the request counts as the next automatic attempt, and "Asking again" is announced. For "In another tab", nothing is asked: the focus goes to the entry. Otherwise it starts a new download. This avoids a second partial file of the same pack. "Not continued" and "Another file" are not looked for: there, "Download" gets the file of the pack as it is now, next to the partial one.

### Progress

The line of a running download has up to three parts, separated by a comma and a space:

| When | Text |
| --- | --- |
| First 3 seconds of a transfer | "62%" |
| From 3 seconds | "62%, 2.4 MB/s" |
| From 10 seconds | "62%, 2.4 MB/s, about 4 min left" |
| No new byte for 5 seconds | "62%" |
| No new byte for 10 seconds | "62%, no data arriving" |

The last two rows win over the first three. A speed of 0 also shows the percentage only, so the line never says "0 KB/s". Between 5 and 10 seconds the line doesn't speak of a problem: at the end of each file, the daemon can hold the last bytes for 5 seconds. "No data arriving" doesn't name a culprit, as the page can't know it. The line is hidden in every other state.

- **Percentage**: `Math.floor(written * 100 / size)`, in this order of operations. `written` counts all the bytes in the file, also those there before the transfer. Rounded down, so "100%" means that every byte is there. A size of 0 shows no line.
- **After "Resume"**: the percentage starts from the position, up to 8 MiB [before the end of the partial file](#resuming). So it can be a little lower than before, and is 0% if the partial file had 8 MiB or less: those bytes do arrive again. An automatic attempt goes back by nothing.
- **Speed**: the bytes added during the last 5 seconds, divided by the time in which they came. It is written like an exact size, followed by "/s": "512 KB/s", "2.4 MB/s".
- **Time left**: the missing bytes, divided by the average speed of the last 30 seconds, or of the whole transfer if it is shorter. With the 5 seconds of the speed, it would jump all the time.

| Time left | Text |
| --- | --- |
| Under 60 seconds | "less than 1 min left" |
| Up to 59 minutes, after rounding up to the minute | "about 4 min left" |
| More, rounded up to 10 minutes | "about 1 h left", "about 2 h 10 min left" |
| 24 hours or more, after rounding | "1 day or more left" |

How to measure:

- The page does it. While at least one download is running, one timer of 1 second notes, for each, the time from `performance.now()` and the last `written` that its worker gave. It then writes the line, only if its text changed. It keeps 30 seconds of notes.
- The notes start empty with each transfer, when the worker says "running", and the first one is the position. So bytes already there never count in the speed. The line appears at that moment, without waiting for the timer.
- Both speeds go from the oldest note inside their window to the newest, and need 3 seconds between them. If a hidden tab or a sleeping computer delays the timer, the old notes are out of the window and the speed comes back after 3 seconds, without a false peak.
- The worker reports at most every 250 ms, instead of every second. With the same period as the timer, a steady transfer would seem to change its speed by a fifth.

### Cancelling

"Cancel" is there in "Waiting", "Running" and "Asking again". It needs no token.

- **Nothing kept** (the last `written` is 0 or unknown): it cancels at once.
- **Part of the file kept**: it opens the [dialog](#removing-and-starting-again). This is also the case of "Waiting" after "Start again", where the first partial file is still there: confirming deletes it too.

Then:

1. The page sends `cancel` to the worker, hides "Cancel" and the progress, and moves the focus to the entry. The text stays until the worker ends. Meanwhile, the page ignores every message of the worker except its last.
2. The worker ends the wait, the request or the transfer, as for `stop`. Closing the request stops the bot, or withdraws the request if the bot hasn't offered the file.
3. Still under the lock, the worker closes the data file, then deletes the data, the partial record and the mark, in that order. It answers `cancelled`, and the page shows "Cancelled".

The download continues while the dialog is open:

| During the confirmation | The dialog | If the user confirms |
| --- | --- | --- |
| It is cut and will resume, asks again or runs again | Stays | Cancelled from whatever state it is in, also "Will resume" |
| It completes | Closes by itself. The entry shows "Complete" | |
| It ends in any other way: failed, interrupted, not continued, another file | Closes by itself. The entry shows why, and keeps the partial file with "Remove from browser" | |

Races:

- **The file becomes complete before the worker reads `cancel`**: it stays, and the entry shows "Complete". The worker never deletes for `cancel` a file that has its exact size, even if its record could not be written: that one is "Interrupted", as without `cancel`.
- **The worker had ended in another way when `cancel` was sent**: `cancel` changes nothing. The entry shows how the download ended, with "Remove from browser" if something is kept.
- **The deletion fails**: the entry is "Interrupted", with the reason "The browser could not remove this file. Another tab may be using it. Try again." "Remove from browser" tries again. If only the record or the mark is left, the next opening deletes it. A download without a record has nothing to show, so a deletion that fails there still ends as "Cancelled".
- **The page closes before the deletion**: the partial file is listed as "Interrupted" the next time.

Only the tab that downloads can cancel. Another tab shows "In another tab", then "Gone" once the lock is free. That is why the worker deletes before it frees the lock: a separate removal would have to wait behind the other tab.

Ignore the second click of a double click (`event.detail > 1`) on every button that the page makes, and on the confirm button of the dialog. "Cancel" and "Dismiss" take the same place one after the other, and "Cancelled" would vanish before it is read.

### Removing and starting again

One dialog serves five cases. Its title, text and second button change:

| Case | Title | Text | Buttons |
| --- | --- | --- | --- |
| Complete file | "Remove this file from the browser?" | Below | Keep, Remove |
| Partial file | "Remove this incomplete download?" | "{name} is incomplete. The {stored} kept in this browser will be deleted. This cannot be undone." | Keep, Remove |
| [Cancel](#cancelling) | "Cancel this download?" | "{name} is incomplete. The part kept in this browser will be deleted. This cannot be undone. To keep it, close this page instead. That stops every download of this page. You can resume them later, if the bots can continue a file." | Keep, Cancel download |
| Start again, after "Not continued" | "Start this download again?" | "{name} will be downloaded from the beginning. The {stored} kept in this browser will be deleted when the bot sends the file. This cannot be undone." | Keep, Start again |
| Start again, after "Another file" | "Download the new file instead?" | "The file that the bot now offers will be downloaded from the beginning. The {stored} of {name} kept in this browser will be deleted when the bot sends it. This cannot be undone." | Keep, Start again |

For a complete file, the dialog says: "{name} will be deleted from the browser. This cannot be undone. If you saved it, first check that the browser has finished, and that the file on your disk has {n} bytes."

To cancel, the text gives no size: it would grow while the dialog is open. If the partial file is marked "Another file", leave out everything from "To keep it", as it can't be resumed.

"Keep" has the focus. Escape does the same. If the browser can't delete the file, the entry stays with "The browser could not remove this file. Another tab may be using it. Try again."

"Start again" asks the bot for whatever file the pack has now, from the beginning: no `Range`, no `name`, no `size`. The texts are those of "Checking", "Waiting" and "Running". The partial file is discarded only once the daemon has answered `200` and the exact size fits, in this order:

1. Cut the data to 0 bytes, and flush.
2. Write the partial record with the name and the size of the answer, and flush. The entry takes them too.
3. Delete `<identifier>.other` if it is there.
4. Write the bytes.

From then on it is a download like any other, which can be resumed. If anything fails before step 1, the partial file is intact. The entry shows the reason, then what it showed before: the text and buttons of "Another file" if that mark is there, otherwise "Interrupted".

Use `<dialog>` with `showModal()`, not `confirm()`: `confirm()` blocks the script, and the daemon cuts a transfer that nobody reads for 120 seconds.

### Failures

A failed attempt ends in one of two states, whatever its cause:

- **Failed**, if the browser has no partial file of this download. The text is the one of the tables.
- **Interrupted**, if it has one. The text is the one of the tables, then `{kept}`. Example: "The bot is not on the network. Try again later, or choose another bot. 1.4 GB of 2.1 GB are kept in this browser. "Resume" continues the download."

The one exception is a partial file marked "Another file": the reason is followed by the text of that state, not by `{kept}`.

Before the reason, write "Stopped after 5 attempts without progress." or "Stopped after 50 attempts." when the automatic attempts are used up. Causes marked "yes" under "Again" let the [automatic attempts](#automatic-attempts) go on.

Before the file starts, or starts again:

| Cause | Text | Again |
| --- | --- | --- |
| Not enough room, announced size | "Not enough room in the browser. This file needs about {size}, and the browser reports about {free} left. Nothing was asked of the bot. Remove stored files from the browser, or free some space on this disk." | no |
| Not enough room, to resume | "Not enough room in the browser. The rest of this file needs {missing}, and the browser reports about {free} left. Nothing was asked of the bot. Remove stored files from the browser, or free some space on this disk." | no |
| No token in this tab | "Resuming needs the token. Enter it, then try again." Nothing is sent | no |
| `400` `invalid_pack` | "The daemon cannot read this request. Search again and retry." | no |
| `401` | "The daemon no longer accepts this token. Enter it again, then try again." | no |
| `404` `unknown_pack` | "This pack is no longer in the index. Search again." | no |
| `409` `bot_busy` | "This bot is busy. Each bot sends one file at a time, and it can take 2 minutes before the daemon sees that a download was cut. Try again in a few minutes." | yes |
| `502` `bot_offline` | "The bot is not on the network. Try again later, or choose another bot." | yes |
| `502` `no_such_pack` | "The bot says that this pack does not exist. Its list may have changed." | no |
| `502` `bot_queued` | "The bot has no free place and put the request in its queue. The daemon cannot wait there, so it left the queue. Try again later." | yes |
| `502` `bot_refused` | "The request was refused. Try again later, or choose another bot." | yes |
| `502` `offer_refused` | "The bot offered the file in a way that the daemon does not support. Choose another bot." | no |
| `502` `address_refused` | "The bot gave a private address, and the daemon does not connect to those. Choose another bot." | no |
| `502` `transfer_failed` | "The daemon could not get the file from the bot. Wait 30 seconds and try again, or choose another bot." | yes |
| `503` `network_down` | "The daemon is not connected to this network. Try again in a few minutes." | yes |
| `503` `too_many_downloads` | "The daemon already runs {max} downloads, its limit. Wait until one ends." | yes |
| `503` `unavailable` | "The index is too busy to answer. Try again." | yes |
| `504` `bot_silent` | "The bot did not offer the file within 60 seconds. Wait 30 seconds and try again, or choose another bot." | yes |
| `502` `not_resumed`: the bot does not continue the file, no agreement or from another position | The state "Not continued" | no |
| `409` `other_file`: the pack offers a file with another name or another exact size | The state "Another file" | no |
| `502`, `503`, `504` with an unknown code or without JSON | "The daemon could not start the download. Try again. If it continues, check the logs of the daemon." A reverse proxy answers this while the daemon restarts | yes |
| `500`, any other status | "The daemon could not start the download. Try again. If it continues, check the logs of the daemon." | no |
| No answer, or none in 180 seconds | "Cannot reach the daemon, or it stopped before answering. Check your connection and try again." | yes |
| `200` or `206` without a valid `Content-Length`, or with a `Content-Encoding` | "The size of the file is missing, so this page could not tell if it is complete. If the daemon is behind a proxy, turn off its compression for downloads." | no |

`206` must have a `Content-Range` that starts at the position asked and ends with the size of the record, and `200` is right only from position 0. The `Content-Length` must be the size of the record minus the position. Otherwise nothing is written, and the text is: "The answer is not the rest of this file. If the daemon is behind a proxy, make it pass the Range header on." It isn't tried again. Before a download has a record, a `206` shows the text of "any other status".

The page never sends a position equal to the size, so `416` `invalid_range` would be a mistake of the page: it falls under "any other status".

Once the daemon answers with the file:

| Cause | Text | Again |
| --- | --- | --- |
| Not enough room, exact size | "Not enough room in the browser. This file has {size}, and the browser reports about {free} left. The download was stopped. Remove stored files from the browser, or free some space on this disk." | no |
| Storage full while writing | "The browser storage is full. Remove stored files from the browser, or free some space on this disk." | no |
| Other write error | "The browser could not write the file." | no |
| Connection cut, another number of bytes than announced, or no byte for 180 seconds | "The connection closed before the end of the file. This page cannot know why: it can be the bot, the daemon or your connection. The logs of the daemon may say more." | yes |

When the JSON has a `message`, show it under the text as "Received from IRC: "{message}"", through `clean`, in a `bdi`, with `textContent`. It can come from the bot or from the IRC server, so don't attribute it to the bot. Ignore a `message` that isn't a string, and a `max` that isn't a number: then write "The daemon already runs as many downloads as it can."

Two failures of the page itself use texts of the tables. A worker that stops with an error shows "Cannot reach the daemon". A "Resume" or "Start again" that cannot read the stored files shows "The browser could not write the file."

A `401` also does what it does for a search: token removed, results removed, token view. The text above is in the entry, which stays visible.

## Behaviour

### Automatic attempts

They start when a transfer is cut after the file started, in a page that is still open. The first request of a download, and one that the user makes with "Resume" or "Start again", are not repeated if they fail before the file starts: the user is there and sees why.

| Attempt | 1 | 2 | 3 | 4 | 5 |
| --- | --- | --- | --- | --- | --- |
| Wait before it | 35 s | 1 min | 2 min | 4 min | 5 min |

- The wait starts when the page sees the cut, or the failure of the attempt before. All are longer than the 30 seconds for which the daemon reserves a bot after a withdrawn request. Together they last over 12 minutes, which leaves time for a daemon that restarts and logs in again.
- The daemon sees at once that the browser closed the connection. A connection lost without a close, because the network is gone or the computer sleeps, can keep the bot busy for up to 120 seconds. Attempts 1 and 2 can end with `bot_busy` for that reason. Attempt 3 comes after more than 3 minutes. They are not made longer: when the bot made the cut, it is free at once.
- **Progress**: an attempt made progress if, when it ends, the file is larger than it has ever been since the worker started, by at least one byte. The size on opening the file, before going back, is the first value to beat. So bytes received a second time are no progress. When "Start again" discards the partial file, the count of bytes to beat goes back to 0.
- An attempt with progress resets the count, and the next wait is 35 seconds again. An attempt without progress counts as failed, whether it started a transfer or not. This suits a bot that closes abruptly and loses the last megabytes each time: each attempt brings the end closer.
- **It always ends**: there are at most 50 attempts in all after a cut, with or without progress, and only the user starts new ones, with "Resume". Without that limit, a bot that gives one byte at a time would be asked for ever.
- A hidden tab can have slow timers, and a phone or a sleeping computer can stop them. An attempt is then late, never early, and late ones don't add up: each wait starts after the attempt before has ended. If a running transfer is frozen, the daemon cuts it after 120 seconds. The page sees the cut when it wakes up, and the attempts start from there. The timer is in the worker, which browsers should slow down less than the page: this is not verified.
- A cause marked "no" ends the attempts at once.
- Each attempt uses the token that the tab has at that moment. Without one, the attempts end with "Resuming needs the token." So "Forget token" during a wait changes nothing if a token is entered before the next attempt.
- "Stop trying" ends the wait and leaves the entry "Interrupted". "Resume" then asks at once, so there is no "Resume now" button. Only "Download" on a [matching result](#download) ends a wait early.
- After a wait, the attempt goes through the room check without showing "Checking", then shows "Asking again".

### Resuming

- The bytes already there are never replaced by those of another file. The worker sends the name and the exact size of the partial record, and the daemon compares them with the offer: `other_file` if one differs. Two files with the same name and the same size can't be told apart: checksums are out of scope.
- Only bytes known to be written count. The worker flushes at least every 4 MiB, and when a transfer is cut. After a crash, the size of a file can count bytes that were never written, but only after the last flush. So the first request after "Resume" goes back 8 MiB from the end of the file, or to its beginning. An automatic attempt follows a flush that succeeded, and goes back by nothing. If that flush fails, it is "Other write error" and there is no attempt.
- Once the daemon agrees to the position, and not before, the worker cuts the file to that position, then writes after it. The size of the file is then always the number of its good bytes, give or take the last flush.
- From position 0, there is no `Range`, but `name` and `size` are still sent and checked. The answer is then `200`.
- The position is always under the exact size. If a cut leaves a file that has its exact size, after a flush, the worker completes it without asking.

### Room

- The first check runs before the bot is asked. It compares the announced size with `quota - usage`, from `navigator.storage.estimate()`, minus what the running downloads of this tab still have to write. The second compares the exact size with `quota - usage`.
- To resume, there is one check, before asking: only the missing bytes, which are the exact size minus the size of the partial file, against the same room as the first check. To start again, the size is not known before the answer, so there is only the second check: the new exact size minus the bytes that will be deleted. "Will resume" and "Asking again" count as running downloads: their missing bytes are reserved.
- A partial file keeps its room, also when the storage is full. The user decides what to remove.
- The estimate is no proof of room: recent Chrome may report a quota of the usage plus 10 GiB instead of the real room, and other tabs may use the same room. A download can still end with "Storage full", and a file above 10 GiB can be refused although it would fit.
- Skip the first check for a size of 0, which means unknown. Skip both when `estimate()` fails: the write will tell.
- On the first "Download" of a page, call `navigator.storage.persist()` without waiting for the answer. Firefox asks the user a question, and raises its limit of at most 10 GiB per site if they accept. The text "the browser may delete its copy" stays in every case. Safari, for one, deletes it after 7 days of use without the user touching the page.

### Complete or not

- Each download has a random identifier, never a name from a bot, so two downloads can't overwrite each other. All its files are named after it, in the `xdcc-downloads` directory of the storage, because other programs may share the origin over time.

  | File | Content |
  | --- | --- |
  | `<identifier>.data` | The bytes of the file |
  | `<identifier>.part` | The partial record |
  | `<identifier>.done` | The record of a complete file |
  | `<identifier>.other` | Empty: the partial file must not be resumed |

- Both records hold the name, exact size, network, bot, pack number and time of the start, in the format of #10. They can also hold `announced`, the file name of the result that started the download, which "Start again" keeps. Neither holds the token. Two files, because a crash while rewriting a single one could lose a finished download.
- Version 0.4.0 stored the data in `<identifier>` and the record of a complete file in `<identifier>.json`. Such a complete file is still listed, saved and removed, and nothing is renamed. The cleanup of a 0.4.0 page doesn't look at the new names, so an old tab can't delete them. After a downgrade, the new files are invisible to 0.4.0.
- The worker writes the partial record when the daemon first answers with the file, then flushes and closes it, before the first byte of data.
- `<identifier>.other` is created on `other_file`. A file of its own, so that the partial record is not rewritten. If it can't be created, the entry shows "Another file" all the same, until the page closes.
- A download commits in this order:
  1. The response ends, and the data file has the exact size of the partial record. A file that has it is complete even if the connection was cut.
  2. The worker flushes, then closes the data file.
  3. The worker writes, flushes and closes the record of the complete file.
  4. The worker deletes the partial record and the mark.
  5. The worker releases the lock.

  If closing the file or writing the record fails, the worker removes `<identifier>.done` and keeps the data and the partial record: the download is interrupted.
- **A file without a valid record, or with another size than its record says, is never offered for saving.**
- The worker alone reads the records and deletes, under the lock of the download. On opening, only files named like `crypto.randomUUID()`, alone or with one of the extensions above, are looked at: any other file is left alone. If reading a file fails for another reason than its absence, leave the download alone. Otherwise, the first row that matches applies:

  | Found | Result |
  | --- | --- |
  | Valid `.done`, `.data` of its size | "Complete". Delete `.part` and `.other` |
  | Valid `.part`, `.data` not larger than its size | "Another file" with `.other`, "Interrupted" without |
  | Valid `<identifier>.json`, `<identifier>` of its size | "Complete". This is what version 0.4.0 stored |
  | Anything else | Deleted. The note says so if there was data. This is the case of the partial files of version 0.4.0: without a name and a size, nothing can tell that the rest is of the same file |

### Several tabs

- A download holds an exclusive Web Lock named after its identifier, from before its file exists until it is complete, failed, interrupted or cancelled, also while it waits for the next attempt. The browser frees it when the tab closes or crashes.
- On opening, for a file without a record, the page shows "In another tab" if the lock is held and there is a partial record, and nothing if there is none. It queues for the lock in both cases: right after a reload, the old worker may still hold it. With the lock, it reads the files again and applies the table above.
- "Resume", "Start again" and the removal of a partial file ask for the lock with `ifAvailable`. If another tab has it, nothing is written or deleted, the entry shows "In another tab", and the worker queues as on opening. It doesn't resume by itself when the lock comes: it shows what it finds. The removal of a complete file that another tab holds shows "The browser could not remove this file. Another tab may be using it. Try again."
- With the lock, they read the files again before anything else, as another tab may have changed them. A file that is now complete is shown as "Complete", and is neither resumed nor deleted. One that is absent is "Gone". Otherwise the position comes from the size just read.
- The removal deletes under the lock, the data first, then the records and the mark. The page can't see that another tab is saving the file: the text of the dialog covers that.

### While downloads run

- Downloads are independent of the one running search request: a new search, "Show more" or "Forget token" doesn't cancel them, and they don't use its 15 second limit.
- Keep the `beforeunload` warning, although the partial file now stays. Leaving still stops the download, which doesn't resume by itself on the next visit, and some bots can't continue a file. The page doesn't know that before trying. Listen to it only in "Checking", "Waiting", "Running", "Will resume" and "Asking again". The browser writes the text. Safari on iOS has no such warning, which is why "Keep this page open" is written in the state.
- The worker waits for each write before the next read, so it reads only as fast as the storage writes.
- "Forget token" shows "Token forgotten in this tab. Running downloads continue, but cannot resume without a token. Files, complete or not, stay in this browser until you remove them." when there are entries, and its usual text otherwise.
- Ignore the second click of a double click, as [for "Cancel"](#cancelling).

### Saving

Use one mechanism for every browser: a `blob:` address of the stored file and `<a download>`.

| Option | Why |
| --- | --- |
| `<a download>` on `blob:` | Chosen. Works in the three browsers. The browser reads the file from its storage, so the page doesn't load it. The page never learns if the save succeeded, was refused or was cancelled |
| `showSaveFilePicker()` | The page would know when the copy is written. But Firefox and Safari don't have it, so it would be a second path with other texts. Worth a story if people remove files too early |

Rules, because the file is hostile and a `blob:` address belongs to the origin of the page:

- Give the blob the type `application/octet-stream`, whatever the name: `file.slice(0, file.size, "application/octet-stream")`. Never let the browser guess it.
- "Save to disk" is a button. The script makes the link, clicks it and never puts it in the page, so nobody can open it in a tab.
- Never use the address in `window.open`, a frame, an image or a visible link.
- The name is `filename*` of `Content-Disposition`, which the daemon has made safe, unchanged. If it can't be read, use `pack-{number}`. Display it through `clean`, but don't save the cleaned one. The browser may still change it, for example to avoid replacing a file.
- Keep the address until the file is removed or the page closes. Revoking it earlier could break a running save.

## Focus and announcements

- "Download" keeps the focus and becomes "Show in Downloads". That one moves the focus to the entry.
- "Downloads (n)" moves the focus to the "Downloads" heading. So do "Dismiss" and a confirmed removal. "Keep" gives the focus back to the button that opened the dialog. A confirmed "Start again" moves it to the entry, and so does a cancel, with or without the dialog.
- Nothing else moves the focus. A download that ends, or a list that loads, never does. The one exception is the `401`, as for a search.
- If the focused button disappears because the state changed, move the focus to the entry.
- When the dialog closes, by itself or by "Keep", the button that opened it may be gone. For the dialog of a cancel, if the focus is then on the body or still inside the dialog, move it to the entry. Not otherwise: after a `401` it is in the token input.
- At each change of state, write "{name}: {text}" in `downloads-status`, with the message from IRC if there is one. It is the only live region: the `.state` texts are not, or everything would be said twice.
- The progress is never announced, and its line is no live region. A screen reader can read it at any time.
- "Complete", "Cancelled" and each failure are announced once, when they happen. An open dialog makes the rest of the page inert, so a screen reader would miss them. While a dialog is open, hold the last announcement of each download, and write them together in `downloads-status` once it has closed, separated by a space.
- Automatic attempts would talk too much. Announce the first "Will resume", then "Running" once, then only the state where they stop or "Complete", also after later cuts. A "Download" that ends a wait also announces "Asking again". The text of the entry still changes each time.
- Buttons repeat in the lists, so each has an `aria-label` that starts with its visible text: "Download {name}", "Save to disk {name}", "Resume {name}", "Cancel {name}". Update both together.
- Tab order is the order of the page: header, view, entries. Everything works with Tab, Enter, Space, and Escape in the dialog.

## Visual design

No new token.

- **Header**: `.brand` gets `margin-right: auto`, so both buttons stay on the right and wrap together on a phone.
- **Notice**: `1px solid var(--border)`, `--radius`, `--space-4` of padding, `--text` on `--bg`. It is information, not an error.
- **State**: `0.875rem`, `--text`, or `--error` for "Failed", "Gone", "Not continued", "Another file", and "Interrupted" with a reason. "Interrupted" without a reason, "Will resume" and "Cancelled" are no errors. `--space-2` above and below. The message from IRC is `--muted`.
- **Progress**: `0.875rem`, `--text`, `--space-2` below, `font-variant-numeric: tabular-nums` so the line moves less. It wraps if needed. "No data arriving" keeps the same colour: it is no failure yet.
- **Buttons**: the existing plain style. "Search" stays the only filled button. Buttons of an entry are in a `.field`, so they wrap.
- **Dialog**: `--bg`, `--text`, `1px solid var(--border)`, `--radius`, `--space-4` of padding, `max-width: min(32rem, calc(100% - 2rem))`. Long names wrap. It scrolls inside when the screen is small.
- **`.unseen`**: hidden from the eye, read by screen readers: `position: absolute; width: 1px; height: 1px; overflow: hidden; clip-path: inset(50%); white-space: nowrap`.

There is still no breakpoint. At 320px wide, buttons take several lines and nothing scrolls sideways.

## Room for the next story

- **#13**: waiting in the queue of a bot is another state between "Waiting" and "Running". `bot_queued` then no longer ends an attempt.

## Browser support

From the MDN [browser-compat-data](https://github.com/mdn/browser-compat-data) (files `FileSystemFileHandle`, `StorageManager`, `Window`, `LockManager`, `HTMLDialogElement`, `Performance` in `api/`, `a` in `html/elements/`, `font-variant-numeric` in `css/properties/`), read on 1 and 2 January 2027. First version with each:

| Function | Chrome | Firefox | Safari |
| --- | --- | --- | --- |
| `navigator.storage.getDirectory` | 86 | 111 | 15.2 |
| `createSyncAccessHandle` (worker only) | 102 | 111 | 15.2 |
| `navigator.storage.estimate` | 61 | 57 | 17 |
| `navigator.locks.request` | 69 | 96 | 15.4 |
| `<a download>` | 14 | 20 | 10.1, iOS 13 |
| `showSaveFilePicker` | 86 | no | no |
| `beforeunload` | 1 | 1 | 3, not on iOS |
| `<dialog>`: `showModal`, `close`, `close` event | 37 | 98 | 15.4 |
| `performance.now` | 24 | 15 | 8 |
| `font-variant-numeric` | 52 | 34 | 9.1 |

So Safari before 15.4 gets the "Missing storage functions" notice. Safari before 17 has no `estimate()`, so the page can't check the room there.

Progress and cancelling use no function that the page doesn't already need, except the last two rows. `Intl.DurationFormat` would write the time left, but Firefox only has it from 136, and the four texts above don't need it.

Also known, from MDN and the WebKit bug tracker:

- `createSyncAccessHandle()` writes in place, is reported free of WebKit bugs 337393 and [302733](https://bugs.webkit.org/show_bug.cgi?id=302733), and locks its file.
- The storage fails in the private windows of Firefox and Safari. Catch any rejection, and show the "Storage refused" notice.

Checked in Chromium only, not in Firefox or Safari:

1. `<a download>` on `blob:` works under the content security policy without a `blob:` exception, and the saved name keeps its extension with the type `application/octet-stream`.
2. `usage` counts the bytes of a file that is still being written, and a full storage fails with `QuotaExceededError`.

Not verified:

1. Saving a stored file of several GB with `<a download>` keeps the memory low in Firefox and Safari. In Chromium, 1 GiB did.
2. What a phone does to the download when the page is in the background.
3. That a screen reader says the announcements held during a dialog, once it has closed.

## Acceptance checks

1. "Download" makes the browser storage grow before the file is complete, then shows "Complete" with the exact size.
2. The saved file has the bytes sent by the fake bot and the name of the offer, for an `.html`, an `.exe` and a name with accents.
3. An `.html` file with a script, saved from the page, opens nothing and runs nothing.
4. "Remove from browser", confirmed, leaves no file and no record in the storage. "Keep" and Escape change nothing.
5. With a small `quota`, "Download" shows the message and no request reaches `/api/download`.
6. With a good announced size but a larger exact one, the download stops with the exact message.
7. A response cut before its end never shows "Complete" and never offers "Save to disk", also after a reload.
8. Each failure of the tables shows its exact text, alone without a partial file, and followed by `{kept}` with one. A `message` with markup or `U+202E` appears as text, cleaned.
9. `beforeunload` is prevented while a download checks, waits, runs, asks again or is about to resume, and not before or after.
10. Without a secure context, the notice shows before the token is entered, and searching works. The same for missing functions and for a `getDirectory()` that fails.
11. After a reload, a complete file can be saved and removed, also one that version 0.4.0 stored, in `<identifier>` and `<identifier>.json`. Data without a record, as 0.4.0 left it after a cut, is gone and the note says so. The cleanup of 0.4.0 leaves the new files alone.
12. Opening a second tab during a download doesn't break it. The second tab shows "In another tab" without a button, then "Complete" when the first has finished, or "Interrupted" when it is closed.
13. "Forget token" and a `401` during a download leave it running, and the "Downloads" section visible. The token is in no stored file, record or address.
14. A new search during a download doesn't stop it.
15. With the keyboard only, one can download, reach the entry, save, remove and dismiss. The focus is always visible and never lost.
16. Each change of state is written once in `downloads-status`, except the repeated ones of automatic attempts.
17. With a name of 400 characters, entries, notice and dialog cause no sideways scrolling at 320px wide, in light and dark.
18. The console shows no content security policy violation during a save.
19. A transfer cut in the middle shows "Will resume", then continues without a click from the number of bytes stored. The saved file is identical to the one of the fake bot.
20. With a daemon that stays away, there are 5 attempts, none before its wait of the table, then "Stopped after 5 attempts without progress." and no other request. "Resume" works once it is back.
21. Each cause marked "no" ends the attempts at once. "Stop trying" too, and no request follows.
22. After a page closed during a download, the entry is "Interrupted" with the stored and total sizes, and no request is sent. "Resume" completes the file, identical to the one of the bot, also when its last 8 MiB were overwritten with zeros.
23. With a bot that does not continue, the entry shows "Not continued" and the partial file has the same bytes as before. "Keep" changes nothing. "Start again", confirmed, completes the file. If the bot is offline at that moment, the partial file is still there.
24. With a pack that offers another name, or the same name and another size, the entry shows "Another file" without "Resume", also after a reload, and the partial file has the same bytes as before. "Start again", confirmed, gives the new file complete and nothing of the old one. If the bot is offline or the new file doesn't fit, the partial file is intact and there is still no "Resume".
25. With a `quota` that has room for the missing bytes but not for the whole file, "Resume" works. With less, it shows the message and nothing is asked.
26. Two tabs that show the same "Interrupted" entry: "Resume" in both gives one request, and "In another tab" in the second. "Remove", confirmed in the second, deletes nothing.
27. "Remove from browser" on a partial file, confirmed, leaves no `.data`, `.part` or `.other`.
28. After "Forget token" during a wait, no request is sent without a token, and the partial file stays.
29. "Download" on a new result of an interrupted pack with the same file name resumes it, and leaves one entry.
30. A bot that loses the last bytes at each cut, but always sends new ones, completes the file after more than 5 attempts. A bot that sends again only what the page had gets 5. With one new byte each time, the page stops after 50.
31. A `206` from another position, or a `200` when a position above 0 was asked, writes nothing and is not tried again.
32. An attempt whose timer is late happens once, and the next wait starts from its end.
33. A running download shows its percentage at once, its speed from 3 seconds and its time left from 10, in the formats of [Progress](#progress). At a steady 1 MB/s, the line says "1 MB/s".
34. When the bot goes silent, the speed and the time left are gone after 5 seconds, and "no data arriving" shows after 10. They come back with the bytes.
35. A download resumed by itself at 60% starts at 60%, and its first speed doesn't count the bytes already there. After "Resume", it starts at most 8 MiB lower.
36. "Cancel" in "Waiting", with nothing kept, opens no dialog, closes the request and shows "Cancelled". The fake bot gets the withdrawal.
37. "Cancel" in "Running", confirmed, closes the connection of the fake bot and leaves no `.data`, `.part` or `.other`. The same in "Asking again". After a reload, no entry is left. "Keep" and Escape change nothing, and the download continues.
38. A file that completes while the dialog is open closes it, is "Complete" and can be saved. So is one that completes between the confirmation and the worker. A failure while the dialog is open closes it and keeps the partial file.
39. A cut while the dialog is open leaves it open. Confirming then cancels, and no other request follows.
40. After "Cancel", in every case above, the focus is on the entry. When the dialog closes by itself too.
41. "Download" after "Cancelled" starts from 0 and replaces the entry. "Dismiss" removes it. A double click on "Cancel" leaves "Cancelled" on the page.
42. While a file downloads, `downloads-status` doesn't change. It gets "Complete", a failure or "Cancelled" once, also when that happened behind a dialog.
43. With two tabs, "Cancel" in the first turns "In another tab" into "Gone" in the second.
44. Three downloads in different states each show their own text and progress. Cancelling one doesn't touch the others. At 320px wide, nothing scrolls sideways.

These run in Chromium. Checks 20, 21, 30, 32, 33 and 34 need a controlled clock. Try checks 2, 3, 7, 11, 22, 33 and 37 by hand in Firefox and Safari, and 15, 16, 19, 40 and 42 with a screen reader.

## Affected surfaces

#12 changed `page.js`, `download.js` and the browser tests. `index.html` and `page.css` needed nothing new.

#11 changed `page.js` (entries, dialog, announcements), `download.js` (`cancel`, the rate of its reports), `page.css` (`.progress`), the browser tests and their harness. `index.html` and the daemon needed nothing.

### Daemon API

The page asks with `cache: "no-store"`, so that the HTTP cache of the browser neither serves nor keeps a part of a file. To resume, it sends `GET /api/download` with `Range: bytes=N-` and two query parameters: `name`, the `filename*` of the `Content-Disposition` of the first answer, and `size`, the exact size. The whole answer, with the agreement of the bot, must come within the 180 seconds that the page waits.

| Request or case | Answer |
| --- | --- |
| No `Range`, or `bytes=0-` | `200`, the whole file. `name` and `size`, if sent, are checked |
| `Range` without `name` and `size`, or of another form | `Range` ignored: `200`, the whole file |
| Only one of `name` and `size`, one of them empty or malformed, or a `size` of 0 | `400` `invalid_pack` |
| `N` above `size` | `400` `invalid_pack` |
| `N` equal to `size` | `416` `invalid_range` with `Content-Range: bytes */size`. Nothing is asked of the bot |
| The offer has another name or size | `409` `other_file`. The bot is not asked to resume, and the daemon does not connect to it |
| The bot does not agree | `502` `not_resumed` |
| The bot agrees | `206` with `Content-Range: bytes N-(size-1)/size` and a `Content-Length` of `size - N` |

## Open questions

None blocks the work. The defaults above apply unless the product manager prefers otherwise:

1. **Does "Forget token" stop the running downloads?** Default: no, and the page says so. "Cancel" works without a token, for the user who wants to stop them.
2. **Does "Forget token" remove the stored files, complete or not?** Default: no, and the page says so. On a borrowed computer, the user has to remove them.
3. **Refuse a file when the browser reports too little room, although the report can be wrong above 10 GiB?** Default: yes, as the story asks. A "Try anyway" button would be the alternative.
4. **Is it enough that the browser, not the page, tells when a save is done?** Default: yes.
5. **Do partial files expire?** Default: no. They stay listed until the user removes them, or the browser clears its storage.
6. **Should an interrupted download resume by itself when the page opens again?** Default: no, the story says that the user can resume it.
