// The page in a real browser. "check N" refers to docs/design/search-page.md.
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { mkdir, mkdtemp, rm, writeFile } from "node:fs/promises";
import { createServer } from "node:net";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { createInterface } from "node:readline";
import { after, afterEach, before, test } from "node:test";
import { fileURLToPath } from "node:url";

import { chromium } from "playwright-core";

const TOKEN = "made-up-token-16";
const LIMIT = 10_000;
const DAEMON = resolve(
  process.env.XDCC_DAEMON ??
    fileURLToPath(new URL("../../../../target/debug/xdcc-daemon", import.meta.url)),
);
const LONG_NAME = `hostile ${"a".repeat(400)}.mkv`;
const HEBREW_NAME = "hostile שלום עולם.mkv";
const ARABIC_NAME = "ملف تجريبي.pdf";
const PACKS = [
  ["45M", "Made-up.File.tar"],
  ["350M", "Made-up.Show.S01E01.720p.mkv"],
  ["1.4G", "Made-up.Show.S01E02.720p.mkv"],
  ["900K", "Made_up_Soundtrack_[FLAC].zip"],
  ["2.8G", "made up documentary (2024).mp4"],
  ["1M", "hostile <img src=x onerror=alert(1)>.tar"],
  ["1M", "hostile Invoice\u202Egpj.exe"],
  ["1M", LONG_NAME],
  ["1M", HEBREW_NAME],
  ...Array.from({ length: 60 }, (_, i) => ["7M", `Lengthy.File.${String(i + 1).padStart(3, "0")}.mkv`]),
  ["9000T", "huge.claim.img"],
  ["1023.99M", "rounded.claim.img"],
  ["1M", ARABIC_NAME],
  ["1M", "blank\u00ADname\u3164a\u2800b\u00A0c\u2003d.txt"],
  // Announced last: once it is found, every pack is stored.
  ["1M", "zz.marker"],
];

let irc, daemon, dir, browser, base;
let contexts = [];
const problems = [];

function bounded(promise, what) {
  let timer;
  const late = new Promise((_, reject) => {
    timer = setTimeout(() => reject(new Error(`timed out: ${what}`)), LIMIT);
  });
  return Promise.race([promise, late]).finally(() => clearTimeout(timer));
}

function fakeIrc() {
  const sockets = new Set();
  const server = createServer((socket) => {
    sockets.add(socket);
    socket.on("error", () => {});
    socket.on("close", () => sockets.delete(socket));
    const send = (line) => socket.write(`${line}\r\n`);
    createInterface({ input: socket }).on("line", (line) => {
      const [command, argument] = line.split(" ");
      if (command === "USER") send(":irc.example 001 finder :Welcome");
      if (command === "PING") send(`PONG ${argument}`);
      if (command === "QUIT") socket.end();
      if (command === "JOIN") {
        send(":finder!f@host.example JOIN #made-up");
        PACKS.forEach(([size, name], i) =>
          send(`:ExampleBot!b@host.example PRIVMSG #made-up :#${i + 1} 1x [${size}] ${name}`),
        );
      }
    });
  });
  server.drop = () => {
    for (const socket of sockets) socket.destroy();
    server.close();
  };
  return server;
}

function startDaemon(config) {
  const child = spawn(DAEMON, [config], {
    cwd: dir,
    env: { XDCC_BROWSER_TOKEN: TOKEN },
    stdio: ["ignore", "ignore", "pipe"],
  });
  let log = "";
  const address = new Promise((found, failed) => {
    createInterface({ input: child.stderr }).on("line", (line) => {
      log += `${line}\n`;
      const match = /web UI on (http:\/\/\S+)/.exec(line);
      if (match) found(match[1]);
    });
    child.on("error", failed);
    child.on("exit", () => failed(new Error(`the daemon exited: ${log}`)));
  });
  return { child, address };
}

async function stored() {
  const signal = AbortSignal.timeout(LIMIT);
  for (;;) {
    const response = await fetch(`${base}/api/packs?q=marker`, {
      headers: { Authorization: `Bearer ${TOKEN}` },
      signal,
    });
    if ((await response.json()).packs.length === 1) return;
  }
}

const killDaemon = () => daemon?.child.kill("SIGKILL");

before(async () => {
  process.on("exit", killDaemon);
  irc = fakeIrc();
  await new Promise((listening) => irc.listen(0, "127.0.0.1", listening));
  dir = await mkdtemp(join(tmpdir(), "xdcc-browser-"));
  const config = join(dir, "xdcc.toml");
  await writeFile(
    config,
    `[web]
listen = "127.0.0.1:0"
token_env = "XDCC_BROWSER_TOKEN"
[networks.example]
host = "127.0.0.1"
port = ${irc.address().port}
tls = false
nickname = "finder"
[[networks.example.channels]]
name = "#made-up"
`,
  );
  daemon = startDaemon(config);
  base = await bounded(daemon.address, "the web address");
  await stored();
  browser = await chromium.launch();
});

after(async () => {
  await browser?.close();
  const child = daemon?.child;
  if (child && child.exitCode === null && child.signalCode === null) {
    const exited = new Promise((done) => child.once("exit", done));
    child.kill("SIGTERM");
    await bounded(exited, "the daemon to exit").catch(killDaemon);
  }
  irc?.drop();
  if (dir) await rm(dir, { recursive: true, force: true });
});

// check 14, on every page of every test.
afterEach(async () => {
  await Promise.all(contexts.map((context) => context.close()));
  contexts = [];
  assert.deepEqual(problems.splice(0), []);
});

/** A tab of its own, on the token view. */
async function open(options = {}) {
  const context = await browser.newContext({ viewport: { width: 1280, height: 800 }, ...options });
  contexts.push(context);
  context.setDefaultTimeout(LIMIT);
  await context.addInitScript(() => {
    document.addEventListener("securitypolicyviolation", (event) =>
      console.error(`CSP violation: ${event.violatedDirective}`),
    );
  });
  context.on("console", (message) => {
    if (/CSP violation|Content Security Policy/.test(message.text())) problems.push(message.text());
  });
  context.on("weberror", (error) => problems.push(error.error().message));
  context.on("dialog", (dialog) => {
    problems.push("a dialog opened");
    dialog.dismiss();
  });
  const requests = [];
  context.on("request", (request) => {
    requests.push(request.url());
    // check 3: the token is never in an address.
    if (request.url().includes(TOKEN)) problems.push("the token is in an address");
  });
  const page = await context.newPage();
  page.requests = requests;
  await page.goto(base);
  return page;
}

async function signedIn(options) {
  const page = await open(options);
  await enter(page, TOKEN);
  await page.locator("#query").waitFor();
  return page;
}

async function enter(page, token) {
  await page.fill("#token", token);
  await page.press("#token", "Enter");
}

async function search(page, words) {
  await page.fill("#query", words);
  await page.press("#query", "Enter");
}

async function says(page, selector, text) {
  await page
    .waitForFunction(([s, t]) => document.querySelector(s).textContent === t, [selector, text])
    .catch(async () => assert.equal(await page.textContent(selector), text));
}

const focused = (page) =>
  page.evaluate(() => document.activeElement.id || document.activeElement.tagName);
const focusedName = (page) =>
  page.evaluate(() => document.activeElement.querySelector(".name")?.textContent);
const storage = (page) => page.evaluate(() => Object.entries(sessionStorage));
const count = (page) => page.locator("#packs li").count();
const names = (page) => page.locator("#packs .name").allTextContents();
const invalid = (page, selector) => page.getAttribute(selector, "aria-invalid");
const apiRequests = (page) => page.requests.filter((url) => url.includes("/api/"));

const json = (route, status, body) =>
  route.fulfill({ status, contentType: "application/json", body: JSON.stringify(body) });
const answerWith = (page, handler) => page.route("**/api/**", handler);

/** The next API request, left unanswered until the test decides. */
async function hold(page) {
  let take;
  const caught = new Promise((resolve) => (take = resolve));
  await page.route("**/api/**", (route) => take(route), { times: 1 });
  return () => bounded(caught, "a request to hold");
}

const fakePacks = (length, from = 1) =>
  Array.from({ length }, (_, i) => ({
    network: "example",
    bot: "ExampleBot",
    number: from + i,
    file_name: `fake.${from + i}.tar`,
    approximate_size: 1024,
    last_seen: 1798730160,
  }));
const fakePage = (length, next = null, from = 1) => ({ packs: fakePacks(length, from), next });

const REFUSED = "The daemon refused this token. Check it and try again.";
const EXPIRED = "The daemon no longer accepts this token. Enter it again.";
const UNREACHABLE = "Cannot reach the daemon. Check your connection and try again.";
const BROKEN = "The daemon had a problem. Try again. If it continues, check the logs of the daemon.";
const SEARCH_UNREACHABLE = "Cannot reach the daemon. Check your connection and search again.";
const SEARCH_BROKEN = "The daemon could not search. Try again. If it continues, check the logs of the daemon.";

test("token, search, show more, hostile name and forget against the daemon", async () => {
  // check 1
  const page = await open();
  assert.equal(await page.locator("#token-view").isVisible(), true);
  assert.equal(await page.locator("#forget").isVisible(), false);
  assert.equal(await focused(page), "token");
  assert.deepEqual(apiRequests(page), []);

  // check 2
  await enter(page, "wrong-token-000000");
  await says(page, "#token-status", REFUSED);
  assert.deepEqual(
    await page.evaluate(() => {
      const input = document.activeElement;
      return [input.id, input.selectionStart, input.selectionEnd];
    }),
    ["token", 0, 18],
  );
  assert.equal(await invalid(page, "#token"), "true");
  assert.deepEqual(await storage(page), []);

  // check 3
  await enter(page, `  ${TOKEN} `);
  await page.locator("#query").waitFor();
  assert.equal(await focused(page), "query");
  assert.deepEqual(await storage(page), [["xdcc-token", TOKEN]]);
  await page.reload();
  assert.equal(await page.locator("#search-view").isVisible(), true);
  assert.equal(page.url(), `${base}/`);
  const tab = await page.context().newPage();
  await tab.goto(base);
  assert.equal(await tab.locator("#token-view").isVisible(), true);
  await tab.close();

  await search(page, "lengthy");
  await says(page, "#results-title", 'First 50 packs for "lengthy"');
  assert.equal(await focused(page), "results-title");
  assert.equal(await count(page), 50);
  // check 11, when the button disappears
  await page.click("#more");
  await says(page, "#more-status", "10 more packs shown. This is the end of the list.");
  await says(page, "#results-title", '60 packs for "lengthy"');
  assert.equal(await focusedName(page), "Lengthy.File.051.mkv");
  assert.equal(await page.locator("#more").isVisible(), false);

  // check 7
  await search(page, "hostile img");
  await says(page, "#results-title", '1 pack for "hostile img"');
  assert.deepEqual(await names(page), ["hostile <img src=x onerror=alert(1)>.tar"]);
  assert.equal(await page.locator("#packs img").count(), 0);
  // check 8
  await search(page, "hostile invoice");
  await says(page, "#results-title", '1 pack for "hostile invoice"');
  assert.deepEqual(await names(page), ["hostile Invoice\uFFFDgpj.exe"]);

  // check 4
  await page.click("#forget");
  await says(page, "#token-status", "Token forgotten in this tab.");
  assert.equal(await focused(page), "token");
  assert.deepEqual(await storage(page), []);
  assert.equal(await count(page), 0);
  assert.equal(await page.inputValue("#query"), "");
});

test("check 5: a refused token removes the results and keeps the search", async () => {
  const page = await signedIn();
  for (const action of [() => page.press("#query", "Enter"), () => page.click("#more")]) {
    await search(page, "lengthy");
    await says(page, "#results-title", 'First 50 packs for "lengthy"');
    await answerWith(page, (route) => json(route, 401, { error: "invalid_token" }));

    await action();

    await says(page, "#token-status", EXPIRED);
    assert.equal(await focused(page), "token");
    assert.equal(await count(page), 0);
    assert.deepEqual(await storage(page), []);
    assert.equal(await page.inputValue("#query"), "lengthy");
    await page.unrouteAll();
    await enter(page, TOKEN);
    await says(page, "#results-title", 'First 50 packs for "lengthy"');
  }
});

test("check 6: a result shows six values in light and dark", async () => {
  for (const [colorScheme, background] of [
    ["light", "rgb(255, 255, 255)"],
    ["dark", "rgb(22, 22, 22)"],
  ]) {
    const page = await signedIn({ colorScheme });
    await search(page, "made file tar");
    await says(page, "#results-title", '1 pack for "made file tar"');

    const values = await page.locator("#packs li").locator(".name, dd").allTextContents();

    assert.deepEqual(values.slice(0, 5), [
      "Made-up.File.tar",
      "about 45 MB",
      "ExampleBot",
      "example",
      "#1",
    ]);
    assert.match(values[5], /^\d{1,2} \w{3,4} \d{4}, \d{2}:\d{2}$/);
    for (const value of await page.locator("#packs li").locator(".name, dt, dd").all()) {
      assert.equal(await value.isVisible(), true);
    }
    const colour = await page.evaluate(() => getComputedStyle(document.body).backgroundColor);
    assert.equal(colour, background);
  }
});

test("a size above what a number holds exactly is shown", async () => {
  const page = await signedIn();
  await search(page, "huge claim");

  await says(page, "#results-title", '1 pack for "huge claim"');
  await says(page, "#packs dd", "about 9000 TB");
});

test("a size that rounds to 1024 takes the next unit", async () => {
  const page = await signedIn();
  await search(page, "rounded claim");

  await says(page, "#results-title", '1 pack for "rounded claim"');
  await says(page, "#packs dd", "about 1 GB");
});

test("a right to left name keeps its extension on the right", async () => {
  const page = await signedIn();
  await search(page, "تجريبي");
  await says(page, "#results-title", '1 pack for "تجريبي"');

  const [name, extension] = await page.evaluate(() => {
    const text = document.querySelector("#packs .name bdi").firstChild;
    const box = (start, end) => {
      const range = document.createRange();
      range.setStart(text, start);
      range.setEnd(text, end);
      return range.getBoundingClientRect().toJSON();
    };
    const dot = text.data.lastIndexOf(".");
    return [box(0, dot), box(dot + 1, text.data.length)];
  });

  assert.ok(extension.left >= name.right, JSON.stringify({ name, extension }));
});

test("blank characters in a name are shown", async () => {
  const page = await signedIn();
  await search(page, "blank");

  await says(page, "#results-title", '1 pack for "blank"');

  assert.deepEqual(await names(page), ["blank\uFFFDname\uFFFDa\uFFFDb c d.txt"]);
});

test("results that do not take the focus are announced", async () => {
  const page = await signedIn();
  for (const leave of [() => page.press("#query", "x"), () => page.focus("#forget")]) {
    const held = await hold(page);
    await search(page, "fake");
    const route = await held();
    await leave();

    await json(route, 200, fakePage(2));

    await says(page, "#search-status", '2 packs for "fake"');
    assert.notEqual(await focused(page), "results-title");
  }
});

test("show more and the first added pack stay on the screen", async () => {
  const page = await signedIn({ viewport: { width: 390, height: 500 } });
  const box = (selector) => page.$eval(selector, (node) => node.getBoundingClientRect().toJSON());
  // Puts the bottom of the button at the bottom of the screen, plus `below` pixels.
  const place = (below = 0) =>
    page.$eval("#more", (node, offset) => {
      window.scrollBy(0, node.getBoundingClientRect().bottom - window.innerHeight - offset);
    }, below);
  const onScreen = async (selector) => {
    const { top, bottom } = await box(selector);
    assert.ok(top >= 0 && bottom <= 500.5, `${selector}: ${top} to ${bottom}`);
  };
  await answerWith(page, (route) => json(route, 200, fakePage(10, "c1")));
  await search(page, "fake");
  await says(page, "#results-title", 'First 10 packs for "fake"');
  await page.unrouteAll();

  let held = await hold(page);
  await place();
  await page.click("#more");
  let route = await held();
  await says(page, "#more-status", "Loading more packs...");
  await onScreen("#more");
  await place(30);
  await json(route, 500, { error: "internal" });
  await says(page, "#more-status", "Could not load more packs. Try again.");
  await onScreen("#more");

  held = await hold(page);
  await place();
  await page.click("#more");
  route = await held();
  await json(route, 200, fakePage(10, "c2", 11));
  await says(page, "#more-status", "10 more packs shown.");
  assert.equal(await focusedName(page), "fake.11.tar");
  await onScreen("#packs li:nth-child(11)");
});

test("check 9: no sideways scrolling on a 320px wide screen", async () => {
  const page = await open({ viewport: { width: 320, height: 640 } });
  const overflow = () =>
    page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
  assert.equal(await overflow(), 0);
  await enter(page, TOKEN);

  await search(page, "hostile");
  await says(page, "#results-title", '4 packs for "hostile"');
  const shown = await names(page);
  assert.ok(shown.includes(LONG_NAME) && shown.includes(HEBREW_NAME));
  assert.equal(await overflow(), 0);
  await search(page, "z".repeat(150));
  await page.locator("#search-status").filter({ hasText: "No pack found" }).waitFor();
  assert.equal(await overflow(), 0);
});

test("checks 10 and 11: everything with the keyboard only", async () => {
  const page = await open();
  const press = (key) => page.keyboard.press(key);
  const visiblyFocused = async (expected) => {
    assert.equal(await focused(page), expected);
    const outline = await page.evaluate(() => {
      const style = getComputedStyle(document.activeElement);
      return `${style.outlineStyle} ${style.outlineWidth}`;
    });
    assert.equal(outline, "solid 3px", expected);
  };

  await visiblyFocused("token");
  await page.keyboard.type(TOKEN);
  await press("Tab");
  await visiblyFocused("BUTTON");
  await press("Space");
  await page.locator("#query").waitFor();
  await visiblyFocused("query");
  await press("Shift+Tab");
  await visiblyFocused("forget");
  await press("Tab");
  await page.keyboard.type("lengthy");
  await press("Tab");
  await visiblyFocused("BUTTON");
  await press("Enter");
  await says(page, "#results-title", 'First 50 packs for "lengthy"');
  await visiblyFocused("results-title");

  await press("End");
  await page.waitForFunction(() => window.scrollY > 0);
  await press("Tab");
  await visiblyFocused("more");
  await press("Enter");
  await says(page, "#more-status", "10 more packs shown. This is the end of the list.");
  await visiblyFocused("LI");
  assert.equal(await focusedName(page), "Lengthy.File.051.mkv");

  for (const expected of ["BUTTON", "query", "forget"]) {
    await press("Shift+Tab");
    await visiblyFocused(expected);
  }
  await press("Enter");
  await says(page, "#token-status", "Token forgotten in this tab.");
  await visiblyFocused("token");
});

test("check 12: the states of the token view", async () => {
  const page = await open();
  await says(
    page,
    "#token-hint",
    "It is the token set in the configuration of the daemon. This tab forgets it when you close it.",
  );
  await says(page, "#token-status", "");
  await page.press("#token", "Enter");
  assert.notEqual(await page.$eval("#token", (input) => input.validationMessage), "");
  assert.equal(await focused(page), "token");
  await enter(page, "caf\u00e9-token");
  await says(page, "#token-status", REFUSED);
  await page.press("#token", "a");
  assert.equal(await invalid(page, "#token"), null);
  assert.deepEqual(apiRequests(page), []);

  const held = await hold(page);
  await enter(page, TOKEN);
  const route = await held();
  await says(page, "#token-status", "Checking the token...");
  assert.equal(await focused(page), "token");
  await route.abort();
  await says(page, "#token-status", UNREACHABLE);

  for (const status of [500, 200]) {
    await answerWith(page, (other) => other.fulfill({ status, body: "nothing expected" }));
    await page.press("#token", "Enter");
    await says(page, "#token-status", BROKEN);
    assert.equal(await page.inputValue("#token"), TOKEN);
    assert.equal(await invalid(page, "#token"), null);
    await page.unrouteAll();
    await enter(page, "wrong-token-000000");
    await says(page, "#token-status", REFUSED);
    await page.fill("#token", TOKEN);
  }
  await page.press("#token", "Enter");
  await page.locator("#query").waitFor();
  assert.equal(await page.inputValue("#token"), "");
  assert.equal(await focused(page), "query");
});

test("check 12: the states of the search view", async () => {
  const page = await signedIn();
  await says(page, "#query-hint", "In any order. The beginning of a word is enough.");
  assert.equal(await page.locator("#results").isVisible(), false);
  const before = apiRequests(page).length;
  await search(page, "   ");
  await says(page, "#search-status", "Type at least one word.");
  assert.equal(await invalid(page, "#query"), "true");
  assert.equal(await focused(page), "query");
  assert.equal(apiRequests(page).length, before);
  await page.press("#query", "a");
  assert.equal(await invalid(page, "#query"), null);

  await search(page, "  lengthy ");
  await says(page, "#results-title", 'First 50 packs for "lengthy"');
  const held = await hold(page);
  await search(page, "other");
  const route = await held();
  await says(page, "#search-status", "Searching...");
  assert.equal(await count(page), 0);
  assert.equal(await page.locator("#results").isVisible(), false);
  await json(route, 200, fakePage(1));
  await says(page, "#results-title", '1 pack for "other"');
  await says(page, "#search-status", "");
  assert.equal(await page.locator("#more").isVisible(), false);

  const cases = [
    [200, fakePage(0), 'No pack found for "odd\uFFFD". Try fewer words, or only the beginning of a word.', false],
    [400, { error: "no_words" }, "Type at least one word.", true],
    [400, { error: "query_too_long", max: 200 }, "This search is too long. Use at most 200 characters.", true],
    [400, { error: "too_many_words", max: 20 }, "This search has too many words. Use at most 20.", true],
    [400, { error: "invalid_cursor" }, SEARCH_BROKEN, false],
    [500, { error: "internal" }, SEARCH_BROKEN, false],
    [503, { error: "unavailable" }, SEARCH_BROKEN, false],
    [200, { packs: "none" }, SEARCH_BROKEN, false],
  ];
  for (const [status, body, message, refused] of cases) {
    await page.unrouteAll();
    await answerWith(page, (other) => json(other, status, body));
    await search(page, "odd\u202E");
    await says(page, "#search-status", message);
    assert.equal(await invalid(page, "#query"), refused ? "true" : null, message);
    assert.equal(await focused(page), "query");
    assert.equal(await page.locator("#results").isVisible(), false);
  }

  await page.unrouteAll();
  await answerWith(page, (other) =>
    other.fulfill({ status: 502, contentType: "text/html", body: "<h1>Bad gateway</h1>" }),
  );
  await search(page, "proxy");
  await says(page, "#search-status", SEARCH_BROKEN);
  await page.unrouteAll();
  await answerWith(page, (other) => other.abort());
  await search(page, "offline");
  await says(page, "#search-status", SEARCH_UNREACHABLE);
});

test("check 12: the states of show more", async () => {
  const page = await signedIn();
  await answerWith(page, (route) => json(route, 200, fakePage(2, "c1")));
  await search(page, "fake");
  await says(page, "#results-title", 'First 2 packs for "fake"');
  await page.unrouteAll();

  const held = await hold(page);
  await page.click("#more");
  const route = await held();
  await says(page, "#more-status", "Loading more packs...");
  assert.equal(await page.getAttribute("#more", "aria-disabled"), "true");
  const sent = apiRequests(page).length;
  // Playwright waits for aria-disabled buttons, a user does not.
  await page.click("#more", { force: true });
  assert.equal(apiRequests(page).length, sent);
  assert.equal(await focused(page), "more");
  await json(route, 200, fakePage(1, "c2", 3));
  await says(page, "#more-status", "1 more pack shown.");
  await says(page, "#results-title", 'First 3 packs for "fake"');
  // check 11, when the button stays
  assert.equal(await focusedName(page), "fake.3.tar");
  assert.equal(await page.locator("#more").isVisible(), true);
  assert.equal(await page.getAttribute("#more", "aria-disabled"), null);

  for (const fail of [
    (other) => json(other, 500, { error: "internal" }),
    (other) => json(other, 400, { error: "invalid_cursor" }),
    (other) => other.abort(),
  ]) {
    await answerWith(page, fail);
    await page.click("#more");
    await says(page, "#more-status", "Could not load more packs. Try again.");
    assert.equal(await focused(page), "more");
    assert.equal(await count(page), 3);
    await page.unrouteAll();
  }

  await answerWith(page, (other) => json(other, 200, fakePage(2, "c3", 4)));
  await page.click("#more");
  await says(page, "#more-status", "2 more packs shown.");
  await page.unrouteAll();
  await answerWith(page, (other) => json(other, 200, fakePage(0)));
  await page.click("#more");
  await says(page, "#more-status", "There are no more packs.");
  assert.equal(await page.locator("#more").isVisible(), false);
  assert.equal(await focused(page), "results-title");
});

test("check 12: a request without an answer is given up after 15 seconds", async () => {
  const page = await signedIn();
  await page.clock.install();
  await page.reload();
  const held = await hold(page);
  await search(page, "slow");
  await held();

  await page.clock.fastForward(15_000);

  await says(page, "#search-status", SEARCH_UNREACHABLE);
});

test("check 13: an old answer never replaces newer results", async () => {
  const page = await signedIn();
  const slowSearch = async () => {
    const held = await hold(page);
    await search(page, "old");
    return held();
  };
  const slowShowMore = async () => {
    await answerWith(page, (route) => json(route, 200, fakePage(2, "c1")));
    await search(page, "older");
    await says(page, "#results-title", 'First 2 packs for "older"');
    await page.unrouteAll();
    const held = await hold(page);
    await page.click("#more");
    return held();
  };
  for (const start of [slowSearch, slowShowMore]) {
    const stale = await start();
    const cancelled = page.waitForEvent("requestfailed");

    await search(page, "lengthy");
    await says(page, "#results-title", 'First 50 packs for "lengthy"');
    await cancelled;
    await json(stale, 200, fakePage(1)).catch(() => {});
    // A full round trip, so a late answer would have been handled.
    await page.click("#more");
    await says(page, "#results-title", '60 packs for "lengthy"');
    assert.equal(await count(page), 60);
  }
});

test("check 14: a policy violation would be seen", async () => {
  const page = await open();
  const seen = page.waitForEvent("console", (message) => message.text().startsWith("CSP violation"));

  await page.evaluate(() => void (new Image().src = "blocked.png"));

  await seen;
  assert.ok(problems.splice(0).length > 0);
});

const screenshots = process.env.XDCC_SCREENSHOTS;
test("screenshots", { skip: !screenshots && "XDCC_SCREENSHOTS is not set" }, async () => {
  await mkdir(screenshots, { recursive: true });
  for (const [device, viewport] of [
    ["phone", { width: 390, height: 844 }],
    ["desktop", { width: 1280, height: 800 }],
  ]) {
    for (const colorScheme of ["light", "dark"]) {
      const page = await open({ viewport, colorScheme });
      const shot = (view) =>
        page.screenshot({ path: join(screenshots, `${view}-${device}-${colorScheme}.png`) });
      await shot("token");
      await enter(page, TOKEN);
      await search(page, "made up");
      await says(page, "#results-title", '5 packs for "made up"');
      await shot("results");
    }
  }
});
