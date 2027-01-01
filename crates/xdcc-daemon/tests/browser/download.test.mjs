// Downloads in a real browser, as designed in docs/design/downloads.md.
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { once } from "node:events";
import { createReadStream } from "node:fs";
import { mkdir, mkdtemp, readFile, rm, stat, statfs } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";

import { TOKEN, asked, base, bounded, enter, expectDialog, focused, front, json, offer, open, restartDaemon, says, search, signedIn, start } from "./harness.mjs";

// A bot gives one file at a time, and stays reserved after a failure: one per download.
const FILES = {
  HtmlBot: "made up page.html",
  ExeBot: "made up setup.exe",
  AccentBot: "made up été à Noël.mkv",
  CutBot: "made up cut.bin",
  SilentBot: "made up silent.bin",
  SlowBot: "made up slow.bin",
  FullBot: "made up full.bin",
  KeptBot: "made up kept.bin",
  AbandonBot: "made up abandoned.bin",
  TabsBot: "made up tabs.bin",
  RemoveBot: "made up remove.bin",
  RoomBot: "made up room.bin",
  ExactBot: "made up exact.bin",
  HoldBot: "made up hold.bin",
  LeaveBot: "made up leave.bin",
  StayBot: "made up stay.bin",
  KeysBot: "made up keys.bin",
  ShotBot: "made up shot.bin",
  LargeBot: "made up large.bin",
  ResumeBot: "made up résumé.bin",
};

start({
  packs: {
    ExampleBot: [["45M", "Made-up.File.tar"]],
    ...Object.fromEntries(Object.entries(FILES).map(([bot, name]) => [bot, [["1M", name]]])),
  },
});

const HTTPS =
  'Downloads need HTTPS. This page was opened without it, so it can only search. Open it with HTTPS or through an SSH tunnel: see "From another machine" in the README.';
const MISSING =
  "This browser cannot store downloads, so this page can only search. Update the browser or use another one.";
const REFUSED =
  "The browser refused to store downloads, so this page can only search. If this is a private window, try a normal one.";

const notice = (page) => page.locator("#downloads-notice");

test("without a secure context the page says so and still searches", async () => {
  for (const colorScheme of ["light", "dark"]) {
    const page = await open({ viewport: { width: 320, height: 640 }, colorScheme });
    await page.goto(base.replace("127.0.0.1", "xdcc.example"));

    await says(page, "#downloads-notice", HTTPS);
    assert.equal(await notice(page).isVisible(), true);
    assert.equal(await page.locator("#token-view").isVisible(), true);

    await enter(page, TOKEN);
    await search(page, "made tar");
    await says(page, "#results-title", '1 pack for "made tar"');
    assert.equal(await notice(page).isVisible(), true);
    const overflow = await page.evaluate(
      () => document.documentElement.scrollWidth - document.documentElement.clientWidth,
    );
    assert.equal(overflow, 0);
  }
});

const broken = [
  ["getDirectory", MISSING, () => delete StorageManager.prototype.getDirectory],
  ["locks", MISSING, () => Object.defineProperty(navigator, "locks", { value: undefined })],
  ["Worker", MISSING, () => (window.Worker = undefined)],
  [
    "a refused storage",
    REFUSED,
    () => (StorageManager.prototype.getDirectory = () => Promise.reject(new DOMException("no", "SecurityError"))),
  ],
];
for (const [name, text, breakIt] of broken) {
  test(`the page says why it cannot download: ${name}`, async () => {
    const page = await signedIn();
    await page.addInitScript(breakIt);
    await page.reload();

    await says(page, "#downloads-notice", text);
    assert.equal(await notice(page).isVisible(), true);
    await search(page, "made tar");
    await says(page, "#results-title", '1 pack for "made tar"');
    assert.equal(await control(page, "Download").count(), 0);
  });
}

test("on loopback the storage opens without a notice", async () => {
  const page = await open();

  await page.waitForFunction(async () => {
    const root = await navigator.storage.getDirectory();
    return root.getDirectoryHandle("xdcc-downloads").then(
      () => true,
      () => false,
    );
  });
  assert.equal(await notice(page).isVisible(), false);
});

const MIB = 1024 * 1024;
const DELETED = "The partial file was deleted.";
const WAITING = "Asking the bot for the file. The answer can take 2 minutes. Keep this page open.";
const RUNNING = "Downloading. Keep this page open: closing it stops the download, and the partial file is lost.";
const COMPLETE =
  "Complete. Save it to keep it: the browser may delete its copy. Saving needs the same room again on your disk.";
const ASKED =
  "The browser was asked to save this file. This page cannot see when it is done: look at the downloads of the browser, and keep this page open until then.";
const GONE = "This file is no longer in the browser storage. Another tab or the browser may have removed it.";
const CUT = `The connection closed before the end of the file. This page cannot know why: it can be the bot, the daemon or your connection. The logs of the daemon may say more. ${DELETED}`;
const UNREACHABLE = "Cannot reach the daemon, or it stopped before answering. Check your connection and try again.";
const UNKNOWN = "The daemon could not start the download. Try again. If it continues, check the logs of the daemon.";
const NO_SIZE =
  "The size of the file is missing, so this page could not tell if it is complete. If the daemon is behind a proxy, turn off its compression for downloads.";

const RESULT = "#packs .state";
const ENTRY = "#entries li:first-child .state";
// By its text: the accessible name goes on with the name of the file.
const control = (page, text) => page.locator("button:visible", { hasText: new RegExp(`^${text}$`) });
const press = (page, text) => control(page, text).click();

/** As a real bot does, it goes on: the daemon sees that the page gave up when it next writes. */
function keepSending(socket, length) {
  let sent = 0;
  const send = () => {
    while (sent < length && !socket.destroyed) {
      sent += MIB;
      if (!socket.write(bytes(MIB))) return void socket.once("drain", send);
    }
  };
  send();
}

/** Signs in and finds the pack of `words`. */
async function found(words, options) {
  const page = await open(options);
  await enter(page, TOKEN);
  await search(page, words);
  await says(page, "#results-title", `1 pack for "${words}"`);
  return page;
}

/** Reloads, and leaves although the page warns. */
async function reloadAnyway(page) {
  const opened = expectDialog(page);
  const reloaded = page.reload();
  await (await opened).accept();
  await reloaded;
}

/** The names and sizes of the stored files. */
const files = (page) =>
  page.evaluate(async () => {
    const root = await navigator.storage.getDirectory();
    const directory = await root.getDirectoryHandle("xdcc-downloads");
    const sizes = {};
    for await (const [name, handle] of directory.entries()) sizes[name] = (await handle.getFile()).size;
    return sizes;
  });

const hasBytes = (page, least) =>
  page.waitForFunction(async (least) => {
    const root = await navigator.storage.getDirectory();
    const directory = await root.getDirectoryHandle("xdcc-downloads");
    for await (const handle of directory.values()) {
      if ((await handle.getFile()).size >= least) return true;
    }
    return false;
  }, least);

const sha256 = (data) => createHash("sha256").update(data).digest("hex");

/** Bytes that differ from one block to the next, so that a misplaced one changes the hash. */
function bytes(length, from = 0) {
  const data = Buffer.alloc(length);
  for (let at = 0; at + 4 <= length; at += 4) data.writeUInt32LE((from + at) >>> 0, at);
  return data;
}

async function saved(page) {
  const [download] = await Promise.all([page.waitForEvent("download"), press(page, "Save to disk")]);
  return { name: download.suggestedFilename(), data: await readFile(await bounded(download.path(), "the saved file")) };
}

for (const [bot, words, content, persistent] of [
  ["HtmlBot", "made up page", Buffer.from("<script>alert(1)</script>\n".repeat(8000)), true],
  ["ExeBot", "made up setup", bytes(300_000), false],
  ["AccentBot", "made up été", bytes(200_000), false],
]) {
  test(`a saved file has the bytes and the name the bot sent: ${FILES[bot]}`, async (t) => {
    const profile = persistent ? await mkdtemp(join(tmpdir(), "xdcc-profile-")) : undefined;
    if (profile) t.after(() => rm(profile, { recursive: true, force: true }));
    const page = await found(words, { profile });
    const half = content.length / 2;
    const connected = offer(bot, FILES[bot], content.length);
    await press(page, "Download");
    await says(page, ENTRY, WAITING);
    const socket = await connected;
    socket.write(content.subarray(0, half));

    await says(page, ENTRY, RUNNING);
    await says(page, RESULT, RUNNING);
    await hasBytes(page, 1);
    socket.end(content.subarray(half));
    await says(page, ENTRY, COMPLETE);
    await says(page, RESULT, COMPLETE);
    await says(
      page,
      "#entries dd",
      `${Math.round((content.length / 1024) * 10) / 10} KB (${content.length.toLocaleString("en-GB")} bytes)`,
    );

    const stored = await files(page);
    const [record, data] = Object.keys(stored).sort((a) => (a.endsWith(".json") ? -1 : 1));
    assert.equal(record, `${data}.json`);
    assert.equal(stored[data], content.length);
    const text = await page.evaluate(async (name) => {
      const root = await navigator.storage.getDirectory();
      const directory = await root.getDirectoryHandle("xdcc-downloads");
      return (await (await directory.getFileHandle(name)).getFile()).text();
    }, record);
    const { started, ...rest } = JSON.parse(text);
    assert.deepEqual(rest, { name: FILES[bot], size: content.length, network: "example", bot, number: 1 });
    assert.ok(started > 0 && !text.includes(TOKEN));

    const pages = page.context().pages().length;
    const file = await saved(page);
    assert.equal(file.name, FILES[bot]);
    assert.equal(sha256(file.data), sha256(content));
    await says(page, ENTRY, ASKED);
    assert.equal(page.context().pages().length, pages);

    await press(page, "Show in Downloads");
    assert.equal(await page.evaluate(() => document.activeElement.matches("#entries li")), true);

    await page.evaluate(async (name) => {
      const root = await navigator.storage.getDirectory();
      await (await root.getDirectoryHandle("xdcc-downloads")).removeEntry(name);
    }, data);
    await press(page, "Save to disk");
    await says(page, ENTRY, GONE);
    await says(page, RESULT, GONE);
    await press(page, "Dismiss");
    await says(page, "#downloads-note", "No downloads in this browser.");
    await says(page, RESULT, "");
    await control(page, "Download").waitFor();
    // Its files are on the disk until the profile goes.
    if (persistent) await page.context().close();
  });
}

test("a cut transfer is never complete and leaves no file", async () => {
  const page = await found("made up cut");
  const connected = offer("CutBot", FILES.CutBot, MIB);
  await press(page, "Download");
  const socket = await connected;
  socket.write(bytes(MIB / 2));
  await hasBytes(page, 1);

  socket.destroy();

  await says(page, ENTRY, CUT);
  await says(page, RESULT, CUT);
  assert.deepEqual(await files(page), {});
  assert.equal(await control(page, "Save to disk").count(), 0);
});

/** Runs `code` in each worker, before the script of the page. */
const inWorker = (page, code) =>
  page.route("**/download.js", async (route) => {
    const response = await route.fetch();
    await route.fulfill({ response, body: `${code}\n${await response.text()}` });
  });

test("180 seconds without a byte or an answer end a download", async () => {
  const page = await found("made up silent");
  // The limit is short once the daemon has answered, or from the start.
  const short = (from) => `let limit = ${from};
    const timer = setTimeout, ask = fetch;
    self.setTimeout = (run, delay) => timer(run, delay === 180000 ? limit : delay);
    self.fetch = (...request) => ask(...request).then((response) => ((limit = 200), response));`;
  await inWorker(page, short(180000));
  const connected = offer("SilentBot", FILES.SilentBot, MIB);
  await press(page, "Download");
  (await connected).write(bytes(MIB / 2));
  await says(page, ENTRY, CUT);
  assert.deepEqual(await files(page), {});

  await page.unrouteAll();
  await inWorker(page, short(200));
  await page.route("**/api/download*", () => {});
  await press(page, "Download");
  await says(page, ENTRY, UNREACHABLE);
});

test("a slow disk slows the bot down", async () => {
  const page = await found("made up slow");
  await inWorker(
    page,
    `const write = FileSystemSyncAccessHandle.prototype.write;
    let held = false;
    FileSystemSyncAccessHandle.prototype.write = function (...given) {
      if (!held) {
        held = true;
        const gate = new XMLHttpRequest();
        gate.open("GET", "gate", false);
        gate.send();
      }
      return write.apply(this, given);
    };`,
  );
  let release;
  const gate = new Promise((caught) => page.route("**/gate", caught));
  void gate.then((route) => (release = () => route.fulfill({ body: "" })));
  const length = 64 * MIB;
  const hash = createHash("sha256");
  const connected = offer("SlowBot", FILES.SlowBot, length);
  await press(page, "Download");
  const socket = await connected;
  const sending = (async () => {
    for (let at = 0; at < length; at += MIB) {
      const block = bytes(MIB, at);
      hash.update(block);
      if (!socket.write(block)) await once(socket, "drain");
    }
    socket.end();
  })();
  await bounded(gate, "the first write");

  // The count stands still over many round trips to the daemon.
  let acked = 0;
  for (let still = 0; still < 100; still += 1) {
    await fetch(`${base}/api/token`, {
      headers: { Authorization: `Bearer ${TOKEN}` },
      signal: AbortSignal.timeout(10_000),
    });
    if (socket.acked !== acked) [acked, still] = [socket.acked, 0];
  }
  assert.ok(acked < length / 2, `${acked} bytes received`);

  await release();
  await bounded(sending, "the bot to send everything");
  await says(page, ENTRY, COMPLETE);
  const file = await saved(page);
  assert.equal(sha256(file.data), hash.digest("hex"));
});

test("a full storage ends the download and stops the bot", async () => {
  const page = await found("made up full");
  const length = 64 * MIB;
  const connected = offer("FullBot", FILES.FullBot, length);
  await press(page, "Download");
  const socket = await connected;
  socket.write(bytes(MIB));
  await hasBytes(page, MIB / 2);
  const session = await page.context().newCDPSession(page);
  await session.send("Storage.overrideQuotaForOrigin", { origin: base, quotaSize: 2 * MIB });
  // The daemon may reset it, which `once` would take for a failure.
  const closed = new Promise((done) => socket.once("close", done));

  keepSending(socket, length / 2);

  await says(
    page,
    ENTRY,
    `The browser storage is full. Remove stored files from the browser, or free some space on this disk. ${DELETED}`,
  );
  await bounded(closed, "the bot connection to close");
  assert.deepEqual(await files(page), {});
});

test("each failure has its text", async () => {
  const page = await found("made up file");
  const refusal = (status, error, text, more) => [(route) => json(route, status, { error, ...more }), text];
  const cases = [
    refusal(400, "invalid_pack", "The daemon cannot read this request. Search again and retry."),
    refusal(404, "unknown_pack", "This pack is no longer in the index. Search again."),
    refusal(
      409,
      "bot_busy",
      "This bot is busy with another download, or a request to it was given up less than 30 seconds ago. Each bot sends one file at a time. Try again later.",
    ),
    refusal(502, "bot_offline", "The bot is not on the network. Try again later, or choose another bot."),
    refusal(502, "no_such_pack", "The bot says that this pack does not exist. Its list may have changed."),
    refusal(
      502,
      "bot_queued",
      "The bot has no free place and put the request in its queue. The daemon cannot wait there, so it left the queue. Try again later.",
    ),
    refusal(502, "bot_refused", "The request was refused. Try again later, or choose another bot."),
    refusal(502, "offer_refused", "The bot offered the file in a way that the daemon does not support. Choose another bot."),
    refusal(502, "address_refused", "The bot gave a private address, and the daemon does not connect to those. Choose another bot."),
    refusal(502, "transfer_failed", "The daemon could not get the file from the bot. Wait 30 seconds and try again, or choose another bot."),
    refusal(503, "network_down", "The daemon is not connected to this network. Try again in a few minutes."),
    refusal(503, "too_many_downloads", "The daemon already runs 8 downloads, its limit. Wait until one ends.", { max: 8 }),
    refusal(503, "too_many_downloads", "The daemon already runs as many downloads as it can.", { max: "8" }),
    refusal(503, "unavailable", "The index is too busy to answer. Try again."),
    refusal(504, "bot_silent", "The bot did not offer the file within 60 seconds. Wait 30 seconds and try again, or choose another bot."),
    refusal(500, "internal", UNKNOWN),
    refusal(502, "made_up_code", UNKNOWN),
    refusal(502, "constructor", UNKNOWN),
    // Codes the page has for what it sees itself.
    ...["401", "unreachable", "no_size", "cut", "full", "write", "no_room", "no_exact_room"].map((code) => refusal(502, code, UNKNOWN)),
    [(route) => route.fulfill({ status: 502, contentType: "text/html", body: "<h1>Bad gateway</h1>" }), UNKNOWN],
    [(route) => route.abort(), UNREACHABLE],
    [(route) => route.fulfill({ status: 200, headers: { "Content-Encoding": "identity" }, body: "abc" }), NO_SIZE],
  ];
  for (const [answer, text] of cases) {
    await page.route("**/api/download*", answer);
    await press(page, "Download");
    await says(page, ENTRY, text);
    await says(page, RESULT, text);
    assert.equal(await page.locator("#entries li").count(), 1);
    await page.unrouteAll();
  }

  await page.route("**/api/download*", (route) =>
    json(route, 502, { error: "bot_refused", message: "<img src=x>\u202Eslots" }),
  );
  await press(page, "Download");
  await says(page, "#entries .answer", 'Received from IRC: "<img src=x>\uFFFDslots"');
  assert.equal(await page.locator("#entries img, #packs img").count(), 0);
  await page.unrouteAll();

  await inWorker(
    page,
    `FileSystemSyncAccessHandle.prototype.write = () => { throw new DOMException("no", "InvalidStateError"); };`,
  );
  await page.route("**/api/download*", (route) => route.fulfill({ status: 200, body: "abc" }));
  await press(page, "Download");
  await says(page, ENTRY, `The browser could not write the file. ${DELETED}`);
  assert.equal(await page.locator("#entries .answer").isVisible(), false);
  assert.deepEqual(await files(page), {});
  await page.unrouteAll();

  await page.route("**/api/download*", (route) => json(route, 401, { error: "invalid_token" }));
  await press(page, "Download");
  await says(page, ENTRY, "The daemon no longer accepts this token. Enter it again, then start the download again.");
  await says(page, "#token-status", "The daemon no longer accepts this token. Enter it again.");
  assert.equal(await page.locator("#downloads").isVisible(), true);
});

const INCOMPLETE = "Incomplete downloads from an earlier visit were deleted.";

const storedNames = (page) =>
  page.evaluate(async () => {
    const root = await navigator.storage.getDirectory();
    const directory = await root.getDirectoryHandle("xdcc-downloads");
    const names = [];
    for await (const name of directory.keys()) names.push(name);
    return names.sort();
  });

test("a complete file is still there after a reload, without the token", async () => {
  const page = await found("made up kept");
  const content = bytes(200_000);
  const connected = offer("KeptBot", FILES.KeptBot, content.length);
  await press(page, "Download");
  (await connected).end(content);
  await says(page, ENTRY, COMPLETE);
  const texts = await page.evaluate(async () => {
    const root = await navigator.storage.getDirectory();
    const directory = await root.getDirectoryHandle("xdcc-downloads");
    const all = [];
    for await (const handle of directory.values()) all.push(await (await handle.getFile()).text());
    return all;
  });
  assert.equal(texts.length, 2);
  assert.ok(texts.every((text) => !text.includes(TOKEN)));

  await press(page, "Forget token");
  await page.reload();

  await says(page, ENTRY, COMPLETE);
  assert.equal(await page.locator("#token-view").isVisible(), true);
  await says(page, "#entries .name", FILES.KeptBot);
  await says(page, "#entries dd", "195.3 KB (200,000 bytes)");
  await says(page, "#downloads-note", "");
  const file = await saved(page);
  assert.equal(file.name, FILES.KeptBot);
  assert.equal(sha256(file.data), sha256(content));
});

test("the partial file of a closed page is deleted and said so", async () => {
  const page = await found("made up abandoned");
  const connected = offer("AbandonBot", FILES.AbandonBot, MIB);
  await press(page, "Download");
  (await connected).write(bytes(MIB / 2));
  await hasBytes(page, 1);

  await reloadAnyway(page);

  await says(page, "#downloads-note", INCOMPLETE);
  assert.deepEqual(await storedNames(page), []);
  assert.equal(await page.locator("#entries li").count(), 0);
});

const id = (n) => `00000000-0000-4000-8000-00000000000${n}`;

/** A tab that opens on the storage holding `files`. A record of `unreadable` is a directory. */
async function seeded(files, unreadable) {
  const page = await open();
  // A page of the same origin that does not run the script, so nothing cleans up meanwhile.
  await page.goto(`${base}/page.css`);
  await page.evaluate(
    async ([files, unreadable]) => {
      const root = await navigator.storage.getDirectory();
      const directory = await root.getDirectoryHandle("xdcc-downloads", { create: true });
      for (const [name, text] of files) {
        const writable = await (await directory.getFileHandle(name, { create: true })).createWritable();
        await writable.write(text);
        await writable.close();
      }
      // A record that is a directory can be neither absent nor malformed.
      if (unreadable) await directory.getDirectoryHandle(`${unreadable}.json`, { create: true });
    },
    [files, unreadable],
  );
  return page;
}

test("only complete files are offered, newest first, and what cannot be read stays", async () => {
  const record = (name, started, more) =>
    JSON.stringify({ name, size: 3, network: "example", bot: "ExampleBot", number: 1, started, ...more });
  const page = await seeded(
    [
      [id(1), "abc"],
      [`${id(1)}.json`, record("older.bin", 1000)],
      [id(2), "abc"],
      [`${id(2)}.json`, record("<img src=x>\u202Enewer.bin", 2000)],
      [id(3), "abc"],
      [`${id(3)}.json`, "{not json"],
      [id(4), "ab"],
      [`${id(4)}.json`, record("wrong-size.bin", 3000)],
      [id(5), "abc"],
      [`${id(5)}.json`, record("bad-field.bin", 4000, { number: "1" })],
      [`${id(6)}.json`, record("no-data.bin", 5000)],
      [id(7), "abc"],
    ],
    id(7),
  );

  await page.goto(base);

  await says(page, "#downloads-note", INCOMPLETE);
  const kept = [id(1), `${id(1)}.json`, id(2), `${id(2)}.json`, id(7), `${id(7)}.json`];
  await page.waitForFunction(async (count) => {
    const root = await navigator.storage.getDirectory();
    const directory = await root.getDirectoryHandle("xdcc-downloads");
    let found = 0;
    for await (const _ of directory.keys()) found += 1;
    return found === count;
  }, kept.length);
  assert.deepEqual(await storedNames(page), kept);
  await page.locator("#entries li").nth(1).waitFor();
  assert.deepEqual(await page.locator("#entries .name").allTextContents(), ["<img src=x>\uFFFDnewer.bin", "older.bin"]);
  assert.equal(await page.locator("#entries img").count(), 0);
});

test("a second tab does not break a download, and lists the file once it is complete", async () => {
  const page = await found("made up tabs");
  const content = bytes(MIB);
  const connected = offer("TabsBot", FILES.TabsBot, content.length);
  await press(page, "Download");
  const socket = await connected;
  socket.write(content.subarray(0, MIB / 2));
  await hasBytes(page, 1);

  const other = await page.context().newPage();
  await other.goto(base);
  // It waits for the lock of the download.
  await other.waitForFunction(async () => (await navigator.locks.query()).pending.length === 1);
  socket.end(content.subarray(MIB / 2));

  await says(page, ENTRY, COMPLETE);
  await says(other, ENTRY, COMPLETE);
  await says(other, "#downloads-note", "");
  assert.equal((await storedNames(other)).length, 2);
});

const REMOVAL = (name, bytes) =>
  `${name} will be deleted from the browser. This cannot be undone. If you saved it, first check that the browser has finished, and that the file on your disk has ${bytes} bytes.`;
const dialog = (page) => page.locator("#remove-dialog");
const focusedText = (page) => page.evaluate(() => document.activeElement.textContent);

test("removing asks first, then leaves no file", async () => {
  const page = await found("made up remove");
  const connected = offer("RemoveBot", FILES.RemoveBot, 200_000);
  await press(page, "Download");
  (await connected).end(bytes(200_000));
  await says(page, ENTRY, COMPLETE);
  await saved(page);
  await page.evaluate(() => {
    const revoke = URL.revokeObjectURL;
    window.revoked = [];
    URL.revokeObjectURL = (url) => (window.revoked.push(url), revoke(url));
  });

  for (const keep of [() => press(page, "Keep"), () => page.keyboard.press("Escape")]) {
    await press(page, "Remove from browser");
    await says(page, "#remove-text", REMOVAL(FILES.RemoveBot, "200,000"));
    assert.equal(await focusedText(page), "Keep");

    await keep();

    assert.equal(await dialog(page).isVisible(), false);
    assert.equal(await focusedText(page), "Remove from browser");
    assert.equal((await storedNames(page)).length, 2);
  }

  await press(page, "Remove from browser");
  await press(page, "Remove");

  await says(page, "#downloads-note", "No downloads in this browser.");
  assert.deepEqual(await storedNames(page), []);
  assert.equal(await page.locator("#entries li").count(), 0);
  await says(page, RESULT, "");
  await control(page, "Download").waitFor();
  assert.match(await page.evaluate(() => window.revoked.join()), /^blob:/);
});

const oneStored = async () => {
  const record = { name: "kept.bin", size: 3, network: "example", bot: "ExampleBot", number: 1, started: 1 };
  const page = await seeded([
    [id(1), "abc"],
    [`${id(1)}.json`, JSON.stringify(record)],
  ]);
  await page.goto(base);
  await says(page, ENTRY, COMPLETE);
  await says(page, "#downloads-status", "");
  return page;
};

const confirmRemoval = async (page) => {
  await press(page, "Remove from browser");
  await press(page, "Remove");
};

test("removing takes the lock of the file", async () => {
  const page = await oneStored();
  await page.evaluate(
    (name) =>
      new Promise((locked) => {
        void navigator.locks.request(name, () => new Promise((release) => locked((window.release = release))));
      }),
    id(1),
  );

  await confirmRemoval(page);

  await page.waitForFunction(async () => (await navigator.locks.query()).pending.length === 1);
  assert.equal((await storedNames(page)).length, 2);
  await page.evaluate(() => window.release());
  await says(page, "#downloads-note", "No downloads in this browser.");
  assert.deepEqual(await storedNames(page), []);
});

test("a file another tab removed is gone", async () => {
  const page = await oneStored();
  await page.evaluate(async (name) => {
    const root = await navigator.storage.getDirectory();
    const directory = await root.getDirectoryHandle("xdcc-downloads");
    await directory.removeEntry(name);
    await directory.removeEntry(`${name}.json`);
  }, id(1));

  await confirmRemoval(page);

  await says(page, ENTRY, GONE);
  assert.equal(await control(page, "Remove from browser").count(), 0);
  await control(page, "Dismiss").waitFor();
});

test("a file the browser cannot delete keeps its entry", async () => {
  const page = await oneStored();
  await page.evaluate(() => {
    FileSystemDirectoryHandle.prototype.removeEntry = () =>
      Promise.reject(new DOMException("no", "NoModificationAllowedError"));
  });

  await confirmRemoval(page);

  await says(page, ENTRY, "The browser could not remove this file. Another tab may be using it. Try again.");
  assert.equal((await storedNames(page)).length, 2);
  await control(page, "Remove from browser").waitFor();
});

// The data is closed by then: nothing of it may stay without its record.
test("a record that cannot be written leaves no file", async () => {
  const page = await found("made up file");
  await page.route("**/api/download*", (route) => route.fulfill({ status: 200, body: "abc" }));
  const full = `The browser storage is full. Remove stored files from the browser, or free some space on this disk. ${DELETED}`;
  const quota = `throw new DOMException("no", "QuotaExceededError");`;
  for (const [method, condition] of [
    // The record has no handle yet.
    ["FileSystemFileHandle.prototype.createSyncAccessHandle", `this.name.endsWith(".json")`],
    ["FileSystemSyncAccessHandle.prototype.write", `new TextDecoder().decode(given[0]).startsWith("{")`],
  ]) {
    await inWorker(
      page,
      `const real = ${method};
      ${method} = function (...given) {
        if (${condition}) ${quota}
        return real.apply(this, given);
      };`,
    );
    await press(page, "Download");
    await says(page, ENTRY, full);
    assert.deepEqual(await files(page), {});
    await page.unroute("**/download.js");
  }
});

/** The browser reports `free` bytes of room to the workers made from now on. */
const room = (page, free) =>
  inWorker(page, `StorageManager.prototype.estimate = async () => ({ quota: ${free}, usage: 0 });`);
const downloadRequests = (page) => page.requests.filter((url) => url.includes("/api/download"));
const noRoom = (size, free) =>
  `Not enough room in the browser. This file needs about ${size}, and the browser reports about ${free} left. Nothing was asked of the bot. Remove stored files from the browser, or free some space on this disk.`;

test("a file that does not fit is not asked of the bot", async () => {
  const page = await found("made up room");
  await room(page, 1000);

  await press(page, "Download");

  await says(page, ENTRY, noRoom("1 MB", "1 KB"));
  await says(page, RESULT, noRoom("1 MB", "1 KB"));
  assert.deepEqual(downloadRequests(page), []);
  assert.ok(!asked.includes("RoomBot"));
  assert.deepEqual(await files(page), {});
});

test("a larger exact size stops the bot", async () => {
  const page = await found("made up exact");
  await room(page, 2 * MIB);
  const length = 8 * MIB;
  const connected = offer("ExactBot", FILES.ExactBot, length);
  await press(page, "Download");
  const socket = await connected;
  const closed = new Promise((done) => socket.once("close", done));

  keepSending(socket, length / 2);

  await says(
    page,
    ENTRY,
    `Not enough room in the browser. This file has 8 MB, and the browser reports about 2 MB left. The download was stopped. Remove stored files from the browser, or free some space on this disk.`,
  );
  await bounded(closed, "the bot connection to close");
  assert.equal(downloadRequests(page).length, 1);
  assert.deepEqual(await files(page), {});
});

test("what a running download still has to write is not free", async () => {
  const page = await signedIn();
  await page.addInitScript(() => {
    window.Worker = class extends Worker {
      constructor(url) {
        super(url);
        this.addEventListener("message", ({ data }) => (window.written = data.written ?? window.written));
      }
    };
  });
  await page.reload();
  await search(page, "made up hold");
  await says(page, "#results-title", '1 pack for "made up hold"');
  // Each write is then a second after the last one, so each is reported.
  await inWorker(page, `let now = 0; Date.now = () => (now += 1000);`);
  const connected = offer("HoldBot", FILES.HoldBot, 4 * MIB);
  await press(page, "Download");
  const socket = await connected;
  socket.write(bytes(1000));
  await says(page, ENTRY, RUNNING);
  await page.unrouteAll();
  await room(page, 2 * MIB);

  await search(page, "made up room");
  await says(page, "#results-title", '1 pack for "made up room"');
  await press(page, "Download");
  await says(page, ENTRY, noRoom("1 MB", "0 KB"));

  socket.write(bytes(3 * MIB));
  await page.waitForFunction((least) => window.written >= least, 3 * MIB);
  await page.route("**/api/download*", () => {});
  await press(page, "Download");
  await says(page, ENTRY, WAITING);
});

test("the room is checked only when it can be, and the browser is asked once to keep the files", async () => {
  const page = await found("made up file");
  await page.evaluate(() => {
    window.persisted = 0;
    StorageManager.prototype.persist = async () => (window.persisted += 1) > 0;
  });
  await inWorker(page, `StorageManager.prototype.estimate = () => new Promise(() => {});`);
  await press(page, "Download");
  await says(page, ENTRY, "Checking the room in the browser.");
  await says(page, RESULT, "Checking the room in the browser.");
  await control(page, "Show in Downloads").waitFor();

  await page.unrouteAll();
  await inWorker(page, `StorageManager.prototype.estimate = async () => { throw new Error("no estimate"); };`);
  await page.route("**/api/download*", (route) => route.fulfill({ status: 200, body: "abc" }));
  await search(page, "made up file");
  await says(page, "#results-title", '1 pack for "made up file"');
  await press(page, "Download");

  await says(page, ENTRY, COMPLETE);
  assert.equal(await page.evaluate(() => window.persisted), 1);
});

test("an unknown announced size is not refused before asking", async () => {
  const page = await signedIn();
  await page.route("**/api/packs**", (route) =>
    json(route, 200, {
      packs: [{ network: "example", bot: "ExampleBot", number: 1, file_name: "sizeless", approximate_size: 0, last_seen: 0 }],
      next: null,
    }),
  );
  await search(page, "sizeless");
  await room(page, 0);
  await page.route("**/api/download*", (route) => route.fulfill({ status: 200, body: "abc" }));

  await press(page, "Download");

  await says(
    page,
    ENTRY,
    `Not enough room in the browser. This file has 0 KB, and the browser reports about 0 KB left. The download was stopped. Remove stored files from the browser, or free some space on this disk.`,
  );
});

const warns = (page) =>
  page.evaluate(() => !window.dispatchEvent(new Event("beforeunload", { cancelable: true })));

/** Tries to close the tab, then stays. */
async function leave(page) {
  const opened = expectDialog(page);
  await page.close({ runBeforeUnload: true });
  const dialog = await opened;
  assert.equal(dialog.type(), "beforeunload");
  await dialog.dismiss();
}

test("leaving is warned about while a download waits and runs, not before or after", async () => {
  const page = await found("made up leave");
  assert.equal(await warns(page), false);
  const connected = offer("LeaveBot", FILES.LeaveBot, MIB);
  await press(page, "Download");
  await says(page, ENTRY, WAITING);
  await leave(page);

  const socket = await connected;
  socket.write(bytes(MIB / 2));
  await says(page, ENTRY, RUNNING);
  await leave(page);

  socket.end(bytes(MIB / 2, MIB / 2));
  await says(page, ENTRY, COMPLETE);
  assert.equal(await warns(page), false);
  // A dialog here would fail the test.
  const closed = page.waitForEvent("close");
  await page.close({ runBeforeUnload: true });
  await closed;
});

test("leaving is warned about during the room check, not after a failure", async () => {
  const page = await found("made up file");
  await inWorker(page, `StorageManager.prototype.estimate = () => new Promise(() => {});`);
  await press(page, "Download");
  await says(page, ENTRY, "Checking the room in the browser.");
  assert.equal(await warns(page), true);

  await reloadAnyway(page);
  await page.unrouteAll();
  await page.route("**/api/download*", (route) => json(route, 500, { error: "internal" }));
  await search(page, "made up file");
  await says(page, "#results-title", '1 pack for "made up file"');
  await press(page, "Download");
  await says(page, ENTRY, UNKNOWN);
  assert.equal(await warns(page), false);
});

test("forgetting or losing the token and searching again leave a download running", async () => {
  const page = await found("made up stay");
  const connected = offer("StayBot", FILES.StayBot, MIB);
  await press(page, "Download");
  const socket = await connected;
  socket.write(bytes(MIB / 2));
  await says(page, ENTRY, RUNNING);

  await press(page, "Forget token");
  await says(
    page,
    "#token-status",
    "Token forgotten in this tab. Running downloads continue, and files stay in this browser until you remove them.",
  );
  await enter(page, TOKEN);
  await search(page, "made up file");
  await says(page, "#results-title", '1 pack for "made up file"');
  await page.route("**/api/packs**", (route) => json(route, 401, { error: "invalid_token" }));
  await search(page, "made up stay");
  await says(page, "#token-status", "The daemon no longer accepts this token. Enter it again.");
  await says(page, ENTRY, RUNNING);

  socket.end(bytes(MIB / 2, MIB / 2));
  await says(page, ENTRY, COMPLETE);
});

/** Where the focus is, which must show. */
async function focusIsOn(page, expected) {
  const [node, outline] = await page.evaluate(() => {
    const active = document.activeElement;
    const style = getComputedStyle(active);
    return [
      active.getAttribute("aria-label") ?? (active.id || active.tagName),
      `${style.outlineStyle} ${style.outlineWidth}`,
    ];
  });
  assert.equal(node, expected);
  assert.equal(outline, "solid 3px", expected);
}

test("with the keyboard only, and each change of state said once", async () => {
  const page = await found("made up keys");
  const press = (key) => page.keyboard.press(key);
  const name = FILES.KeysBot;
  await page.evaluate(() => {
    window.said = [];
    const status = document.querySelector("#downloads-status");
    new MutationObserver(() => window.said.push(status.textContent)).observe(status, { childList: true });
  });
  const connected = offer("KeysBot", name, 200_000);

  await press("Tab");
  await focusIsOn(page, `Download ${name}`);
  await press("Enter");
  await focusIsOn(page, `Show in Downloads ${name}`);
  await says(page, ENTRY, WAITING);
  const socket = await connected;
  socket.write(bytes(100_000));
  await says(page, ENTRY, RUNNING);
  socket.end(bytes(100_000, 100_000));
  await says(page, ENTRY, COMPLETE);
  await focusIsOn(page, `Show in Downloads ${name}`);
  assert.deepEqual(
    await page.evaluate(() => window.said),
    ["Checking the room in the browser.", WAITING, RUNNING, COMPLETE].map((text) => `${name}: ${text}`),
  );

  await press("Enter");
  await focusIsOn(page, "LI");
  await press("Tab");
  await focusIsOn(page, `Save to disk ${name}`);
  await Promise.all([page.waitForEvent("download"), press("Enter")]);
  await says(page, "#downloads-status", `${name}: ${ASKED}`);
  await press("Tab");
  await focusIsOn(page, `Remove from browser ${name}`);
  await press("Enter");
  assert.equal(await focused(page), "keep");
  await press("Enter");
  await focusIsOn(page, `Remove from browser ${name}`);
  await press("Enter");
  await press("Tab");
  await press("Enter");
  await says(page, "#downloads-note", "No downloads in this browser.");
  await focusIsOn(page, "downloads-title");
  assert.equal(await page.locator("#show-downloads").isVisible(), false);

  await page.route("**/api/download*", (route) =>
    json(route, 502, { error: "bot_refused", message: "All slots busy" }),
  );
  await control(page, "Download").focus();
  await press("Enter");
  const refused = "The request was refused. Try again later, or choose another bot.";
  await says(page, "#downloads-status", `${name}: ${refused} Received from IRC: "All slots busy"`);
  await page.locator("#query").focus();
  await press("Shift+Tab");
  await press("Shift+Tab");
  assert.equal(await page.textContent("#show-downloads"), "Downloads (1)");
  await focusIsOn(page, "show-downloads");
  await press("Enter");
  await focusIsOn(page, "downloads-title");
  await press("Tab");
  await focusIsOn(page, `Dismiss ${name}`);
  await press("Enter");
  await focusIsOn(page, "downloads-title");
});

test("the focus stays on the entry when its button goes", async () => {
  const page = await oneStored();
  await page.evaluate(async (name) => {
    const root = await navigator.storage.getDirectory();
    await (await root.getDirectoryHandle("xdcc-downloads")).removeEntry(name);
  }, id(1));
  await control(page, "Save to disk").focus();

  await page.keyboard.press("Enter");

  await says(page, ENTRY, GONE);
  await focusIsOn(page, "LI");
});

const LONG = `${"n".repeat(396)}.mkv`;

test("a name of 400 characters causes no sideways scrolling at 320px", async () => {
  for (const colorScheme of ["light", "dark"]) {
    const record = { name: LONG, size: 3, network: "example", bot: "b".repeat(100), number: 1, started: 1 };
    const page = await seeded([
      [id(1), "abc"],
      [`${id(1)}.json`, JSON.stringify(record)],
    ]);
    await page.setViewportSize({ width: 320, height: 640 });
    await page.emulateMedia({ colorScheme });
    await page.goto(base);
    await says(page, ENTRY, COMPLETE);
    const overflow = (selector) =>
      page.$eval(selector, (node) => node.scrollWidth - node.clientWidth);
    assert.equal(await overflow("html"), 0);

    await press(page, "Remove from browser");

    assert.equal(await overflow("html"), 0);
    assert.equal(await overflow("#remove-dialog"), 0);
  }
});

const screenshots = process.env.XDCC_SCREENSHOTS;
test("screenshots of the downloads", { skip: !screenshots && "XDCC_SCREENSHOTS is not set" }, async () => {
  await mkdir(screenshots, { recursive: true });
  const record = { name: "Made-up.Show.S01E01.720p.mkv", size: 3, network: "example", bot: "ExampleBot", number: 2 };
  const page = await seeded([
    [id(1), "abc"],
    [`${id(1)}.json`, JSON.stringify({ ...record, started: 1 })],
  ]);
  await page.goto(base);
  await enter(page, TOKEN);
  await search(page, "made up file");
  await page.route("**/api/download*", (route) =>
    json(route, 502, { error: "bot_refused", message: "All slots busy, try again later" }),
  );
  await press(page, "Download");
  await says(page, ENTRY, "The request was refused. Try again later, or choose another bot.");
  await page.unrouteAll();
  await search(page, "made up shot");
  await says(page, "#results-title", '1 pack for "made up shot"');
  const connected = offer("ShotBot", FILES.ShotBot, MIB);
  await press(page, "Download");
  (await connected).write(bytes(MIB / 2));
  await says(page, ENTRY, RUNNING);

  for (const [device, viewport] of [
    ["phone", { width: 390, height: 844 }],
    ["desktop", { width: 1280, height: 800 }],
  ]) {
    for (const colorScheme of ["light", "dark"]) {
      await page.setViewportSize(viewport);
      await page.emulateMedia({ colorScheme });
      const path = (view) => join(screenshots, `${view}-${device}-${colorScheme}.png`);
      await page.screenshot({ path: path("downloads"), fullPage: true });
      await press(page, "Remove from browser");
      await page.screenshot({ path: path("remove") });
      await press(page, "Keep");
    }
  }
});

const large = process.env.XDCC_LARGE;
test("a file above 4 GiB is saved whole", { skip: !large && "XDCC_LARGE is not set" }, async (t) => {
  const size = 4 * 1024 * MIB + 5;
  // The file is on the disk twice: in the profile, then saved.
  const { bavail, bsize } = await statfs(tmpdir());
  if (bavail * bsize < 10e9) return t.skip("less than 10 GB free");
  const long = 5 * 60_000;
  const dir = await mkdtemp(join(tmpdir(), "xdcc-large-"));
  let page;
  try {
    page = await found("made up large", { profile: join(dir, "profile"), downloadsPath: join(dir, "saved") });
    page.context().setDefaultTimeout(long);
    const sent = createHash("sha256");
    const connected = offer("LargeBot", FILES.LargeBot, size);
    await press(page, "Download");
    const socket = await connected;
    const filler = bytes(MIB);
    const sending = (async () => {
      for (let at = 0; at < size; at += MIB) {
        // Numbered, so that a piece that is missing, twice or misplaced changes the hash.
        const piece = Buffer.from(filler.subarray(0, Math.min(MIB, size - at)));
        piece.writeUInt32LE(at / MIB, 0);
        sent.update(piece);
        if (!socket.write(piece)) await once(socket, "drain");
      }
      socket.end();
    })();
    await bounded(sending, "the bot to send everything", long);
    await says(page, ENTRY, COMPLETE);

    const [download] = await Promise.all([page.waitForEvent("download"), press(page, "Save to disk")]);
    const path = await bounded(download.path(), "the saved file", long);
    assert.equal(download.suggestedFilename(), FILES.LargeBot);
    assert.equal((await stat(path)).size, size);
    const saved = createHash("sha256");
    await bounded(
      (async () => {
        for await (const chunk of createReadStream(path)) saved.update(chunk);
      })(),
      "the saved file to be read",
      long,
    );
    const [expected, actual] = [sent.digest("hex"), saved.digest("hex")];
    t.diagnostic(`${size} bytes, sent ${expected}, saved ${actual}`);
    assert.equal(actual, expected);
  } finally {
    await page?.context().close();
    await rm(dir, { recursive: true, force: true });
  }
});

test("a file of the storage that is not a download is left alone", async () => {
  const foreign = ["backup-00000000-0000-4000-8000-000000000001", "notes.txt", "other.json"];
  const page = await seeded([...foreign.map((name) => [name, "abc"]), [id(1), "abc"]]);
  await page.goto(base);
  await says(page, "#downloads-note", INCOMPLETE);
  // Behind any cleanup that still holds or waits for one of these locks.
  await page.evaluate(async (names) => {
    for (const name of names) await navigator.locks.request(name.replace(/\.json$/, ""), () => {});
  }, foreign);

  assert.deepEqual(await storedNames(page), foreign);
  assert.equal(await page.locator("#entries li").count(), 0);
});

test("a stored name is made safe before saving", async () => {
  for (const [name, expected] of [
    ["../x\\\u202Eevil\u0007.txt", "evil.txt"],
    ["a/...", "pack-7"],
  ]) {
    const record = { name, size: 3, network: "example", bot: "ExampleBot", number: 7, started: 1 };
    const page = await seeded([
      [id(1), "abc"],
      [`${id(1)}.json`, JSON.stringify(record)],
    ]);
    await page.goto(base);
    await says(page, ENTRY, COMPLETE);

    assert.equal((await saved(page)).name, expected);
  }
});

test("the dialog keeps the extension of a right to left name on the right", async () => {
  const record = { name: "ملف تجريبي.pdf", size: 3, network: "example", bot: "ExampleBot", number: 1, started: 1 };
  const page = await seeded([
    [id(1), "abc"],
    [`${id(1)}.json`, JSON.stringify(record)],
  ]);
  await page.goto(base);
  await says(page, ENTRY, COMPLETE);
  await press(page, "Remove from browser");

  const [name, extension] = await page.evaluate(() => {
    const text = document.querySelector("#remove-text bdi").firstChild;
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

test("a refused token closes the removal dialog and focuses the token", async () => {
  const record = { name: "kept.bin", size: 3, network: "example", bot: "ExampleBot", number: 1, started: 1 };
  const page = await seeded([
    [id(1), "abc"],
    [`${id(1)}.json`, JSON.stringify(record)],
  ]);
  await page.goto(base);
  await enter(page, TOKEN);
  await search(page, "made up file");
  let refuse;
  const held = new Promise((caught) =>
    page.route("**/api/download*", (route) => caught((refuse = () => json(route, 401, { error: "invalid_token" })))),
  );
  await press(page, "Download");
  await bounded(held, "the download request");
  await press(page, "Remove from browser");

  await refuse();

  await says(page, "#token-status", "The daemon no longer accepts this token. Enter it again.");
  assert.equal(await page.locator("#remove-dialog").isVisible(), false);
  assert.equal(await focused(page), "token");
});

test("the harness cuts a download and resumes it after the daemon restarted", async () => {
  const proxy = await front();
  const content = bytes(MIB);
  const ask = (more, headers) =>
    fetch(`${proxy.url}/api/download?${new URLSearchParams({ network: "example", bot: "ResumeBot", number: 1, ...more })}`, {
      headers: { Authorization: `Bearer ${TOKEN}`, ...headers },
      signal: AbortSignal.timeout(10_000),
    });

  let connected = offer("ResumeBot", FILES.ResumeBot, content.length);
  const first = ask();
  let socket = await connected;
  socket.write(content.subarray(0, MIB / 2));
  const answer = await first;
  const name = decodeURIComponent(answer.headers.get("content-disposition").split("filename*=UTF-8''")[1]);
  const size = answer.headers.get("content-length");
  const reader = answer.body.getReader();
  const kept = [];
  for (let received = 0; received < MIB / 4; received += kept.at(-1).length) kept.push((await reader.read()).value);
  socket.destroy();
  await assert.rejects(async () => {
    for (let read = await reader.read(); !read.done; read = await reader.read()) kept.push(read.value);
  });
  const position = Buffer.concat(kept).length;
  const rest = () => ask({ name, size }, { Range: `bytes=${position}-` });

  connected = offer("ResumeBot", FILES.ResumeBot, content.length, { resume: 0 });
  const refused = await rest();
  assert.equal(await connected, position);
  assert.equal(refused.status, 502);
  assert.deepEqual(await refused.json(), { error: "not_resumed" });

  // It also frees the bot, reserved after the refusal.
  await restartDaemon();

  connected = offer("ResumeBot", FILES.ResumeBot, content.length);
  const second = rest();
  socket = await connected;
  assert.equal(socket.position, position);
  socket.end(content.subarray(position));
  const resumed = await second;
  assert.equal(resumed.status, 206);
  kept.push(new Uint8Array(await resumed.arrayBuffer()));

  assert.equal(sha256(Buffer.concat(kept)), sha256(content));
});
