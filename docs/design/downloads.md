# Downloads

Design of the downloads in the web UI, for issue #10. It adds to the [search page](search-page.md): its tokens, its names and its rules apply here and are not repeated. Progress and cancel (#11) and resume (#12) are not designed, only [given a place](#room-for-the-next-stories).

**Job:** when I have found a pack, I want to get its file on my disk from the same page, so I don't need another program.

## Decisions

| Subject | Decision | Why |
| --- | --- | --- |
| Place | A "Downloads" section at the end of the page, outside the token and search views | Starting a download moves nothing under the pointer, and a stored file can be saved without a token |
| Result | One button. It starts the download, then leads to it | The result can be far from the section |
| Saving | `<a download>` on a `blob:` address, in every browser | See [Saving](#saving) |
| Removing | Always the user's choice, with a confirmation | The page can't know that the copy on the disk is complete |
| Failed download | Its partial file is deleted at once, the reason stays until dismissed | Without resume, a partial file is useless |
| Partial file of a closed page | Deleted when the page opens again, and the page says so | Same, and it must not use room unseen |
| Forgotten or refused token | Running downloads continue, stored files stay | The daemon checks the token when a download starts. Losing hours of transfer needs a clearer request |
| Writing | `createSyncAccessHandle()` in a worker, `download.js`, not `createWritable()` | Bytes land in the file as they arrive, which #12 needs, and Safari 15.2 has it. `createWritable()` only commits on `close()`, Safari has it from 26, and [WebKit bug 337393](https://bugs.webkit.org/show_bug.cgi?id=337393) leaves a second copy that is never deleted |

## Worker

There is one worker per download. It checks the room, calls `fetch`, writes the file and its record, and deletes both on failure. The page only does the UI. The page sends the token with `postMessage`, and the worker uses it only in the `Authorization` header.

`new Worker()` is a trusted types sink. The page creates one policy, `download`, whose `createScriptURL` ignores its input and returns `"download.js"`. A browser without `trustedTypes` gets the plain string. The [content security policy](search-page.md#security) allows no other policy.

## Flow

1. The page opens, lists the files stored in the browser, and deletes the abandoned partial files. If it can't download, it says why and shows no "Download" button.
2. The user chooses "Download" on a result. An entry appears in "Downloads".
3. The page checks the room with the announced size. If it is too small, the download fails there: nothing is asked of the bot.
4. The page asks the daemon, and waits for the bot.
5. The answer arrives. The page checks the room again with the exact size, then writes the bytes as they come.
6. The file is complete. The user chooses "Save to disk", and the browser shows its own progress or question.
7. The user checks the file on the disk, then chooses "Remove from browser" and confirms.

Steps 3 to 5 can end in a [failure](#failures). "Download" on the result then starts again from step 3.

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

A result gets this after its `dl`, and an entry the same with its own buttons:

```html
<p class="state">Complete. Save it to keep it: ...</p>
<p class="answer">Received from IRC: "<bdi>All slots busy</bdi>"</p>
<div class="field"><button type="button">...</button></div>
```

In a result, the button comes before the state, so it doesn't move when the text changes. In an entry, the buttons come last.

- **Entries**: the newest first. Each is a `li` with `tabindex="-1"`, the name and a `dl` built like those of a result, without "Last seen".
- **Name**: the announced one until the answer arrives, then the one of the answer.
- **Size**: as in a result until the answer arrives, then the exact one without "about", followed by the bytes: "45 MB (47,185,920 bytes)", or "0.5 KB (512 bytes)". An exact size of 0 shows "0 KB".
- **Result**: its state repeats the text of its entry for as long as the result is on the page. Results of a new search start without state.
- **"Downloads (n)"**: shown in both views while there are entries. `n` counts them all.

## States and copy

`{name}` is always passed through `clean`, for display and in `aria-label`.

### Page

| State | What the user sees |
| --- | --- |
| Nothing stored | No "Downloads" section, no button in the header |
| Stored files | The section, one "Complete" entry per file, in both views |
| Abandoned partial files deleted | Section with the note "Incomplete downloads from an earlier visit were deleted." |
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
| Waiting | "Asking the bot for the file. The answer can take 2 minutes. Keep this page open." | Show in Downloads | None |
| Running | "Downloading. Keep this page open: closing it stops the download, and the partial file is lost." | Show in Downloads | None |
| Complete | "Complete. Save it to keep it: the browser may delete its copy. Saving needs the same room again on your disk." | Show in Downloads | Save to disk, Remove from browser |
| Asked to save | "The browser was asked to save this file. This page cannot see when it is done: look at the downloads of the browser, and keep this page open until then." | Show in Downloads | Save to disk, Remove from browser |
| Failed | See [Failures](#failures) | Download | Dismiss |
| Gone | "This file is no longer in the browser storage. Another tab or the browser may have removed it." | Download | Dismiss |
| Removed or dismissed | None | Download | No entry |

"Asked to save" is never written as "Saved". It lasts until the page closes: a stored file opens as "Complete".

The page finds a file "Gone" when the user saves or removes it. Another tab's files appear after a reload: the list isn't kept in step between tabs.

Choosing "Download" for a pack whose entry has failed or is gone replaces that entry. For a complete one it starts another download, with its own file: the pack may have changed.

### Removing

The dialog says: "{name} will be deleted from the browser. This cannot be undone. If you saved it, first check that the browser has finished, and that the file on your disk has {n} bytes."

"Keep" has the focus. Escape does the same. If the browser can't delete the file, the entry stays with "The browser could not remove this file. Another tab may be using it. Try again."

Use `<dialog>` with `showModal()`, not `confirm()`: `confirm()` blocks the script, and the daemon cuts a transfer that nobody reads for 120 seconds.

### Failures

Before the file starts:

| Cause | Text |
| --- | --- |
| Not enough room, announced size | "Not enough room in the browser. This file needs about {size}, and the browser reports about {free} left. Nothing was asked of the bot. Remove stored files from the browser, or free some space on this disk." |
| `400` `invalid_pack` | "The daemon cannot read this request. Search again and retry." |
| `401` | "The daemon no longer accepts this token. Enter it again, then start the download again." |
| `404` `unknown_pack` | "This pack is no longer in the index. Search again." |
| `409` `bot_busy` | "This bot is busy with another download, or a request to it was given up less than 30 seconds ago. Each bot sends one file at a time. Try again later." |
| `502` `bot_offline` | "The bot is not on the network. Try again later, or choose another bot." |
| `502` `no_such_pack` | "The bot says that this pack does not exist. Its list may have changed." |
| `502` `bot_queued` | "The bot has no free place and put the request in its queue. The daemon cannot wait there, so it left the queue. Try again later." |
| `502` `bot_refused` | "The request was refused. Try again later, or choose another bot." |
| `502` `offer_refused` | "The bot offered the file in a way that the daemon does not support. Choose another bot." |
| `502` `address_refused` | "The bot gave a private address, and the daemon does not connect to those. Choose another bot." |
| `502` `transfer_failed` | "The daemon could not get the file from the bot. Wait 30 seconds and try again, or choose another bot." |
| `503` `network_down` | "The daemon is not connected to this network. Try again in a few minutes." |
| `503` `too_many_downloads` | "The daemon already runs {max} downloads, its limit. Wait until one ends." |
| `503` `unavailable` | "The index is too busy to answer. Try again." |
| `504` `bot_silent` | "The bot did not offer the file within 60 seconds. Wait 30 seconds and try again, or choose another bot." |
| `500`, other status, unknown code | "The daemon could not start the download. Try again. If it continues, check the logs of the daemon." |
| No answer, or none in 180 seconds | "Cannot reach the daemon, or it stopped before answering. Check your connection and try again." |
| `200` without a valid `Content-Length`, or with a `Content-Encoding` | "The size of the file is missing, so this page could not tell if it is complete. If the daemon is behind a proxy, turn off its compression for downloads." |

Once the daemon answers with the file. All end with "The partial file was deleted.", except the first, where no file exists yet:

| Cause | Text |
| --- | --- |
| Not enough room, exact size | "Not enough room in the browser. This file has {size}, and the browser reports about {free} left. The download was stopped. Remove stored files from the browser, or free some space on this disk." |
| Storage full while writing | "The browser storage is full. Remove stored files from the browser, or free some space on this disk." |
| Other write error | "The browser could not write the file." |
| Connection cut, another number of bytes than announced, or no byte for 180 seconds | "The connection closed before the end of the file. This page cannot know why: it can be the bot, the daemon or your connection. The logs of the daemon may say more." |

When the JSON has a `message`, show it under the text as "Received from IRC: "{message}"", through `clean`, in a `bdi`, with `textContent`. It can come from the bot or from the IRC server, so don't attribute it to the bot. Ignore a `message` that isn't a string, and a `max` that isn't a number: then write "The daemon already runs as many downloads as it can."

A `401` also does what it does for a search: token removed, results removed, token view. The text above is in the entry, which stays visible.

## Behaviour

### Room

- The first check runs before the bot is asked. It compares the announced size with `quota - usage`, from `navigator.storage.estimate()`, minus what the running downloads of this tab still have to write. The second compares the exact size with `quota - usage`.
- The estimate is no proof of room: recent Chrome may report a quota of the usage plus 10 GiB instead of the real room, and other tabs may use the same room. A download can still end with "Storage full", and a file above 10 GiB can be refused although it would fit.
- Skip the first check for a size of 0, which means unknown. Skip both when `estimate()` fails: the write will tell.
- On the first "Download" of a page, call `navigator.storage.persist()` without waiting for the answer. Firefox asks the user a question, and raises its limit of at most 10 GiB per site if they accept. The text "the browser may delete its copy" stays in every case. Safari, for one, deletes it after 7 days of use without the user touching the page.

### Complete or not

- Each download has its data in a file named with a random identifier, never with a name from a bot, so two downloads can't overwrite each other. Its record is `<identifier>.json`: name, exact size, network, bot, pack number, time of the start. The record never holds the token. Both are in the `xdcc-downloads` directory of the storage, because other programs may share the origin over time.
- A download commits in this order:
  1. The response ends without error.
  2. The bytes written equal `Content-Length`.
  3. The worker flushes, then closes the data file.
  4. The worker writes the record.
  5. The worker releases the lock.

  If closing the file or writing the record fails, the worker removes the data and the record.
- **A file without a valid record, or with another size than its record says, is never offered.**
- On opening, only files named like `crypto.randomUUID()` are looked at: any other file is left alone. A file is partial only when its record is absent or malformed, or when its size differs. It is then deleted. If reading the record fails for any other reason, leave the file alone.

### Several tabs

- A download holds an exclusive Web Lock named after its identifier, from before its file exists until its record is written or the file is deleted. The browser frees it when the tab closes or crashes.
- On opening, for a file without a record, the page queues for its lock, without `ifAvailable`: right after a reload, the old worker may still hold it. With the lock, it reads the record again, lists the file if there is one, and deletes it otherwise.
- "Remove" takes the same lock and deletes under it, the data first, then the record. The page can't see that another tab is saving the file: the text of the dialog covers that.

### While downloads run

- Downloads are independent of the one running search request: a new search, "Show more" or "Forget token" doesn't cancel them, and they don't use its 15 second limit.
- Listen to `beforeunload` only while a download is checking, waiting or running. The browser writes the text. Safari on iOS has no such warning, which is why "Keep this page open" is written in the state.
- The worker waits for each write before the next read, so it reads only as fast as the storage writes.
- "Forget token" shows "Token forgotten in this tab. Running downloads continue, and files stay in this browser until you remove them." when there are entries, and its usual text otherwise.
- Ignore the second click of a double click (`event.detail > 1`) on the button of a result.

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
- "Downloads (n)" moves the focus to the "Downloads" heading. So do "Dismiss" and a confirmed removal. "Keep" gives the focus back to "Remove from browser".
- Nothing else moves the focus. A download that ends, or a list that loads, never does. The one exception is the `401`, as for a search.
- If the focused button disappears because the state changed, move the focus to the entry.
- At each change of state, write "{name}: {text}" in `downloads-status`, with the message from IRC if there is one. It is the only live region: the `.state` texts are not, or everything would be said twice.
- Buttons repeat in the lists, so each has an `aria-label` that starts with its visible text: "Download {name}", "Save to disk {name}". Update both together.
- Tab order is the order of the page: header, view, entries. Everything works with Tab, Enter, Space, and Escape in the dialog.

## Visual design

No new token.

- **Header**: `.brand` gets `margin-right: auto`, so both buttons stay on the right and wrap together on a phone.
- **Notice**: `1px solid var(--border)`, `--radius`, `--space-4` of padding, `--text` on `--bg`. It is information, not an error.
- **State**: `0.875rem`, `--text`, or `--error` for "Failed" and "Gone". `--space-2` above and below. The message from IRC is `--muted`.
- **Buttons**: the existing plain style. "Search" stays the only filled button. Buttons of an entry are in a `.field`, so they wrap.
- **Dialog**: `--bg`, `--text`, `1px solid var(--border)`, `--radius`, `--space-4` of padding, `max-width: min(32rem, calc(100% - 2rem))`. Long names wrap. It scrolls inside when the screen is small.
- **`.unseen`**: hidden from the eye, read by screen readers: `position: absolute; width: 1px; height: 1px; overflow: hidden; clip-path: inset(50%); white-space: nowrap`.

There is still no breakpoint. At 320px wide, buttons take several lines and nothing scrolls sideways.

## Room for the next stories

- **#11**: percentage, speed and time left go between the state and the buttons of an entry. "Cancel" is the button of "Waiting" and "Running".
- **#12**: "Resume" goes before "Dismiss" in a failed entry. That story changes the rules that delete partial files.

## Browser support

From the MDN [browser-compat-data](https://github.com/mdn/browser-compat-data) (files `FileSystemFileHandle`, `StorageManager`, `Window`, `LockManager` in `api/`, `a` in `html/elements/`), read on 1 January 2027. First version with each:

| Function | Chrome | Firefox | Safari |
| --- | --- | --- | --- |
| `navigator.storage.getDirectory` | 86 | 111 | 15.2 |
| `createSyncAccessHandle` (worker only) | 102 | 111 | 15.2 |
| `navigator.storage.estimate` | 61 | 57 | 17 |
| `navigator.locks.request` | 69 | 96 | 15.4 |
| `<a download>` | 14 | 20 | 10.1, iOS 13 |
| `showSaveFilePicker` | 86 | no | no |
| `beforeunload` | 1 | 1 | 3, not on iOS |

So Safari before 15.4 gets the "Missing storage functions" notice. Safari before 17 has no `estimate()`, so the page can't check the room there.

Also known, from MDN and the WebKit bug tracker:

- `createSyncAccessHandle()` writes in place, is reported free of WebKit bugs 337393 and [302733](https://bugs.webkit.org/show_bug.cgi?id=302733), and locks its file.
- The storage fails in the private windows of Firefox and Safari. Catch any rejection, and show the "Storage refused" notice.

Checked in Chromium only, not in Firefox or Safari:

1. `<a download>` on `blob:` works under the content security policy without a `blob:` exception, and the saved name keeps its extension with the type `application/octet-stream`.
2. `usage` counts the bytes of a file that is still being written, and a full storage fails with `QuotaExceededError`.

Not verified:

1. Saving a stored file of several GB with `<a download>` keeps the memory low in Firefox and Safari. In Chromium, 1 GiB did.
2. What a phone does to the download when the page is in the background.

## Acceptance checks

1. "Download" makes the browser storage grow before the file is complete, then shows "Complete" with the exact size.
2. The saved file has the bytes sent by the fake bot and the name of the offer, for an `.html`, an `.exe` and a name with accents.
3. An `.html` file with a script, saved from the page, opens nothing and runs nothing.
4. "Remove from browser", confirmed, leaves no file and no record in the storage. "Keep" and Escape change nothing.
5. With a small `quota`, "Download" shows the message and no request reaches `/api/download`.
6. With a good announced size but a larger exact one, the download stops with the exact message.
7. A response cut before its end never shows "Complete", and leaves nothing in the storage, also after a reload.
8. Each failure of the tables shows its exact text. A `message` with markup or `U+202E` appears as text, cleaned.
9. `beforeunload` is prevented while a download checks, waits or runs, and not before or after.
10. Without a secure context, the notice shows before the token is entered, and searching works. The same for missing functions and for a `getDirectory()` that fails.
11. After a reload, a complete file can be saved and removed. An abandoned partial file is gone and the note says so.
12. Opening a second tab during a download doesn't break it. The file completes in the first tab.
13. "Forget token" and a `401` during a download leave it running, and the "Downloads" section visible. The token is in no stored file, record or address.
14. A new search during a download doesn't stop it.
15. With the keyboard only, one can download, reach the entry, save, remove and dismiss. The focus is always visible and never lost.
16. Each change of state is written once in `downloads-status`.
17. With a name of 400 characters, entries, notice and dialog cause no sideways scrolling at 320px wide, in light and dark.
18. The console shows no content security policy violation during a save.

These run in Chromium. Try checks 2, 3, 7 and 11 by hand in Firefox and Safari, and 15 and 16 with a screen reader.

## Affected surfaces

`index.html`, `page.css`, `page.js`, the new `download.js` and the browser tests. The daemon serves `download.js` and adds `trusted-types download` to its policy. `size` in `page.js` always adds "about": entries need it without. `README.md` ("Downloading", "Not supported", "From another machine" for the HTTPS need) and the "Browser storage" entry of `CONTEXT.md`, which now keeps a complete file until the user removes it, must follow.

## Open questions

None blocks the work. The defaults above apply unless the product manager prefers otherwise:

1. **Does "Forget token" stop the running downloads?** Default: no, and the page says so. Once #11 has "Cancel", it can also offer to stop them.
2. **Does "Forget token" remove the stored files?** Default: no, and the page says so. On a borrowed computer, the user has to remove them.
3. **Refuse a file when the browser reports too little room, although the report can be wrong above 10 GiB?** Default: yes, as the story asks. A "Try anyway" button would be the alternative.
4. **Is it enough that the browser, not the page, tells when a save is done?** Default: yes.
