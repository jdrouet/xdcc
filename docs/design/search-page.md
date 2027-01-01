# Search page

Design of the first page of the web UI, for issue #8. The project had no design system: the tokens and rules below are its start. [Downloads](downloads.md) builds on them.

**Job:** when I look for a file, I want to search the packs announced on my networks from any computer, so I can tell which bot offers it.

## Decisions

| Subject | Decision | Why |
| --- | --- | --- |
| Token storage | `sessionStorage`, key `xdcc-token` | See [Token](#token) |
| Search | On submit, not while typing | One request and one announcement per search |
| Word match | A typed word matches the beginning of a word of the file name | `s01` finds `S01E02` |
| Order | File name ignoring case, then network, bot, pack number | It stays stable while bots announce. "Last seen" moves all day, so paging on it would skip packs |
| Paging | "Show more" button and an opaque cursor, 50 packs at a time | Offsets repeat or skip packs when the index changes |
| Total | Not shown | It needs a second query and changes no decision |
| Layout | One list for every width, no table and no media query for width | A table with six columns doesn't fit a phone |
| Page address | Never changes, holds neither the token nor the search | Reloading the page clears the search, but keeps the token |

## Flow

1. The page opens. Without a stored token it shows the token view, otherwise the search view. It doesn't check a stored token: the first search does.
2. The user enters a token. The page checks it with `GET /api/token`, stores it if accepted, and shows the search view.
3. The user searches, reads the results, and asks for more if needed.
4. If any request answers `401`, the page removes the token and the results and shows the token view. The search text stays in its field. Once a token is accepted, a search text that is not blank is searched again from the start.

"Forget token" goes back to step 2 at any time.

## Token

Keep it in `sessionStorage`. It survives a reload and disappears when the tab is closed, so a computer borrowed for one search doesn't keep it. The cost is entering it again in each new tab. The form is built so that a password manager can fill it.

| Option | Why not |
| --- | --- |
| Memory only | Asks again after each reload |
| `localStorage` | Asks once per browser, but stays on a borrowed computer if the user forgets to remove it. The token has no expiry |
| `HttpOnly` cookie | Scripts can't read it, but it needs login and logout routes, a cookie accepted by the API and protection against cross-site requests |

A script injected in the page could read `sessionStorage`. The defence is to have no such script: see [Security](#security).

Rules:

- Send it only as `Authorization: Bearer <token>`. Never put it in an address, a log or a message.
- Remove spaces around it. If what remains has a character outside `!` to `~`, treat it as refused without sending it: `fetch` can't put every character in a header.
- The input has no `name` and the form has `method="post"`, so the token can't end up in the address even if the script fails.
- Empty the input once the token is accepted.

"Forget token" needs no confirmation. It cancels the running request, removes the token, empties the search field and removes the results from the page. It acts on this tab only: other open tabs have their own copy. It doesn't touch the [downloads](downloads.md#while-downloads-run).

## Structure

```text
xdcc                                  [Forget token]

Search packs
Words of the file name
[ made up____________________________ ] [ Search ]
In any order. The beginning of a word is enough.

First 50 packs for "made up"
----------------------------------------------------
Made-up.File.tar
Size about 45 MB   Bot ExampleBot   Network example
Pack #12   Last seen 31 Dec 2026, 15:16
----------------------------------------------------
...
[ Show more ]
```

The token view has the same header without its button, then a heading, the input, its "Continue" button and a hint.

```html
<html lang="en">
<title>Search packs - xdcc</title>
<meta name="viewport" content="width=device-width, initial-scale=1">

<header>
  <p class="brand">xdcc</p>
  <button id="forget" type="button" hidden>Forget token</button>
</header>
<main>
  <noscript><p>This page needs JavaScript.</p></noscript>

  <section id="token-view" aria-labelledby="token-title" hidden>
    <h1 id="token-title">Enter your token</h1>
    <form id="token-form" method="post">
      <input type="text" autocomplete="username" value="xdcc" readonly hidden>
      <label for="token">Token</label>
      <div class="field">
        <input id="token" type="password" autocomplete="current-password" required
               aria-describedby="token-hint token-status">
        <button class="primary">Continue</button>
      </div>
      <p id="token-hint">...</p>
    </form>
    <p id="token-status" role="status"></p>
  </section>

  <section id="search-view" aria-labelledby="search-title" hidden>
    <h1 id="search-title">Search packs</h1>
    <form id="search-form" role="search" method="post">
      <label for="query">Words of the file name</label>
      <div class="field">
        <input id="query" type="search" autocomplete="off" autocapitalize="none"
               spellcheck="false" enterkeyhint="search"
               aria-describedby="query-hint search-status">
        <button class="primary">Search</button>
      </div>
      <p id="query-hint">...</p>
    </form>
    <p id="search-status" role="status"></p>
    <section id="results" aria-labelledby="results-title" hidden>
      <h2 id="results-title" tabindex="-1"></h2>
      <ul id="packs" role="list"></ul>
      <p id="more-status" role="status"></p>
      <button id="more" type="button">Show more</button>
    </section>
  </section>
</main>
```

One result, built with `createElement` and `textContent`:

```html
<li tabindex="-1">
  <p class="name"><bdi dir="ltr">Made-up.File.tar</bdi></p>
  <dl>
    <div><dt>Size</dt><dd>about 45 MB</dd></div>
    <div><dt>Bot</dt><dd><bdi>ExampleBot</bdi></dd></div>
    <div><dt>Network</dt><dd>example</dd></div>
    <div><dt>Pack</dt><dd>#12</dd></div>
    <div><dt>Last seen</dt><dd><time datetime="2026-12-31T15:16:00Z">31 Dec 2026, 15:16</time></dd></div>
  </dl>
</li>
```

`role="list"` is needed because Safari drops the list role when the bullets are removed. The [download button](downloads.md#structure) goes after the `dl`. Don't make the whole result clickable.

## Values

- **Names** (file and bot): show them whole, wrapped, never cut. Before display, replace each invisible or direction-changing character with `U+FFFD`, so a name can't pretend to have another extension:

  ```js
  name
    .replace(/[\p{Cc}\p{Zl}\p{Zp}\p{Bidi_Control}\u00AD\u115F\u1160\u200B\u2060\u2800\u3164\uFEFF\uFFA0]/gu, "\uFFFD")
    .replace(/\p{Zs}/gu, " ")
  ```

  Every kind of space becomes a plain one, so wide spaces can't push the end of a name out of sight. Real right-to-left letters stay, and `bdi` keeps them from moving the text around them. The `bdi` of a file name has `dir="ltr"`, so the extension of a right-to-left name stays on the right. The bot name doesn't. Only the display changes: keep the original values in the script.
- **Size**: "about", then the largest unit among KB, MB, GB and TB that gives at least 1, or KB for less. Powers of 1024, as bots announce them. At most one decimal, without `.0`. A size of 0 shows "unknown". A value that rounds to 1024 takes the next unit: "about 1 GB".
- **Last seen**: `Intl.DateTimeFormat("en-GB", { dateStyle: "medium", timeStyle: "short" })`, in the time zone of the browser. No relative time: it becomes wrong while the page stays open.

## States and copy

Write messages with `textContent`. Curly braces mark values. Each status element is always in the page, and is empty when it has nothing to say.

### Token view

| State | What the user sees | Focus |
| --- | --- | --- |
| No token | Hint: "It is the token set in the configuration of the daemon. This tab forgets it when you close it." | Token input |
| Empty | The browser's own message, from `required` | Token input |
| Checking | "Checking the token..." | Stays |
| Refused | "The daemon refused this token. Check it and try again." | Token input, text selected |
| Refused during a search | "The daemon no longer accepts this token. Enter it again." | Token input |
| Forgotten | "Token forgotten in this tab." With downloads, see [their text](downloads.md#while-downloads-run) | Token input |
| Network failure or no answer | "Cannot reach the daemon. Check your connection and try again." | Stays |
| Other error | "The daemon had a problem. Try again. If it continues, check the logs of the daemon." | Stays |
| Accepted | Search view | Search input |

Only a `401` counts as refused. After any other error the typed token stays in the input.

### Search view

| State | What the user sees | Focus |
| --- | --- | --- |
| Initial | Hint: "In any order. The beginning of a word is enough." No results area | Search input |
| Blank search | "Type at least one word." No request. Same text for `no_words` | Search input |
| Searching | Previous results removed, "Searching..." | Stays |
| Results, more exist | Heading: "First {n} packs for "{query}"", and "Show more" | Results heading |
| Results, all shown | Heading: "{n} packs for "{query}"", or "1 pack for "{query}"". No button | Results heading |
| No result | "No pack found for "{query}". Try fewer words, or only the beginning of a word." | Stays |
| Query too long | "This search is too long. Use at most {max} characters." | Search input |
| Too many words | "This search has too many words. Use at most {max}." | Search input |
| Network failure or no answer | "Cannot reach the daemon. Check your connection and search again." | Stays |
| Other error | "The daemon could not search. Try again. If it continues, check the logs of the daemon." | Stays |

`{n}` counts the packs in the list. `{query}` is the searched text without spaces around it, passed through the same replacement as names.

### Show more

| State | What the user sees | Focus |
| --- | --- | --- |
| Loading | "Loading more packs..." The button has `aria-disabled="true"` and ignores clicks | Stays on the button |
| Loaded, more exist | Packs added at the end, heading updated, "{added} more packs shown." | First added pack |
| Loaded, all shown | Same, "{added} more packs shown. This is the end of the list." The button is hidden | First added pack |
| Nothing added | "There are no more packs." The button is hidden | Results heading |
| Any failure except `401` | "Could not load more packs. Try again." The list and the button stay | Stays on the button |

With one added pack, write "1 more pack shown."

## Behaviour

- A new search cancels the running one, including a "Show more". An answer to a cancelled request changes nothing.
- A request without a complete answer after 15 seconds is cancelled and shown as "no answer".
- A `200` whose body isn't the expected JSON counts as "Other error".
- Move the focus to the results heading only if the user hasn't changed the search text or moved the focus out of the form meanwhile. This move closes the phone keyboard, lets the arrow keys scroll, and makes a screen reader say the heading. Clear `search-status` then, so nothing is said twice. If the focus doesn't move, write the text of the results heading in `search-status`, so the results are announced.
- Keep "Show more" on the screen after its loading and failure messages, and the first added pack after a success: `scrollIntoView({ block: "nearest" })`.
- Don't set `maxlength` on the search input: it silently cuts a pasted name.

## Visual design

One CSS file, system fonts, no images. Set `color-scheme: light dark` on `:root`. Light values are on `:root`, dark ones in `@media (prefers-color-scheme: dark)`.

| Token | Light | Dark | Use | Contrast on `--bg` (light / dark) |
| --- | --- | --- | --- | --- |
| `--bg` | `#ffffff` | `#161616` | Page, inputs | |
| `--text` | `#1a1a1a` | `#ededed` | Text, file name | 17.4 / 15.4 |
| `--muted` | `#595959` | `#a8a8a8` | Hints, `dt` | 7.0 / 7.6 |
| `--border` | `#767676` | `#8a8a8a` | Border of inputs and buttons | 4.5 / 5.2 |
| `--line` | `#d9d9d9` | `#3a3a3a` | Line between results, decoration only | 1.4 / 1.5 |
| `--accent` | `#0b57b7` | `#8ab4f8` | Primary button, focus outline | 6.8 / 8.5 |
| `--on-accent` | `#ffffff` | `#161616` | Text on `--accent` | 6.8 / 8.5, on `--accent` |
| `--error` | `#b3261e` | `#ff9d94` | Error text, border of an invalid input | 6.5 / 9.0 |

Ratios use the WCAG formula and are rounded down. Text needs 4.5, borders and outlines need 3.

| Token | Value | Use |
| --- | --- | --- |
| `--space-1` | `0.25rem` | Label to input, name to details |
| `--space-2` | `0.5rem` | Input to button, padding of controls |
| `--space-4` | `1rem` | Page margin, above and below a result, between details |
| `--space-6` | `2rem` | Between header, form and results |
| `--radius` | `0.25rem` | Inputs, buttons |

- **Text**: `1rem/1.5 system-ui, sans-serif`. `h1` is `1.5rem`, `h2` is `1.125rem`, both weight 600. The file name is `1rem`, weight 600. Hints and details are `0.875rem`. Inputs use `font: inherit`: below 16px, iOS zooms in on focus.
- **Page**: `header` and `main` have `max-width: 56rem`, centred, with `--space-4` of padding.
- **Header**: flex, `space-between`, wraps.
- **Field**: flex, wraps, gap `--space-2`. The input has `flex: 1 1 16rem` and `min-width: 0`.
- **Controls**: `min-height: 2.75rem` (44px), 1px `--border`. "Search" and "Continue" are filled with `--accent`. "Forget token" and "Show more" have a `--bg` background.
- **Details**: `dl` is flex, wraps, `--space-4` between columns and `--space-1` between rows. In each `div`, `dt` and `dd` are on one line with `--space-1` between them, and wrap if needed.
- **Long names**: `overflow-wrap: anywhere` and `min-width: 0` on the name, `dd`, headings and messages. The name also has `overflow: hidden`, so stacked accents can't cover other results.
- **Results**: `scroll-margin: var(--space-2)` on `li`, so a pack scrolled into view doesn't touch the edge.
- **Focus**: `:focus-visible { outline: 3px solid var(--accent); outline-offset: 2px }`. Never remove it, including on the heading and the results that receive the focus.
- **`aria-disabled` button**: `--muted` text and `cursor: default`.
- **Hidden parts**: `[hidden] { display: none !important }`, because `display: flex` would show them.
- **Motion**: none. No spinner: the text says what happens.

There is no breakpoint. On a 320px wide phone, or at 400% zoom on a 1280px wide screen, the button goes under the input and the details take several lines. The page never scrolls sideways.

## Accessibility

- Everything works with Tab, Shift+Tab, Enter and Space. Tab order in the search view: "Forget token", search input, "Search", "Show more". [Downloads](downloads.md#focus-and-announcements) add their buttons.
- `li` and `h2` receive the focus from the script only (`tabindex="-1"`).
- Set `aria-invalid="true"` on the token input when the token is refused, and on the search input for a blank search, `no_words`, `query_too_long` and `too_many_words`. Remove it when the user types. A network or server failure doesn't set it.
- Errors differ from other messages by their words, not only by colour.
- Update the text of the status elements, never replace the elements.

## What the API must provide

Every `/api/` route checks the token before anything else and answers `401` without a valid one. Answers are JSON with `Cache-Control: no-store`.

**`GET /api/token`** answers `204` if the token is valid. The page uses it to check a token without searching.

**`GET /api/packs?q=made%20up&after=CURSOR`** answers `200`. `after` is absent for the first page.

```json
{
  "packs": [
    {
      "network": "example",
      "bot": "ExampleBot",
      "number": 12,
      "file_name": "Made-up.File.tar",
      "approximate_size": 47185920,
      "last_seen": 1798730160
    }
  ],
  "next": "opaque-text"
}
```

- `packs` has at most 50 entries, in the order given in [Decisions](#decisions).
- `next` is `null` when nothing follows. The page sends it back as is in `after`, with the same `q`.
- `last_seen` is in seconds since 1970, `approximate_size` in bytes.
- Names are sent as indexed. The page makes them safe to show.
- Every character that isn't a letter or a digit separates words, in the search as in file names. `made-up` is two words. Nothing the user types is an operator.

Errors have a stable code, and the page writes the text:

```json
{ "error": "too_many_words", "max": 20 }
```

| Status | `error` | When |
| --- | --- | --- |
| `400` | `no_words` | `q` is absent, blank or has only punctuation |
| `400` | `query_too_long` | More than 200 characters (`max`) |
| `400` | `too_many_words` | More than 20 words (`max`). A whole file name should fit |
| `400` | `invalid_cursor` | `after` can't be read. Shown as "Could not load more packs" |
| `401` | `invalid_token` | No token or a wrong one |
| `500`, `503` | `internal`, `unavailable` | The index can't be read, or not in time |

The page accepts any other status, and an error without JSON, as "Other error": a reverse proxy can answer in place of the daemon.

## Security

Send these headers with the page, its CSS and its scripts:

```text
Content-Security-Policy: default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; form-action 'none'; base-uri 'none'; frame-ancestors 'none'; require-trusted-types-for 'script'; trusted-types download
Referrer-Policy: no-referrer
X-Content-Type-Options: nosniff
```

No inline script, no inline style, no `innerHTML`. The scripts, `page.js` and the [download worker](downloads.md#worker), and the styles are files next to the HTML. The script calls `preventDefault()` on both forms.

## Acceptance checks

1. Without a token, the page shows the token view and requests nothing from `/api/`.
2. A wrong token shows the "Refused" message, selects the input, and stores nothing.
3. After an accepted token, a reload shows the search view and a new tab asks for the token. The token is never in an address.
4. "Forget token" leaves no token in `sessionStorage` and no pack in the page.
5. A `401` during a search or "Show more" removes the results and keeps the search text. A new token runs the search again.
6. A result shows all six values, in light and dark.
7. `<img src=x onerror=alert(1)>.tar` appears as that exact text.
8. A name with `U+202E` shows `U+FFFD` in its place, and its extension is still last.
9. A name of 400 characters without spaces, and one in Hebrew or Arabic, cause no sideways scrolling at 320px wide.
10. With the keyboard only, one can enter a token, search, read all results, show more and forget the token. The focus is always visible.
11. "Show more" moves the focus to the first added pack, also when the button disappears.
12. Each state in the tables above can be reached with a fake answer and shows its exact text.
13. A slow answer to an old search never replaces the results of a newer one.
14. The browser console shows no content security policy violation.

Checks 1 to 5 and 7 to 13 need a real browser. Also try a screen reader and the "save password" offer of a password manager by hand: the design expects both to work, but neither has been tested.

## Affected surfaces

All new: the HTML, CSS and script files, the HTTP routes, the token in the configuration, and the search in the index. `README.md` and `CONTEXT.md` need the token and the page. The architect settles where each goes.

## Open questions

None blocks the work. The defaults above apply unless the product manager prefers otherwise:

1. **Token kept after the tab is closed?** Default: no. For yes, use `localStorage` and change the end of the token hint to "This browser remembers it until you choose Forget token."
2. **Beginning of a word enough?** Default: yes. The story says "has all of them", which could also mean whole words only.
3. **Order by file name?** Default: yes, so old packs are mixed with recent ones and only "Last seen" tells them apart.
