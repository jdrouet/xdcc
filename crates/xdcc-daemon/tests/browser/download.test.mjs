// Downloads in a real browser, as designed in docs/design/downloads.md.
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { once } from "node:events";
import { createReadStream } from "node:fs";
import { mkdir, mkdtemp, readFile, rm, stat, statfs } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";

import { cleanup040 } from "./cleanup-0.4.0.js";
import { TOKEN, asked, base, bounded, enter, expectDialog, focused, front, json, offer, open, received, restartDaemon, says, search, signedIn, start } from "./harness.mjs";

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
  TwiceBot: "made up twice é.bin",
  ClosedBot: "made up closed.bin",
  GoneTabBot: "made up gone tab.bin",
  RefuseBot: "made up refused.bin",
  ChangeBot: "made up changed.bin",
  ThriceBot: "made up thrice.bin",
  OddBot: "made up odd: part?.bin",
  ProgressBot: "made up progress.bin",
  WithdrawBot: "made up withdraw.bin",
  RunBot: "made up run.bin",
  LostBot: "made up lost.bin",
  EndBot: "made up end.bin",
  ThreeBot: "made up three.bin",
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
const WAITING = "Asking the bot for the file. The answer can take 2 minutes. Keep this page open.";
const RUNNING =
  "Downloading. Keep this page open: closing it stops the download. You can then resume it, if the bot can continue a file.";
const ASKING = "Asking the bot to continue the file. The answer can take 2 minutes. Keep this page open.";
const COMPLETE =
  "Complete. Save it to keep it: the browser may delete its copy. Saving needs the same room again on your disk.";
const ASKED =
  "The browser was asked to save this file. This page cannot see when it is done: look at the downloads of the browser, and keep this page open until then.";
const GONE = "This file is no longer in the browser storage. Another tab or the browser may have removed it.";
const CUT = `The connection closed before the end of the file. This page cannot know why: it can be the bot, the daemon or your connection. The logs of the daemon may say more.`;
const FULL = "The browser storage is full. Remove stored files from the browser, or free some space on this disk.";
const NOT_REST =
  "The answer is not the rest of this file. If the daemon is behind a proxy, make it pass the Range header on.";
const NO_TOKEN = "Resuming needs the token. Enter it, then try again.";
const REFUSED_TOKEN = "The daemon no longer accepts this token. Enter it again, then try again.";
const ELSEWHERE =
  "Another tab of this browser is downloading this file, or is about to. This entry changes when that tab stops.";
const REMOVAL_FAILED = "The browser could not remove this file. Another tab may be using it. Try again.";
const UNREACHABLE = "Cannot reach the daemon, or it stopped before answering. Check your connection and try again.";
const UNKNOWN = "The daemon could not start the download. Try again. If it continues, check the logs of the daemon.";
const NO_SIZE =
  "The size of the file is missing, so this page could not tell if it is complete. If the daemon is behind a proxy, turn off its compression for downloads.";

const RESULT = "#packs .state";
const ENTRY = "#entries li:first-child .state";
// By its text: the accessible name goes on with the name of the file.
const keptText = (stored, size) => `${stored} of ${size} are kept in this browser. "Resume" continues the download.`;
const notContinued = (stored, size) =>
  `The bot did not continue the file from where it stopped. It may not be able to. Wait 30 seconds, then choose "Resume" to ask once more, or "Start again" to download the whole file. ${stored} of ${size} are kept until then.`;
const anotherFile = (stored, size) =>
  `The bot now offers another file under this pack number. Nothing of it was added to yours. ${stored} of ${size} of the first file are kept, but this page cannot complete them. Wait 30 seconds, then choose "Start again" to replace them with the new file, or remove them.`;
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

// The loop is in the page: waitForFunction takes the promise of an async predicate for true.
const hasBytes = (page, least) =>
  bounded(
    page.evaluate(async (least) => {
      const root = await navigator.storage.getDirectory();
      for (;;) {
        const directory = await root.getDirectoryHandle("xdcc-downloads", { create: true });
        for await (const handle of directory.values()) {
          if ((await handle.getFile()).size >= least) return;
        }
        await new Promise(requestAnimationFrame);
      }
    }, least),
    `${least} stored bytes`,
  );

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
    const [data, record] = Object.keys(stored).sort();
    assert.equal(record, data.replace(/data$/, "done"));
    assert.equal(stored[data], content.length);
    const text = await page.evaluate(async (name) => {
      const root = await navigator.storage.getDirectory();
      const directory = await root.getDirectoryHandle("xdcc-downloads");
      return (await (await directory.getFileHandle(name)).getFile()).text();
    }, record);
    const { started, ...rest } = JSON.parse(text);
    assert.deepEqual(rest, { name: FILES[bot], announced: FILES[bot], size: content.length, network: "example", bot, number: 1 });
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

test("a cut transfer is never complete and keeps its partial file", async () => {
  const page = await found("made up cut");
  const connected = offer("CutBot", FILES.CutBot, MIB);
  await press(page, "Download");
  const socket = await connected;
  socket.write(bytes(MIB / 2));
  await hasBytes(page, MIB / 2);

  socket.destroy();

  const kept = keptText("512 KB", "1 MB");
  await stopTrying(page, "512 KB", "1 MB");
  await says(page, RESULT, kept);
  assert.deepEqual(Object.values(await files(page)).sort((a, b) => b - a)[0], MIB / 2);
  assert.deepEqual((await storedNames(page)).map((name) => name.slice(36)), [".data", ".part"]);
  assert.equal(await control(page, "Save to disk").count(), 0);
  await control(page, "Show in Downloads").waitFor();

  await page.reload();

  await says(page, ENTRY, kept);
  assert.equal(await page.locator("#entries .state.error").count(), 0);
  assert.equal(await control(page, "Save to disk").count(), 0);
  await control(page, "Resume").waitFor();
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
  await stopTrying(page, "512 KB", "1 MB");

  await page.unrouteAll();
  await inWorker(page, short(200));
  await page.route("**/api/download*", () => {});
  await press(page, "Resume");
  await says(page, ENTRY, `${UNREACHABLE} ${keptText("512 KB", "1 MB")}`);

  await confirmRemoval(page);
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

test("a full storage interrupts the download and stops the bot", async () => {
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

  await page.waitForFunction(
    ([selector, start]) => {
      const text = document.querySelector(selector).textContent;
      return text.startsWith(start) && text.endsWith('of 64 MB are kept in this browser. "Resume" continues the download.');
    },
    [ENTRY, `${FULL} `],
  );
  await bounded(closed, "the bot connection to close");
  assert.deepEqual((await storedNames(page)).map((name) => name.slice(36)), [".data", ".part"]);
});

const refusal = (status, error, text, more) => [(route) => json(route, status, { error, ...more }), text];
const REFUSALS = [
  refusal(400, "invalid_pack", "The daemon cannot read this request. Search again and retry."),
  refusal(404, "unknown_pack", "This pack is no longer in the index. Search again."),
  refusal(
    409,
    "bot_busy",
    "This bot is busy. Each bot sends one file at a time, and it can take 2 minutes before the daemon sees that a download was cut. Try again in a few minutes.",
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
  ...["401", "unreachable", "no_size", "cut", "full", "write", "no_room", "no_exact_room", "no_rest_room", "not_rest"].map((code) => refusal(502, code, UNKNOWN)),
  [(route) => route.fulfill({ status: 502, contentType: "text/html", body: "<h1>Bad gateway</h1>" }), UNKNOWN],
  [(route) => route.abort(), UNREACHABLE],
  [(route) => route.fulfill({ status: 200, headers: { "Content-Encoding": "identity" }, body: "abc" }), NO_SIZE],
];

test("each failure has its text", async () => {
  const page = await found("made up file");
  for (const [answer, text] of REFUSALS) {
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
  await says(page, ENTRY, "The browser could not write the file.");
  assert.equal(await page.locator("#entries .answer").isVisible(), false);
  assert.deepEqual(await files(page), {});
  await page.unrouteAll();

  await page.route("**/api/download*", (route) => json(route, 401, { error: "invalid_token" }));
  await press(page, "Download");
  await says(page, ENTRY, REFUSED_TOKEN);
  await says(page, "#token-status", "The daemon no longer accepts this token. Enter it again.");
  assert.equal(await page.locator("#downloads").isVisible(), true);
});

const INCOMPLETE = "Incomplete downloads that cannot be resumed were deleted.";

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

const id = (n) => `00000000-0000-4000-8000-${String(n).padStart(12, "0")}`;

/**
 * A tab that opens on the storage holding `files`, where a number stands for that many zeros.
 * The record of `unreadable` is a directory.
 */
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
        await writable.write(typeof text === "number" ? new Uint8Array(text) : text);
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
  await says(other, ENTRY, ELSEWHERE);
  assert.equal(await other.locator("#entries button:visible").count(), 0);
  assert.equal(await warns(other), false);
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

/** Holds the lock of a download, as another tab would, until `window.release()`. */
const lock = (page, name) =>
  page.evaluate(
    (name) =>
      new Promise((locked) => {
        void navigator.locks.request(name, () => new Promise((release) => locked((window.release = release))));
      }),
    name,
  );

test("a file that another tab holds is not removed", async () => {
  const page = await oneStored();
  await lock(page, id(1));

  await confirmRemoval(page);

  await says(page, ENTRY, REMOVAL_FAILED);
  assert.equal((await storedNames(page)).length, 2);
  await page.evaluate(() => window.release());
  await confirmRemoval(page);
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
  await inWorker(
    page,
    `FileSystemDirectoryHandle.prototype.removeEntry = () =>
      Promise.reject(new DOMException("no", "NoModificationAllowedError"));`,
  );

  await confirmRemoval(page);

  await says(page, ENTRY, REMOVAL_FAILED);
  assert.equal((await storedNames(page)).length, 2);
  await control(page, "Remove from browser").waitFor();
});

/** Makes the workers fail to open the record of that extension, as a full storage would. */
const noRecord = (page, extension) =>
  inWorker(
    page,
    `const open = FileSystemFileHandle.prototype.createSyncAccessHandle;
    FileSystemFileHandle.prototype.createSyncAccessHandle = function () {
      if (this.name.endsWith("${extension}")) throw new DOMException("no", "QuotaExceededError");
      return open.apply(this);
    };`,
  );

test("without a partial record nothing is kept, and without a complete record the file is interrupted", async () => {
  const page = await found("made up file");
  await page.route("**/api/download*", (route) => route.fulfill({ status: 200, body: "abc" }));
  await noRecord(page, ".part");
  await press(page, "Download");
  await says(page, ENTRY, FULL);
  assert.deepEqual(await files(page), {});

  await page.unroute("**/download.js");
  await noRecord(page, ".done");
  await press(page, "Download");
  await says(page, ENTRY, `${FULL} ${keptText("0 KB", "0 KB")}`);
  assert.deepEqual((await storedNames(page)).map((name) => name.slice(36)), [".data", ".part"]);
  assert.equal(await control(page, "Save to disk").count(), 0);

  await page.unroute("**/download.js");
  await press(page, "Resume");
  await says(page, ENTRY, COMPLETE);
  assert.deepEqual((await storedNames(page)).map((name) => name.slice(36)), [".data", ".done"]);
});

test("a file that has its exact size despite a cut is complete", async () => {
  const page = await found("made up file");
  await page.route("**/api/download*", (route) => route.fulfill({ status: 200, body: "abc" }));
  await inWorker(
    page,
    `const read = ReadableStreamDefaultReader.prototype.read;
    ReadableStreamDefaultReader.prototype.read = async function () {
      const chunk = await read.call(this);
      if (chunk.done) throw new TypeError("cut");
      return chunk;
    };`,
  );

  await press(page, "Download");

  await says(page, ENTRY, COMPLETE);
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
  const texts = await page.evaluate(async () => {
    const root = await navigator.storage.getDirectory();
    const directory = await root.getDirectoryHandle("xdcc-downloads");
    const all = [];
    for await (const [name, handle] of directory.entries()) {
      all.push(name + (await (await handle.getFile()).slice(0, 1000).text()));
    }
    return all.join();
  });
  assert.ok(texts.includes('.part{"name"') && !texts.includes(TOKEN));

  await press(page, "Forget token");
  await says(
    page,
    "#token-status",
    "Token forgotten in this tab. Running downloads continue, but cannot resume without a token. Files, complete or not, stay in this browser until you remove them.",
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

const record = (size, more) =>
  JSON.stringify({ name: "part.bin", size, network: "example", bot: "ExampleBot", number: 1, started: 1, ...more });

/** A signed in tab that lists a partial file of `stored` bytes, of `size`. */
async function interrupted(stored = 1024, size = 2048) {
  const page = await seeded([
    [`${id(1)}.data`, stored],
    [`${id(1)}.part`, record(size)],
  ]);
  await page.goto(base);
  await enter(page, TOKEN);
  await page.locator("#query").waitFor();
  await page.locator("#entries li").waitFor();
  return page;
}

const KEPT = keptText("1 KB", "2 KB");
const ofPartial = (stored, size) => ({ [`${id(1)}.data`]: stored, [`${id(1)}.part`]: record(size).length });

const rest = (route, from, size, total = size) =>
  route.fulfill({
    status: 206,
    headers: { "Content-Range": `bytes ${from}-${total - 1}/${total}` },
    body: Buffer.alloc(size - from, 1),
  });

test("each state of the storage on opening", async () => {
  const done = (name, started) => record(2048, { name, started });
  const part = done;
  const seededFiles = [
    // Complete, with what a crash left beside it.
    [`${id(1)}.data`, 2048], [`${id(1)}.done`, done("done.bin", 9000)], [`${id(1)}.part`, part("done.bin", 9000)], [`${id(1)}.other`, ""],
    // A crash at each step before the complete record is whole.
    [`${id(2)}.data`, 2048], [`${id(2)}.part`, part("no-record.bin", 8000)],
    [`${id(3)}.data`, 2048], [`${id(3)}.part`, part("empty-record.bin", 7000)], [`${id(3)}.done`, ""],
    [`${id(4)}.data`, 2048], [`${id(4)}.part`, part("half-record.bin", 6000)], [`${id(4)}.done`, '{"name":'],
    [`${id(5)}.data`, 1024], [`${id(5)}.part`, part("short.bin", 5000)],
    [`${id(6)}.data`, 1024], [`${id(6)}.part`, part("other.bin", 4000)], [`${id(6)}.other`, ""],
    // Version 0.4.0.
    [id(7), 2048], [`${id(7)}.json`, done("legacy.bin", 3000)],
    // Neither to save nor to resume.
    [`${id(8)}.data`, 2049], [`${id(8)}.part`, part("longer.bin", 1)],
    [`${id(9)}.part`, part("no-data.bin", 1)],
    [`${id(10)}.data`, 10],
    [`${id(11)}.data`, 10], [`${id(11)}.done`, done("wrong-size.bin", 1)],
    [`${id(12)}.other`, ""],
    [id(13), 10], [`${id(13)}.json`, "{not json"],
  ];
  const page = await seeded(seededFiles);

  await page.goto(base);

  await says(page, "#downloads-note", INCOMPLETE);
  await page.locator("#entries li").nth(6).waitFor();
  const full = keptText("2 KB", "2 KB");
  assert.deepEqual(
    await page.locator("#entries li").evaluateAll((items) =>
      items.map((item) => [
        item.querySelector(".name").textContent,
        item.querySelector(".state").textContent,
        [...item.querySelectorAll("button:not([hidden])")].map((button) => button.textContent),
      ]),
    ),
    [
      ["done.bin", COMPLETE, ["Save to disk", "Remove from browser"]],
      ["no-record.bin", full, ["Resume", "Remove from browser"]],
      ["empty-record.bin", full, ["Resume", "Remove from browser"]],
      ["half-record.bin", full, ["Resume", "Remove from browser"]],
      ["short.bin", keptText("1 KB", "2 KB"), ["Resume", "Remove from browser"]],
      ["other.bin", anotherFile("1 KB", "2 KB"), ["Start again", "Remove from browser"]],
      ["legacy.bin", COMPLETE, ["Save to disk", "Remove from browser"]],
    ],
  );
  // Behind any cleanup that still holds one of these locks.
  await page.evaluate(async (ids) => {
    for (const id of ids) await navigator.locks.request(id, () => {});
  }, Array.from({ length: 13 }, (_, i) => id(i + 1)));
  const left = [1, 2, 3, 4, 5, 6].map((n) => [`${id(n)}.data`, `${id(n)}.part`]).flat();
  left.splice(left.indexOf(`${id(1)}.part`), 1, `${id(1)}.done`);
  left.push(`${id(3)}.done`, `${id(4)}.done`, `${id(6)}.other`, id(7), `${id(7)}.json`);
  assert.deepEqual(await storedNames(page), left.sort());
});

test("the cleanup of version 0.4.0 leaves the new files alone", async () => {
  const page = await seeded([
    [`${id(1)}.data`, 1024], [`${id(1)}.part`, record(2048)],
    [`${id(2)}.data`, 2048], [`${id(2)}.done`, record(2048)],
    [`${id(3)}.data`, 1024], [`${id(3)}.part`, record(2048)], [`${id(3)}.other`, ""],
    // What it does delete, so that this test sees it run.
    [id(4), 10],
  ]);
  const before = await storedNames(page);

  await page.evaluate(cleanup040);

  assert.deepEqual(await storedNames(page), before.filter((name) => name !== id(4)));
});

test("a download cut twice and resumed twice has the bytes of the bot", async () => {
  const page = await found("made up twice");
  await inWorker(
    page,
    `const flush = FileSystemSyncAccessHandle.prototype.flush;
    const told = new BroadcastChannel("flushed");
    FileSystemSyncAccessHandle.prototype.flush = function () {
      told.postMessage(this.getSize());
      return flush.call(this);
    };`,
  );
  await page.evaluate(() => {
    window.flushed = [];
    new BroadcastChannel("flushed").onmessage = ({ data }) => window.flushed.push(data);
  });
  const content = bytes(20 * MIB);
  let connected = offer("TwiceBot", FILES.TwiceBot, content.length);
  await press(page, "Download");
  let socket = await connected;
  socket.write(content.subarray(0, 9 * MIB));
  await hasBytes(page, 9 * MIB);
  // Every 4 MiB, without waiting for the end.
  await page.waitForFunction((mib) => window.flushed.some((at) => at >= 8 * mib), MIB);
  socket.destroy();
  await stopTrying(page, "9 MB", "20 MB");
  // And on the cut.
  await page.waitForFunction((size) => window.flushed.includes(size), 9 * MIB);

  for (const [from, to] of [[1, 14], [6, 20]]) {
    connected = offer("TwiceBot", FILES.TwiceBot, content.length);
    await press(page, "Resume");
    socket = await connected;
    assert.equal(socket.position, from * MIB);
    socket.write(content.subarray(from * MIB, to * MIB));
    if (to < 20) {
      await hasBytes(page, to * MIB);
      socket.destroy();
      await stopTrying(page, "14 MB", "20 MB");
    }
  }
  socket.end();

  await says(page, ENTRY, COMPLETE);
  await says(page, RESULT, COMPLETE);
  assert.equal(sha256((await saved(page)).data), sha256(content));
});

test("after a page closed during a download, Resume completes it although its end was lost", async () => {
  const proxy = await front();
  const page = await open();
  await page.goto(proxy.url);
  await enter(page, TOKEN);
  await search(page, "made up closed");
  const content = bytes(12 * MIB);
  let connected = offer("ClosedBot", FILES.ClosedBot, content.length);
  await press(page, "Download");
  let socket = await connected;
  socket.write(content.subarray(0, 10 * MIB));
  await hasBytes(page, 10 * MIB);

  await reloadAnyway(page);
  await says(page, ENTRY, keptText("10 MB", "12 MB"));
  assert.equal(downloadRequests(page).length, 1);
  socket.destroy();
  // The daemon may not yet have seen that the page is gone.
  await restartDaemon();
  await page.evaluate(async (from) => {
    const root = await navigator.storage.getDirectory();
    const directory = await root.getDirectoryHandle("xdcc-downloads");
    for await (const [name, handle] of directory.entries()) {
      if (!name.endsWith(".data")) continue;
      const writable = await handle.createWritable({ keepExistingData: true });
      await writable.write({ type: "write", position: from, data: new Uint8Array((await handle.getFile()).size - from) });
      await writable.close();
    }
  }, 2 * MIB);
  connected = offer("ClosedBot", FILES.ClosedBot, content.length);
  await press(page, "Resume");
  socket = await connected;
  assert.equal(socket.position, 2 * MIB);
  socket.end(content.subarray(socket.position));

  await says(page, ENTRY, COMPLETE);
  assert.equal(sha256((await saved(page)).data), sha256(content));
});

test("each failure of a resume keeps the partial file and says what is kept", async () => {
  const page = await interrupted();
  const unchanged = await files(page);
  const cases = [
    ...REFUSALS,
    [(route) => json(route, 416, { error: "invalid_range" }), UNKNOWN],
  ];
  for (const [answer, text] of cases) {
    await page.route("**/api/download*", answer);
    await press(page, "Resume");
    await says(page, ENTRY, `${text} ${KEPT}`);
    assert.deepEqual(await files(page), unchanged);
    await page.unrouteAll();
  }

  await page.route("**/api/download*", (route) =>
    json(route, 502, { error: "bot_refused", message: "<img src=x>\u202Eslots" }),
  );
  await press(page, "Resume");
  await says(page, "#entries .answer", 'Received from IRC: "<img src=x>\uFFFDslots"');
  assert.equal(await page.locator("#entries img").count(), 0);
  await page.unrouteAll();

  await page.route("**/api/download*", (route) => route.fulfill({ status: 200, body: Buffer.alloc(2048) }));
  for (const [error, text] of [
    ["InvalidStateError", "The browser could not write the file."],
    ["QuotaExceededError", FULL],
  ]) {
    await inWorker(page, `FileSystemSyncAccessHandle.prototype.write = () => { throw new DOMException("no", "${error}"); };`);
    await press(page, "Resume");
    // Nothing was written after the cut to the position 0.
    await says(page, ENTRY, `${text} ${keptText("0 KB", "2 KB")}`);
    await page.unrouteAll();
    await page.route("**/api/download*", (route) => route.fulfill({ status: 200, body: Buffer.alloc(2048) }));
  }
});

test("without a token nothing is asked, and a refused one is forgotten", async () => {
  const page = await interrupted();
  await page.route("**/api/download*", (route) => json(route, 401, { error: "invalid_token" }));

  await press(page, "Resume");
  await says(page, ENTRY, `${REFUSED_TOKEN} ${KEPT}`);
  await says(page, "#token-status", "The daemon no longer accepts this token. Enter it again.");
  await press(page, "Resume");

  await says(page, ENTRY, `${NO_TOKEN} ${KEPT}`);
  assert.equal(downloadRequests(page).length, 1);
});

test("only the rest of the file, from the position asked, is written", async () => {
  const size = 10 * MIB;
  const page = await interrupted(9 * MIB, size);
  const unchanged = await files(page);
  const kept = keptText("9 MB", "10 MB");
  for (const answer of [
    (route) => rest(route, MIB + 1, size),
    (route) => rest(route, MIB, size, size + 1),
    (route) => rest(route, MIB, size - 1, size),
    (route) => route.fulfill({ status: 200, body: Buffer.alloc(size) }),
  ]) {
    await page.route("**/api/download*", answer);
    await press(page, "Resume");
    await says(page, ENTRY, `${NOT_REST} ${kept}`);
    assert.deepEqual(await files(page), unchanged);
    await page.unrouteAll();
  }
  assert.equal(downloadRequests(page).length, 4);

  let asked;
  await page.route("**/api/download*", (route) => {
    asked = route.request();
    return rest(route, MIB, size);
  });
  await press(page, "Resume");
  await says(page, ENTRY, COMPLETE);

  assert.equal(asked.headers().range, `bytes=${MIB}-`);
  assert.deepEqual(Object.fromEntries(new URL(asked.url()).searchParams), {
    network: "example",
    bot: "ExampleBot",
    number: "1",
    name: "part.bin",
    size: String(size),
  });
});

test("from position 0 only a 200 of the recorded size is taken", async () => {
  const page = await interrupted();
  const unchanged = await files(page);
  for (const answer of [
    (route) => rest(route, 0, 2048),
    (route) => route.fulfill({ status: 200, body: Buffer.alloc(3000) }),
  ]) {
    await page.route("**/api/download*", answer);
    await press(page, "Resume");
    await says(page, ENTRY, `${NOT_REST} ${KEPT}`);
    assert.deepEqual(await files(page), unchanged);
    await page.unrouteAll();
  }

  let asked;
  await page.route("**/api/download*", (route) => {
    asked = route.request();
    return route.fulfill({ status: 200, body: Buffer.alloc(2048) });
  });
  await press(page, "Resume");
  await says(page, ENTRY, COMPLETE);
  assert.equal(asked.headers().range, undefined);
  assert.equal(new URL(asked.url()).searchParams.get("size"), "2048");
});

test("resuming needs room for the missing bytes only, after those of the other downloads", async () => {
  const size = 10 * MIB;
  const page = await seeded([
    [`${id(1)}.data`, 9 * MIB], [`${id(1)}.part`, record(size, { started: 2 })],
    [`${id(2)}.data`, 9 * MIB], [`${id(2)}.part`, record(size, { started: 1 })],
  ]);
  await page.goto(base);
  await enter(page, TOKEN);
  await page.locator("#entries li").nth(1).waitFor();
  const refused = (free) =>
    `Not enough room in the browser. The rest of this file needs 1 MB, and the browser reports about ${free} left. Nothing was asked of the bot. Remove stored files from the browser, or free some space on this disk. ${keptText("9 MB", "10 MB")}`;
  const resume = (n) => page.locator("#entries li").nth(n).getByRole("button", { name: /^Resume/ }).click();

  await room(page, 1024);
  await resume(0);
  await says(page, ENTRY, refused("1 KB"));
  assert.deepEqual(downloadRequests(page), []);
  assert.equal(await warns(page), false);

  await page.unrouteAll();
  await room(page, 1.5 * MIB);
  await page.route("**/api/download*", () => {});
  await resume(0);
  await says(page, ENTRY, ASKING);
  assert.equal(await warns(page), true);
  await resume(1);
  await says(page, "#entries li:nth-child(2) .state", refused("512 KB"));
  assert.equal(downloadRequests(page).length, 1);
});

test("removing a partial file asks first, then leaves no data and no record", async () => {
  const page = await interrupted();

  for (const keep of [() => press(page, "Keep"), () => page.keyboard.press("Escape")]) {
    await press(page, "Remove from browser");
    await says(page, "#remove-title", "Remove this incomplete download?");
    await says(
      page,
      "#remove-text",
      "part.bin is incomplete. The 1 KB kept in this browser will be deleted. This cannot be undone.",
    );
    await keep();
    assert.deepEqual(await files(page), ofPartial(1024, 2048));
  }
  await confirmRemoval(page);

  await says(page, "#downloads-note", "No downloads in this browser.");
  assert.deepEqual(await files(page), {});
});

test("the download of a closed tab becomes interrupted in the other one", async () => {
  const page = await found("made up gone tab");
  const connected = offer("GoneTabBot", FILES.GoneTabBot, MIB);
  await press(page, "Download");
  (await connected).write(bytes(MIB / 2));
  await hasBytes(page, MIB / 2);
  const other = await page.context().newPage();
  await other.goto(base);
  await says(other, ENTRY, ELSEWHERE);

  await page.close();

  await says(other, ENTRY, keptText("512 KB", "1 MB"));
  await control(other, "Resume").waitFor();
});

/** Two tabs on the same partial file. */
async function twoTabs() {
  const first = await interrupted();
  const second = await first.context().newPage();
  await second.goto(base);
  // The token is of a tab.
  await enter(second, TOKEN);
  await says(second, ENTRY, KEPT);
  return [first, second];
}

test("what another tab resumes is neither resumed nor removed here", async () => {
  for (const removing of [false, true]) {
    const [first, second] = await twoTabs();
    let take;
    const held = new Promise((caught) => (take = caught));
    await first.route("**/api/download*", take);
    // The dialog was open before the other tab started.
    if (removing) await press(second, "Remove from browser");
    await press(first, "Resume");
    const route = await bounded(held, "the request of the first tab");

    await press(second, removing ? "Remove" : "Resume");

    await says(second, ENTRY, ELSEWHERE);
    assert.equal(await second.locator("#entries button:visible").count(), 0);
    // The requests of both tabs are counted together.
    assert.equal(downloadRequests(first).length, 1);
    assert.deepEqual(await files(second), ofPartial(1024, 2048));
    await route.fulfill({ status: 200, body: Buffer.alloc(2048) });
    await says(first, ENTRY, COMPLETE);
    await says(second, ENTRY, COMPLETE);
    await first.context().close();
  }
});

test("what the other tab left is shown, and nothing is resumed by itself", async () => {
  const completed = async (page) =>
    page.evaluate(async ([name, text]) => {
      const root = await navigator.storage.getDirectory();
      const directory = await root.getDirectoryHandle("xdcc-downloads");
      for (const [extension, content] of [["data", new Uint8Array(2048)], ["done", text]]) {
        const writable = await (await directory.getFileHandle(`${name}.${extension}`, { create: true })).createWritable();
        await writable.write(content);
        await writable.close();
      }
    }, [id(1), record(2048)]);
  const removed = (page) =>
    page.evaluate(async (name) => {
      const root = await navigator.storage.getDirectory();
      const directory = await root.getDirectoryHandle("xdcc-downloads");
      for (const extension of ["data", "part"]) await directory.removeEntry(`${name}.${extension}`);
    }, id(1));
  for (const [change, text] of [
    [completed, COMPLETE],
    [removed, GONE],
    [() => {}, KEPT],
  ]) {
    const page = await interrupted();
    await lock(page, id(1));
    await press(page, "Resume");
    await says(page, ENTRY, ELSEWHERE);

    await change(page);
    await page.evaluate(() => window.release());

    await says(page, ENTRY, text);
    await says(page, "#downloads-status", `part.bin: ${text}`);
    assert.deepEqual(downloadRequests(page), []);
  }
});

test("a held file without a partial record is listed once it is free", async () => {
  const page = await seeded([
    [`${id(1)}.data`, 2048],
    [`${id(2)}.data`, 2048], [`${id(2)}.done`, record(2048)],
  ]);
  await lock(page, id(1));
  const other = await page.context().newPage();
  await other.goto(base);
  await says(other, ENTRY, COMPLETE);
  await other.waitForFunction(() => navigator.locks.query().then(({ pending }) => pending.length === 1));
  assert.equal(await other.locator("#entries li").count(), 1);

  await page.evaluate(() => window.release());

  await says(other, "#downloads-note", INCOMPLETE);
  assert.equal(await other.locator("#entries li").count(), 1);
});

test("a worker that does not load while listing is said", async () => {
  const page = await seeded([[`${id(1)}.data`, 3], [`${id(1)}.part`, record(6)]]);
  await page.route("**/download.js", (route) => route.abort());

  await page.goto(base);

  await says(page, "#downloads-note", "Some stored downloads could not be listed. Reload the page.");
  assert.equal(await page.locator("#downloads").isVisible(), true);
  assert.deepEqual(Object.keys(await files(page)).sort(), [`${id(1)}.data`, `${id(1)}.part`]);
});

test("a partial file that changed since it was listed is read again", async () => {
  const completeIt = (page) =>
    page.evaluate(async ([name, text]) => {
      const root = await navigator.storage.getDirectory();
      const directory = await root.getDirectoryHandle("xdcc-downloads");
      for (const [extension, content] of [["data", new Uint8Array(2048)], ["done", text]]) {
        const writable = await (await directory.getFileHandle(`${name}.${extension}`, { create: true })).createWritable();
        await writable.write(content);
        await writable.close();
      }
    }, [id(1), record(2048)]);

  for (const act of [(page) => press(page, "Resume"), confirmRemoval]) {
    const page = await interrupted();
    await completeIt(page);

    await act(page);

    await says(page, ENTRY, COMPLETE);
    assert.deepEqual(downloadRequests(page), []);
    assert.deepEqual((await storedNames(page)).map((name) => name.slice(36)), [".data", ".done"]);
  }

  const page = await interrupted();
  await page.evaluate(async (name) => {
    const root = await navigator.storage.getDirectory();
    await (await root.getDirectoryHandle("xdcc-downloads")).removeEntry(`${name}.data`);
  }, id(1));
  await press(page, "Resume");
  await says(page, ENTRY, GONE);
  assert.deepEqual(await files(page), {});
});

/** The hash of each stored file, by name. */
const hashes = (page) =>
  page.evaluate(async () => {
    const root = await navigator.storage.getDirectory();
    const directory = await root.getDirectoryHandle("xdcc-downloads");
    const all = {};
    for await (const [name, handle] of directory.entries()) {
      const digest = await crypto.subtle.digest("SHA-256", await (await handle.getFile()).arrayBuffer());
      all[name] = new Uint8Array(digest).join();
    }
    return all;
  });

/** No worker still holds the lock of a download, or a handle of its data. */
const released = (page) =>
  page.evaluate(async () => {
    const root = await navigator.storage.getDirectory();
    const directory = await root.getDirectoryHandle("xdcc-downloads");
    for await (const [name, handle] of directory.entries()) {
      if (!name.endsWith(".data")) continue;
      const free = await navigator.locks.request(name.slice(0, -5), { ifAvailable: true }, (lock) => lock !== null);
      if (!free) throw new Error("the lock is held");
      // It fails while a sync access handle is open.
      await (await handle.createWritable({ keepExistingData: true })).abort();
    }
  });

const buttons = (page) => page.locator("#entries li:first-child button:visible").allTextContents();

/** A page on a front, with a download of `words` cut after `stored` bytes of `content`, shown as `kept`. */
async function cut(words, bot, content, stored, kept) {
  const proxy = await front();
  const page = await open();
  await page.goto(proxy.url);
  await enter(page, TOKEN);
  await search(page, words);
  const connected = offer(bot, FILES[bot], content.length);
  await press(page, "Download");
  const socket = await connected;
  socket.write(content.subarray(0, stored));
  await hasBytes(page, stored);
  socket.destroy();
  await press(page, "Stop trying");
  await says(page, ENTRY, kept);
  return page;
}

test("a bot that does not continue the file can be asked for the whole of it", async () => {
  // Above 8 MiB, so that resuming asks for a position.
  const content = bytes(10 * MIB);
  const page = await cut("made up refused", "RefuseBot", content, 9 * MIB, keptText("9 MB", "10 MB"));
  const before = await hashes(page);

  const refused = offer("RefuseBot", FILES.RefuseBot, content.length, { resume: 0 });
  await press(page, "Resume");
  assert.equal(await refused, MIB);

  await says(page, ENTRY, notContinued("9 MB", "10 MB"));
  await says(page, RESULT, notContinued("9 MB", "10 MB"));
  assert.deepEqual(await buttons(page), ["Resume", "Start again", "Remove from browser"]);
  await control(page, "Show in Downloads").waitFor();
  assert.deepEqual(await hashes(page), before);
  await released(page);

  await press(page, "Start again");
  await says(page, "#remove-title", "Start this download again?");
  await says(
    page,
    "#remove-text",
    `${FILES.RefuseBot} will be downloaded from the beginning. The 9 MB kept in this browser will be deleted when the bot sends the file. This cannot be undone.`,
  );
  assert.equal(await focusedText(page), "Keep");
  await press(page, "Keep");
  assert.equal(await focusedText(page), "Start again");
  await says(page, ENTRY, notContinued("9 MB", "10 MB"));
  assert.deepEqual(await hashes(page), before);

  // The bot is reserved after the refusal.
  await restartDaemon();
  const connected = offer("RefuseBot", FILES.RefuseBot, content.length);
  await press(page, "Start again");
  await dialog(page).getByRole("button", { name: "Start again" }).click();
  assert.equal(await page.evaluate(() => document.activeElement.matches("#entries li")), true);
  const socket = await connected;
  assert.equal(socket.position, 0);
  socket.end(content);

  await says(page, ENTRY, COMPLETE);
  assert.equal(sha256((await saved(page)).data), sha256(content));
});

test("a pack that offers another file is replaced only when the user starts again", async () => {
  const page = await cut("made up changed", "ChangeBot", bytes(MIB), MIB / 2, keptText("512 KB", "1 MB"));
  const before = await hashes(page);
  const content = bytes(300_000, 7);

  // The daemon never connects to this one.
  offer("ChangeBot", "made up newer.bin", content.length).catch(() => {});
  await press(page, "Resume");

  const other = anotherFile("512 KB", "1 MB");
  await says(page, ENTRY, other);
  await says(page, RESULT, other);
  await control(page, "Download").waitFor();
  assert.deepEqual(await buttons(page), ["Start again", "Remove from browser"]);
  const { [Object.keys(await hashes(page)).find((name) => name.endsWith(".other"))]: mark, ...rest } = await hashes(page);
  assert.ok(mark);
  assert.deepEqual(rest, before);
  await released(page);

  await restartDaemon();
  const connected = offer("ChangeBot", "made up newer.bin", content.length);
  await press(page, "Start again");
  await says(page, "#remove-title", "Download the new file instead?");
  await says(
    page,
    "#remove-text",
    `The file that the bot now offers will be downloaded from the beginning. The 512 KB of ${FILES.ChangeBot} kept in this browser will be deleted when the bot sends it. This cannot be undone.`,
  );
  await dialog(page).getByRole("button", { name: "Start again" }).click();
  (await connected).end(content);

  await says(page, ENTRY, COMPLETE);
  await says(page, "#entries .name", "made up newer.bin");
  await says(page, "#entries dd", "293 KB (300,000 bytes)");
  assert.deepEqual((await storedNames(page)).map((name) => name.slice(36)), [".data", ".done"]);
  assert.equal(sha256((await saved(page)).data), sha256(content));
});

const startAgain = async (page) => {
  await press(page, "Start again");
  await dialog(page).getByRole("button", { name: "Start again" }).click();
};

test("starting again keeps the partial file until the new one arrives and fits", async () => {
  const page = await interrupted();
  const answers = async (answer) => {
    await page.unrouteAll();
    await page.route("**/api/download*", answer);
  };
  const offline = (route) => json(route, 502, { error: "bot_offline" });
  const OFFLINE = "The bot is not on the network. Try again later, or choose another bot.";
  await answers((route) => json(route, 409, { error: "other_file" }));
  await press(page, "Resume");
  const other = anotherFile("1 KB", "2 KB");
  await says(page, ENTRY, other);
  const before = await hashes(page);

  // The mark stays after a reload.
  await page.reload();
  await says(page, ENTRY, other);
  assert.deepEqual(await buttons(page), ["Start again", "Remove from browser"]);

  let asked;
  await answers((route) => {
    asked = route.request();
    return offline(route);
  });
  await startAgain(page);
  await says(page, ENTRY, `${OFFLINE} ${other}`);
  assert.equal(asked.headers().range, undefined);
  assert.deepEqual([...new URL(asked.url()).searchParams.keys()], ["network", "bot", "number"]);
  assert.deepEqual(await hashes(page), before);
  await released(page);

  // The bytes kept are room for the new file.
  await page.unrouteAll();
  await room(page, 1000);
  await page.route("**/api/download*", (route) => route.fulfill({ status: 200, body: Buffer.alloc(4096) }));
  await startAgain(page);
  await says(
    page,
    ENTRY,
    `Not enough room in the browser. This file has 4 KB, and the browser reports about 1 KB left. The download was stopped. Remove stored files from the browser, or free some space on this disk. ${other}`,
  );
  assert.deepEqual(await hashes(page), before);
  await released(page);

  await page.unrouteAll();
  await room(page, 1000);
  await page.route("**/api/download*", (route) => route.fulfill({ status: 200, body: Buffer.alloc(2000, 3) }));
  await startAgain(page);
  await says(page, ENTRY, COMPLETE);
  assert.deepEqual(await files(page), {
    [`${id(1)}.data`]: 2000,
    [`${id(1)}.done`]: record(2000, { name: "pack-1" }).length,
  });
});

test("after a bot that did not continue, a failed start again leaves an interrupted download", async () => {
  const page = await interrupted();
  await page.route("**/api/download*", (route) => json(route, 502, { error: "not_resumed" }));
  await press(page, "Resume");
  await says(page, ENTRY, notContinued("1 KB", "2 KB"));
  await page.unrouteAll();
  await page.route("**/api/download*", (route) => json(route, 502, { error: "bot_offline" }));

  await startAgain(page);

  await says(page, ENTRY, `The bot is not on the network. Try again later, or choose another bot. ${KEPT}`);
  assert.deepEqual(await buttons(page), ["Resume", "Remove from browser"]);
  assert.deepEqual(await files(page), ofPartial(1024, 2048));
});

test("a mark that cannot be written lasts until the page closes", async () => {
  const page = await interrupted();
  await inWorker(
    page,
    `const get = FileSystemDirectoryHandle.prototype.getFileHandle;
    FileSystemDirectoryHandle.prototype.getFileHandle = function (name, options) {
      if (options?.create && name.endsWith(".other")) return Promise.reject(new DOMException("no", "QuotaExceededError"));
      return get.call(this, name, options);
    };`,
  );
  await page.route("**/api/download*", (route) => json(route, 409, { error: "other_file" }));
  await press(page, "Resume");
  await says(page, ENTRY, anotherFile("1 KB", "2 KB"));
  assert.deepEqual(await buttons(page), ["Start again", "Remove from browser"]);
  await page.unroute("**/api/download*");
  await page.route("**/api/download*", (route) => json(route, 502, { error: "bot_offline" }));
  await startAgain(page);
  await says(
    page,
    ENTRY,
    `The bot is not on the network. Try again later, or choose another bot. ${anotherFile("1 KB", "2 KB")}`,
  );

  await page.unrouteAll();
  await page.reload();

  await says(page, ENTRY, KEPT);
});

test("a start again that fails after the old bytes are gone keeps none under the new name", async () => {
  const steps = [
    // The new record cannot be written.
    `const open = FileSystemFileHandle.prototype.createSyncAccessHandle;
    FileSystemFileHandle.prototype.createSyncAccessHandle = function () {
      if (this.name.endsWith(".part")) throw new DOMException("no", "InvalidStateError");
      return open.apply(this);
    };`,
    // The mark cannot be deleted.
    `const real = FileSystemDirectoryHandle.prototype.removeEntry;
    FileSystemDirectoryHandle.prototype.removeEntry = function (name) {
      if (name.endsWith(".other")) return Promise.reject(new DOMException("no", "InvalidStateError"));
      return real.call(this, name);
    };`,
  ];
  for (const broken of steps) {
    const page = await seeded([
      [`${id(1)}.data`, 1024], [`${id(1)}.part`, record(2048)], [`${id(1)}.other`, ""],
    ]);
    await page.goto(base);
    await enter(page, TOKEN);
    await inWorker(page, broken);
    await page.route("**/api/download*", (route) => route.fulfill({ status: 200, body: Buffer.alloc(4096) }));

    await startAgain(page);

    await page.waitForFunction(
      (selector) => document.querySelector(selector).textContent.startsWith("The browser could not write the file."),
      ENTRY,
    );
    assert.equal((await files(page))[`${id(1)}.data`], 0);
    await released(page);
  }
});

test("a crash between the steps of a start again shows no old byte under the new name", async () => {
  const newer = record(4096, { name: "newer.bin" });
  for (const [part, mark, name, text] of [
    [record(2048), true, "part.bin", anotherFile("0 KB", "2 KB")],
    [newer, true, "newer.bin", anotherFile("0 KB", "4 KB")],
    [newer, false, "newer.bin", keptText("0 KB", "4 KB")],
  ]) {
    const page = await seeded([
      [`${id(1)}.data`, 0], [`${id(1)}.part`, part], ...(mark ? [[`${id(1)}.other`, ""]] : []),
    ]);
    await page.goto(base);

    await says(page, ENTRY, text);
    await says(page, "#entries .name", name);
  }
});

// Test clock: the waits between attempts end when `tick` says so.
const CLOCK = `
  const told = new BroadcastChannel("told");
  const real = setTimeout;
  let due = null;
  self.setTimeout = (run, delay) => {
    if (![35000, 60000, 120000, 240000, 300000].includes(delay)) return real(run, delay);
    due = run;
    told.postMessage({ wait: delay / 1000 });
    return 0;
  };
  new BroadcastChannel("tick").onmessage = ({ data }) => {
    for (let i = 0; i < data; i += 1) due();
  };
`;

/**
 * One step for each request of a worker, the last one for all that follow. A number is a transfer
 * of that many bytes, cut unless it reaches the end. `{ stall }` sends them, then nothing.
 */
const fake = (steps, size) => `
  const steps = ${JSON.stringify(steps)};
  let at = 0;
  self.fetch = async (url, { headers, signal, cache }) => {
    const step = steps[Math.min(at++, steps.length - 1)];
    const from = Number(/\\d+/.exec(headers.Range ?? "")?.[0] ?? 0);
    const size = Number(new URL(url, location).searchParams.get("size") ?? ${size});
    told.postMessage({ request: from, cache });
    if (step === "down") throw new TypeError("no answer");
    const aborted = (fail) => signal.addEventListener("abort", () => fail(signal.reason));
    if (step === "hang") return new Promise((_, reject) => aborted(reject));
    if (step.status) return new Response(step.body ?? JSON.stringify({ error: step.error }), step);
    const length = Math.min(step.stall ?? step, size - from);
    let sent = false;
    const body = new ReadableStream(
      {
        pull(controller) {
          if (!sent && length > 0) {
            sent = true;
            return controller.enqueue(new Uint8Array(length));
          }
          if (from + length === size) return controller.close();
          if (step.stall === undefined) return controller.error(new TypeError("cut"));
          return new Promise(() => aborted((reason) => controller.error(reason)));
        },
      },
      { highWaterMark: 0 },
    );
    const range = from > 0 && { "Content-Range": "bytes " + from + "-" + (size - 1) + "/" + size };
    const answered = { "Content-Length": size - from, "Content-Disposition": "attachment; filename*=UTF-8''Made-up.File.tar", ...range };
    return new Response(body, { status: from > 0 ? 206 : 200, headers: answered });
  };
`;

const K = 1024;

/** Collects what the workers made from now on tell the test. */
const listen = (page) =>
  page.evaluate(() => {
    window.told = [];
    window.workers = [];
    window.ended = [];
    // Once for each page.
    if (window.clockTick) return;
    new BroadcastChannel("told").onmessage = ({ data }) => window.told.push(data);
    window.clockTick = new BroadcastChannel("tick");
    window.Worker = class extends Worker {
      constructor(url) {
        super(url);
        window.workers.push(this);
        this.addEventListener("message", ({ data }) => {
          if (["complete", "interrupted", "failed", "cancelled"].includes(data.state)) window.ended.push(data.state);
        });
      }
    };
  });

async function scripted(page, steps, { size = 100 * K, more = "" } = {}) {
  await page.unrouteAll();
  await inWorker(page, CLOCK + fake(steps, size) + more);
  await listen(page);
}

const waits = (page) => page.evaluate(() => window.told.filter((m) => m.wait).map((m) => m.wait));
const froms = (page) => page.evaluate(() => window.told.filter((m) => "request" in m).map((m) => m.request));

/** Ends the `n`-th wait, whose timer fires `times` times. */
async function tick(page, n, times = 1) {
  await page.waitForFunction((n) => window.told.filter((m) => m.wait).length >= n, n);
  await page.evaluate((times) => window.clockTick.postMessage(times), times);
}

const willResumeText = (stored, size, attempt) =>
  new RegExp(
    `^The download was interrupted\\. ${stored} of ${size} are kept\\. The page tries again after \\d\\d:\\d\\d:\\d\\d, attempt ${attempt} of 5\\. Keep this page open\\.$`,
  );
const willResume = (page, stored, size, attempt) =>
  page.waitForFunction(
    ([selector, pattern]) => new RegExp(pattern).test(document.querySelector(selector)?.textContent),
    [ENTRY, willResumeText(stored, size, attempt).source],
  );

/** Waits for the announce of the next attempt, and gives it up. */
async function stopTrying(page, stored, size) {
  await willResume(page, stored, size, 1);
  await press(page, "Stop trying");
  await says(page, ENTRY, keptText(stored, size));
}

const SPENT = "Stopped after 5 attempts without progress.";

/** A signed in page whose workers follow `steps`, after "Download". */
async function downloading(steps, options) {
  const page = await found("made up file");
  await scripted(page, steps, options);
  await press(page, "Download");
  return page;
}

test("5 attempts in a row without progress end them, and progress or Resume counts again", async () => {
  const page = await downloading([10 * K, 0, 0, 0, 0, 10 * K, 0]);

  for (const [n, attempt, stored] of [
    [1, 1, "10 KB"],
    [2, 2, "10 KB"],
    [3, 3, "10 KB"],
    [4, 4, "10 KB"],
    [5, 5, "10 KB"],
    [6, 1, "20 KB"],
    [7, 2, "20 KB"],
    [8, 3, "20 KB"],
    [9, 4, "20 KB"],
    [10, 5, "20 KB"],
  ]) {
    await willResume(page, stored, "100 KB", attempt);
    assert.equal(await warns(page), true);
    // The lock is kept through the waits.
    assert.equal(await page.evaluate(async () => (await navigator.locks.query()).held.length), 1);
    await tick(page, n);
  }

  const kept = keptText("20 KB", "100 KB");
  await says(page, ENTRY, `${SPENT} ${CUT} ${kept}`);
  assert.equal(await warns(page), false);
  assert.deepEqual(await waits(page), [35, 60, 120, 240, 300, 35, 60, 120, 240, 300]);
  assert.deepEqual(await froms(page), [0, ...Array(5).fill(10 * K), ...Array(5).fill(20 * K)]);
  assert.deepEqual(await page.evaluate(() => window.told.filter((m) => m.cache).map((m) => m.cache)), Array(11).fill("no-store"));
  assert.deepEqual(await page.evaluate(() => window.ended), ["interrupted"]);
  await released(page);

  await press(page, "Resume");
  await willResume(page, "10 KB", "100 KB", 1);
});

test("there are 50 attempts in all, even with progress", async () => {
  const page = await downloading([1]);

  for (let n = 1; n <= 50; n += 1) await tick(page, n);

  await says(page, ENTRY, `Stopped after 50 attempts. ${CUT} ${keptText("0 KB", "100 KB")}`);
  assert.deepEqual(await froms(page), Array.from({ length: 51 }, (_, i) => i));
  assert.equal((await files(page))[(await storedNames(page))[0]], 51);
});

test("a file that arrives in pieces is complete after more than 5 attempts", async () => {
  const page = await downloading([10 * K]);

  for (let n = 1; n <= 9; n += 1) await tick(page, n);

  await says(page, ENTRY, COMPLETE);
  assert.deepEqual(await waits(page), Array(9).fill(35));
});

test("a daemon that stays away gets 5 attempts, and Resume works once it is back", async () => {
  const page = await downloading([10 * K, "down"]);

  for (let n = 1; n <= 5; n += 1) await tick(page, n);

  await says(page, ENTRY, `${SPENT} ${UNREACHABLE} ${keptText("10 KB", "100 KB")}`);
  assert.deepEqual(await waits(page), [35, 60, 120, 240, 300]);
  assert.equal((await froms(page)).length, 6);
  await scripted(page, [100 * K]);
  await press(page, "Resume");
  await says(page, ENTRY, COMPLETE);
});

test("each cause that can go away by itself is tried again", async () => {
  const page = await interrupted(K, 100 * K);
  for (const step of [
    0,
    "down",
    { status: 409, error: "bot_busy" },
    ...["bot_offline", "bot_queued", "bot_refused", "transfer_failed", "made_up"].map((error) => ({ status: 502, error })),
    ...["network_down", "too_many_downloads", "unavailable"].map((error) => ({ status: 503, error })),
    { status: 504, error: "bot_silent" },
    { status: 502, body: "<h1>Bad gateway</h1>" },
  ]) {
    await scripted(page, [10 * K, step]);
    await press(page, "Resume");
    await willResume(page, "10 KB", "100 KB", 1);
    await tick(page, 1);
    await willResume(page, "10 KB", "100 KB", 2);
    await press(page, "Stop trying");
    await says(page, ENTRY, keptText("10 KB", "100 KB"));
  }
});

test("each other cause ends the attempts at once", async () => {
  const page = await interrupted(K, 100 * K);
  const kept = keptText("10 KB", "100 KB");
  const failing = (method) => `
    const method = FileSystemSyncAccessHandle.prototype.${method};
    FileSystemSyncAccessHandle.prototype.${method} = function (...given) {
      if (at > 1) throw new DOMException("no", "InvalidStateError");
      return method.apply(this, given);
    };`;
  const noRoom = `let estimates = 0;
    StorageManager.prototype.estimate = async () => ({ quota: ++estimates > 1 ? 1024 : 1e12, usage: 0 });`;
  const refused = (status, error) => ({ status, error });
  const WRITE = "The browser could not write the file.";
  for (const [step, text, more] of [
    [refused(400, "invalid_pack"), "The daemon cannot read this request. Search again and retry."],
    [refused(404, "unknown_pack"), "This pack is no longer in the index. Search again."],
    [refused(502, "no_such_pack"), "The bot says that this pack does not exist. Its list may have changed."],
    [refused(502, "offer_refused"), "The bot offered the file in a way that the daemon does not support. Choose another bot."],
    [refused(502, "address_refused"), "The bot gave a private address, and the daemon does not connect to those. Choose another bot."],
    [refused(500, "internal"), UNKNOWN],
    [{ status: 200, body: "abc" }, NO_SIZE],
    [{ status: 200, headers: { "Content-Length": 100 * K } }, NOT_REST],
    [0, `Not enough room in the browser. The rest of this file needs 90 KB, and the browser reports about 1 KB left. Nothing was asked of the bot. Remove stored files from the browser, or free some space on this disk.`, noRoom],
    [K, WRITE, failing("write")],
    // A flush that fails on a cut.
    [0, WRITE, failing("flush")],
  ]) {
    await scripted(page, [10 * K, step], { more });
    await press(page, "Resume");
    await tick(page, 1);
    await says(page, ENTRY, `${text} ${kept}`);
    assert.deepEqual(await page.evaluate(() => window.ended), ["interrupted"]);
    await released(page);
  }

  await scripted(page, [10 * K, refused(502, "not_resumed")]);
  await press(page, "Resume");
  await tick(page, 1);
  await says(page, ENTRY, notContinued("10 KB", "100 KB"));

  await scripted(page, [10 * K, refused(401, "invalid_token")]);
  await press(page, "Resume");
  await tick(page, 1);
  await says(page, ENTRY, `${REFUSED_TOKEN} ${kept}`);
  await says(page, "#token-status", "The daemon no longer accepts this token. Enter it again.");
  await enter(page, TOKEN);
  await page.locator("#query").waitFor();

  await scripted(page, [10 * K, refused(409, "other_file")]);
  await press(page, "Resume");
  await tick(page, 1);
  await says(page, ENTRY, anotherFile("10 KB", "100 KB"));
  assert.ok((await storedNames(page)).includes(`${id(1)}.other`));
});

test("each attempt asks for the token of the tab, and without one there is none", async () => {
  const page = await downloading([10 * K, 0, 100 * K]);
  await willResume(page, "10 KB", "100 KB", 1);

  await press(page, "Forget token");
  await enter(page, TOKEN);
  await page.locator("#query").waitFor();
  await tick(page, 1);
  await willResume(page, "10 KB", "100 KB", 2);
  await press(page, "Forget token");
  await tick(page, 2);

  await says(page, ENTRY, `${NO_TOKEN} ${keptText("10 KB", "100 KB")}`);
  assert.equal((await froms(page)).length, 2);
});

test("a timer that is very late gives one request, and the next wait starts after it", async () => {
  const page = await downloading([10 * K, 0]);

  await tick(page, 1, 3);

  await willResume(page, "10 KB", "100 KB", 2);
  assert.deepEqual(await waits(page), [35, 60]);
  assert.equal((await froms(page)).length, 2);
});

const stop = (page) => page.evaluate(() => window.workers.at(-1).postMessage({ stop: true }));

/** What a stop leaves: one last message, `requests` requests and a free lock. */
async function stopped(page, kept, requests) {
  await says(page, ENTRY, kept);
  assert.deepEqual(await page.evaluate(() => window.ended), ["interrupted"]);
  assert.equal((await froms(page)).length, requests);
  assert.equal(await warns(page), false);
  await released(page);
}

test("Stop trying ends the wait, and nothing is asked after it", async () => {
  const page = await downloading([10 * K]);
  await willResume(page, "10 KB", "100 KB", 1);
  await control(page, "Stop trying").focus();

  await page.keyboard.press("Enter");

  await stopped(page, keptText("10 KB", "100 KB"), 1);
  await focusIsOn(page, "LI");
  assert.deepEqual(await buttons(page), ["Resume", "Remove from browser"]);
  await tick(page, 1);
  assert.equal((await froms(page)).length, 1);
});

test("a stop ends a download during the ask for the token, a request and a transfer", async () => {
  const unanswered = `const post = postMessage;
    self.postMessage = (message) => {
      if (message.state === "ask") return told.postMessage({ asked: true });
      post(message);
    };`;

  const asking = await downloading([10 * K], { more: unanswered });
  await tick(asking, 1);
  await asking.waitForFunction(() => window.told.some((m) => m.asked));
  await press(asking, "Stop trying");
  await stopped(asking, keptText("10 KB", "100 KB"), 1);

  const requesting = await downloading([10 * K, "hang"]);
  await tick(requesting, 1);
  await requesting.waitForFunction(() => window.told.filter((m) => "request" in m).length === 2);
  await stop(requesting);
  await stopped(requesting, keptText("10 KB", "100 KB"), 2);

  const transferring = await downloading([10 * K, { stall: 10 * K }]);
  await tick(transferring, 1);
  await hasBytes(transferring, 20 * K);
  await stop(transferring);
  await stopped(transferring, keptText("20 KB", "100 KB"), 2);
});

test("a stop that comes once every byte is there does not stop the completion", async () => {
  const page = await downloading([100 * K], {
    more: `const read = ReadableStreamDefaultReader.prototype.read;
      ReadableStreamDefaultReader.prototype.read = async function () {
        const chunk = await read.call(this);
        if (chunk.done) {
          told.postMessage({ done: true });
          await new Promise((go) => addEventListener("message", ({ data }) => data.stop && go()));
        }
        return chunk;
      };`,
  });
  await page.waitForFunction(() => window.told.some((m) => m.done));

  await stop(page);

  await says(page, ENTRY, COMPLETE);
  assert.deepEqual(await page.evaluate(() => window.ended), ["complete"]);
});

test("automatic attempts are announced once each, then where they stop", async () => {
  const page = await found("made up file");
  await scripted(page, [10 * K, 0, 0, 100 * K]);
  await page.evaluate(() => {
    window.said = [];
    const status = document.querySelector("#downloads-status");
    new MutationObserver(() => window.said.push(status.textContent)).observe(status, { childList: true });
  });
  await press(page, "Download");

  for (let n = 1; n <= 3; n += 1) await tick(page, n);
  await says(page, ENTRY, COMPLETE);

  const said = await page.evaluate(() => window.said);
  const prefix = "Made-up.File.tar: ";
  assert.match(said[3].replace(prefix, ""), willResumeText("10 KB", "100 KB", 1));
  assert.deepEqual(
    said.toSpliced(3, 1),
    ["Checking the room in the browser.", WAITING, RUNNING, RUNNING, COMPLETE].map((text) => prefix + text),
  );
});

test("three cuts resume by themselves, and the file has the bytes of the bot", async () => {
  const page = await found("made up thrice");
  await inWorker(page, CLOCK);
  await listen(page);
  const content = bytes(4 * MIB);
  let connected = offer("ThriceBot", FILES.ThriceBot, content.length);
  await press(page, "Download");
  let socket = await connected;
  for (let cuts = 1; cuts <= 3; cuts += 1) {
    socket.write(content.subarray((cuts - 1) * MIB, cuts * MIB));
    await hasBytes(page, cuts * MIB);
    socket.destroy();
    await willResume(page, `${cuts} MB`, "4 MB", 1);
    connected = offer("ThriceBot", FILES.ThriceBot, content.length);
    await tick(page, cuts);
    socket = await connected;
    assert.equal(socket.position, cuts * MIB);
  }
  socket.end(content.subarray(3 * MIB));

  await says(page, ENTRY, COMPLETE);
  assert.equal(sha256((await saved(page)).data), sha256(content));
  assert.deepEqual(await waits(page), [35, 35, 35]);
});

const TAR = "Made-up.File.tar";

/** A signed in page on the result of `TAR`, with partial files of 1 KB of 2 KB, by what their records change. */
async function resultOf(...partials) {
  const page = await seeded(
    partials.flatMap((more, i) => [
      [`${id(i + 1)}.data`, 1024],
      [`${id(i + 1)}.part`, record(2048, { name: TAR, ...more })],
    ]),
  );
  await page.goto(base);
  await enter(page, TOKEN);
  await search(page, "made up tar");
  await says(page, "#results-title", '1 pack for "made up tar"');
  await page.locator("#entries li").nth(partials.length - 1).waitFor();
  return page;
}

test("Download on the result of an interrupted pack resumes the newest partial file of it", async () => {
  const page = await resultOf({ started: 1 }, { started: 2 });
  let asked;
  await page.route("**/api/download*", (route) => {
    asked = route.request();
    return route.fulfill({ status: 200, body: Buffer.alloc(2048) });
  });

  await press(page, "Download");

  await says(page, RESULT, COMPLETE);
  await says(page, ENTRY, COMPLETE);
  assert.equal(new URL(asked.url()).searchParams.get("name"), TAR);
  assert.equal(downloadRequests(page).length, 1);
  assert.equal(await page.locator("#entries li").count(), 2);
  assert.deepEqual(
    (await storedNames(page)).filter((name) => name.endsWith(".done")),
    [`${id(2)}.done`],
  );
});

test("Download starts a new file for another name or pack, and for a file that cannot go on", async () => {
  for (const [more, mark] of [
    [{ name: "older.bin" }, false],
    [{ number: 2 }, false],
    [{}, true],
  ]) {
    const page = await seeded([
      [`${id(1)}.data`, 1024], [`${id(1)}.part`, record(2048, { name: TAR, ...more })],
      ...(mark ? [[`${id(1)}.other`, ""]] : []),
    ]);
    await page.goto(base);
    await enter(page, TOKEN);
    await search(page, "made up tar");
    await page.locator("#entries li").waitFor();
    await page.route("**/api/download*", (route) => route.fulfill({ status: 200, body: "abc" }));

    await press(page, "Download");

    await says(page, RESULT, COMPLETE);
    assert.equal(downloadRequests(page).length, 1);
    assert.ok(!downloadRequests(page)[0].includes("name="));
    assert.equal(await page.locator("#entries li").count(), 2);
    await page.context().close();
  }
});

test("Download on the result of a download that waits asks at once", async () => {
  const page = await downloading([10 * K, 100 * K]);
  await willResume(page, "10 KB", "100 KB", 1);
  await search(page, "made up tar");
  await says(page, "#results-title", '1 pack for "made up tar"');

  await press(page, "Download");

  await says(page, RESULT, COMPLETE);
  assert.deepEqual(await froms(page), [0, 10 * K]);
  assert.equal(await page.locator("#entries li").count(), 1);
});

test("the end of another wait does not end this one", async () => {
  const page = await downloading([10 * K]);
  await willResume(page, "10 KB", "100 KB", 1);

  await page.evaluate(() => {
    const worker = window.workers.at(-1);
    window.states = [];
    worker.addEventListener("message", ({ data }) => window.states.push(data.state));
    worker.postMessage({ now: 2 });
    worker.postMessage({ stop: true });
  });

  await says(page, ENTRY, keptText("10 KB", "100 KB"));
  assert.deepEqual(await page.evaluate(() => window.states), ["interrupted"]);
});

test("the result button of a second tab asks nothing, also once the first tab is done", async () => {
  const first = await resultOf({});
  const second = await first.context().newPage();
  await second.goto(base);
  await enter(second, TOKEN);
  await search(second, "made up tar");
  await says(second, ENTRY, KEPT);
  let take;
  const held = new Promise((caught) => (take = caught));
  await first.route("**/api/download*", take);
  await press(first, "Download");
  const route = await bounded(held, "the request of the first tab");

  await press(second, "Download");

  await says(second, RESULT, ELSEWHERE);
  await json(route, 500, { error: "internal" });
  await says(second, RESULT, KEPT);
  await says(second, ENTRY, KEPT);
  // The requests of both tabs are counted together.
  assert.equal(downloadRequests(first).length, 1);
});

test("Download resumes a file that the daemon named differently from its result", async () => {
  const page = await found("made up odd");
  const content = bytes(MIB);
  let connected = offer("OddBot", FILES.OddBot, content.length);
  await press(page, "Download");
  const socket = await connected;
  socket.write(content.subarray(0, MIB / 2));
  await hasBytes(page, MIB / 2);
  socket.destroy();
  await stopTrying(page, "512 KB", "1 MB");
  await says(page, "#entries .name", "made up odd_ part_.bin");
  await page.reload();
  await search(page, "made up odd");
  await says(page, "#results-title", '1 pack for "made up odd"');

  connected = offer("OddBot", FILES.OddBot, content.length);
  await press(page, "Download");
  (await connected).end(content);

  await says(page, RESULT, COMPLETE);
  assert.equal(await page.locator("#entries li").count(), 1);
});

test("Download on the result of a file that another tab has leads to its entry", async () => {
  const first = await resultOf({});
  await lock(first, id(1));
  const second = await first.context().newPage();
  await second.goto(base);
  await enter(second, TOKEN);
  await search(second, "made up tar");
  await says(second, "#results-title", '1 pack for "made up tar"');
  await says(second, ENTRY, ELSEWHERE);

  await press(second, "Download");

  await says(second, RESULT, ELSEWHERE);
  assert.equal(await second.evaluate(() => document.activeElement.matches("#entries li")), true);
  assert.equal(await second.locator("#entries li").count(), 1);
  assert.deepEqual(downloadRequests(first), []);
});

test("ending a wait with Download on a result is announced", async () => {
  const page = await downloading([10 * K, "hang"]);
  await willResume(page, "10 KB", "100 KB", 1);
  await search(page, "made up tar");
  await says(page, "#results-title", '1 pack for "made up tar"');

  await press(page, "Download");

  await says(page, "#downloads-status", `${TAR}: ${ASKING}`);
});

/** How to bring the partial file of a page to each state, and the buttons its entry then has. */
const PARTIAL_STATES = {
  interrupted: {
    buttons: ["Resume", "Remove from browser"],
    reach: (page) => says(page, ENTRY, keptText("10 KB", "100 KB")),
  },
  "will-resume": {
    buttons: ["Stop trying"],
    reach: async (page) => {
      await scripted(page, [10 * K, 0]);
      await press(page, "Resume");
      await willResume(page, "10 KB", "100 KB", 1);
    },
  },
  running: {
    buttons: ["Cancel"],
    reach: async (page) => {
      await scripted(page, [{ stall: 10 * K }]);
      await press(page, "Resume");
      await says(page, ENTRY, RUNNING);
    },
  },
  "asking-again": {
    buttons: ["Cancel"],
    reach: async (page) => {
      await page.route("**/api/download*", () => {});
      await press(page, "Resume");
      await says(page, ENTRY, ASKING);
    },
  },
  "another-tab": {
    buttons: [],
    reach: async (page) => {
      await lock(page, id(1));
      await press(page, "Resume");
      await says(page, ENTRY, ELSEWHERE);
    },
  },
  "not-continued": {
    buttons: ["Resume", "Start again", "Remove from browser"],
    reach: async (page) => {
      await page.route("**/api/download*", (route) => json(route, 502, { error: "not_resumed" }));
      await press(page, "Resume");
      await says(page, ENTRY, notContinued("10 KB", "100 KB"));
    },
  },
  "another-file": {
    buttons: ["Start again", "Remove from browser"],
    reach: async (page) => {
      await page.route("**/api/download*", (route) => json(route, 409, { error: "other_file" }));
      await press(page, "Resume");
      await says(page, ENTRY, anotherFile("10 KB", "100 KB"));
    },
  },
  "stopped-after-attempts": {
    buttons: ["Resume", "Remove from browser"],
    reach: async (page) => {
      await scripted(page, [10 * K, 0]);
      await press(page, "Resume");
      for (let n = 1; n <= 5; n += 1) await tick(page, n);
      await says(page, ENTRY, `${SPENT} ${CUT} ${keptText("10 KB", "100 KB")}`);
    },
  },
};

/** A signed in tab with a partial file of 10 KB of 100 KB. Collects what is announced from then on. */
async function partialNamed(name) {
  const page = await seeded([
    [`${id(1)}.data`, 10 * K],
    [`${id(1)}.part`, record(100 * K, { name })],
  ]);
  await page.goto(base);
  await enter(page, TOKEN);
  await page.locator("#query").waitFor();
  await page.locator("#entries li").waitFor();
  await page.evaluate(() => {
    window.said = [];
    const status = document.querySelector("#downloads-status");
    new MutationObserver(() => window.said.push(status.textContent)).observe(status, { childList: true });
  });
  return page;
}

const dialogButtons = ["Remove from browser", "Start again", "Cancel"];

test("each state of a partial file is announced once and fits a screen of 320px", async () => {
  for (const colorScheme of ["light", "dark"]) {
    for (const [state, { buttons: expected, reach }] of Object.entries(PARTIAL_STATES)) {
      const page = await partialNamed(LONG);
      await page.setViewportSize({ width: 320, height: 640 });
      await page.emulateMedia({ colorScheme });
      const overflow = (selector) => page.$eval(selector, (node) => node.scrollWidth - node.clientWidth);

      await reach(page);

      assert.deepEqual(await buttons(page), expected, state);
      assert.equal(await overflow("html"), 0, state);
      const said = await page.evaluate(() => window.said);
      // Opening the page is no change.
      const now = state === "interrupted" ? [] : [`${LONG}: ${await page.textContent(ENTRY)}`];
      assert.deepEqual(said.filter((text) => text === now[0]), now, state);
      assert.ok(said.every((text, i) => text !== said[i - 1]), state);
      for (const opener of dialogButtons.filter((button) => expected.includes(button))) {
        await press(page, opener);
        assert.equal(await overflow("html"), 0, `${state} ${opener}`);
        assert.equal(await overflow("#remove-dialog"), 0, `${state} ${opener}`);
        await press(page, "Keep");
      }
      await page.context().close();
    }
  }
});

test("a partial file is resumed, started again, stopped and removed with the keyboard only", async () => {
  const name = "part.bin";
  const page = await partialNamed(name);
  const key = (which) => page.keyboard.press(which);
  const tabTo = async (label) => {
    await key("Tab");
    await focusIsOn(page, `${label} ${name}`);
  };
  const answer = async (status, body) => {
    await page.unrouteAll();
    await page.route("**/api/download*", (route) => json(route, status, body));
  };
  await answer(502, { error: "not_resumed" });
  // From the search field back to the header, then to the entry.
  await key("Shift+Tab");
  await key("Shift+Tab");
  await focusIsOn(page, "show-downloads");
  await key("Enter");
  await tabTo("Resume");

  await key("Enter");
  await says(page, ENTRY, notContinued("10 KB", "100 KB"));
  await focusIsOn(page, "LI");
  await tabTo("Resume");
  await tabTo("Start again");
  for (const keep of ["Enter", "Escape"]) {
    await key("Enter");
    assert.equal(await focused(page), "keep");
    await key(keep);
    await focusIsOn(page, `Start again ${name}`);
  }
  await answer(502, { error: "bot_offline" });
  await key("Enter");
  await key("Tab");
  await key("Enter");
  await says(page, ENTRY, `The bot is not on the network. Try again later, or choose another bot. ${keptText("10 KB", "100 KB")}`);
  await focusIsOn(page, "LI");

  await page.unrouteAll();
  await scripted(page, [10 * K, 0]);
  await tabTo("Resume");
  await key("Enter");
  await willResume(page, "10 KB", "100 KB", 1);
  await focusIsOn(page, "LI");
  await tabTo("Stop trying");
  await key("Enter");
  await says(page, ENTRY, keptText("10 KB", "100 KB"));
  await focusIsOn(page, "LI");

  // Another tab takes the file while the dialog is open.
  await tabTo("Resume");
  await tabTo("Remove from browser");
  await key("Enter");
  await lock(page, id(1));
  await key("Tab");
  await key("Enter");
  await says(page, ENTRY, ELSEWHERE);
  await focusIsOn(page, "LI");
  await page.evaluate(() => window.release());
  await says(page, ENTRY, keptText("10 KB", "100 KB"));

  await tabTo("Resume");
  await tabTo("Remove from browser");
  await key("Enter");
  await key("Tab");
  await key("Enter");
  await says(page, "#downloads-note", "No downloads in this browser.");
  await focusIsOn(page, "downloads-title");
});

test("screenshots of a partial file", { skip: !screenshots && "XDCC_SCREENSHOTS is not set" }, async () => {
  await mkdir(screenshots, { recursive: true });
  for (const [state, { buttons: offered, reach }] of Object.entries(PARTIAL_STATES)) {
    const page = await partialNamed("Made-up.Show.S01E02.720p.mkv");
    await reach(page);
    for (const [device, viewport] of [
      ["phone", { width: 390, height: 844 }],
      ["desktop", { width: 1280, height: 800 }],
    ]) {
      for (const colorScheme of ["light", "dark"]) {
        await page.setViewportSize(viewport);
        await page.emulateMedia({ colorScheme });
        const path = (view) => join(screenshots, `${view}-${device}-${colorScheme}.png`);
        await page.screenshot({ path: path(state), fullPage: true });
        for (const opener of dialogButtons.filter((button) => offered.includes(button))) {
          // The removal of a partial file looks the same from every state.
          if (opener === "Remove from browser" && state !== "interrupted") continue;
          await press(page, opener);
          const names = { "Start again": `start-again-${state}`, Cancel: `cancel-${state}` };
          await page.screenshot({ path: path(names[opener] ?? "remove-partial") });
          await press(page, "Keep");
        }
      }
    }
    await page.context().close();
  }
});

const line = (page) => page.textContent("#entries .progress");

/** A download on a clock that only `second` moves, and what its worker would say. */
async function clocked() {
  const page = await downloading(["hang"]);
  await says(page, ENTRY, WAITING);
  await page.clock.install({ time: 0 });
  await page.clock.pauseAt(1000);
  const tell = (data) => page.evaluate((data) => window.workers.at(-1).onmessage({ data }), data);
  const record = (size) => ({ name: TAR, size, network: "example", bot: "ExampleBot", number: 1, started: 1 });
  const running = (size, written) => tell({ state: "running", record: record(size), written });
  const second = async (written) => {
    await tell({ state: "progress", written });
    await page.clock.runFor(1000);
    return line(page);
  };
  return { page, tell, record, running, second };
}

test("the progress of a transfer has its speed from 3 seconds and its time left from 10", async () => {
  const { page, tell, record, running, second } = await clocked();
  await running(100 * MIB, 0);
  assert.equal(await line(page), "0%");
  const status = await page.textContent("#downloads-status");

  for (let s = 1; s <= 10; s += 1) {
    const text = await second(s * MIB);
    const speed = s < 3 ? "" : ", 1 MB/s";
    assert.equal(text, `${s}%${speed}${s < 10 ? "" : ", about 2 min left"}`);
  }
  for (let silent = 1; silent <= 12; silent += 1) {
    const text = await second(10 * MIB);
    assert.ok(!text.includes(" 0 KB/s"), text);
    if (silent >= 5) assert.equal(text, silent < 10 ? "10%" : "10%, no data arriving");
  }
  assert.match(await second(11 * MIB), /^11%, [\d.]+ KB\/s, /);
  for (let s = 12; s <= 15; s += 1) await second(s * MIB);
  assert.match(await second(16 * MIB), /^16%, 1 MB\/s, /);

  // A timer that is a minute late counts nothing of what came meanwhile.
  await tell({ state: "progress", written: 76 * MIB });
  await page.clock.fastForward(60_000);
  assert.equal(await line(page), "76%");
  for (const [s, text] of [[77, "77%"], [78, "78%"], [79, "79%, 1 MB/s"]]) assert.equal(await second(s * MIB), text);
  assert.equal(await page.textContent("#downloads-status"), status);

  await tell({ state: "interrupted", code: "cut", record: record(100 * MIB), stored: 79 * MIB });
  assert.equal(await page.locator("#entries .progress").isHidden(), true);
  assert.equal(await page.locator("#packs .progress").count(), 0);
});

test("the speed does not count the bytes already there, and the time left is rounded up", async () => {
  const { page, running, second } = await clocked();
  await running(100 * MIB, 60 * MIB);
  assert.equal(await line(page), "60%");
  for (const [s, text] of [[61, "61%"], [62, "62%"], [63, "63%, 1 MB/s"]]) assert.equal(await second(s * MIB), text);

  // 1000 bytes a second, for 10 seconds.
  for (const [left, text] of [
    [59, "less than 1 min left"],
    [60, "about 1 min left"],
    [59 * 60, "about 59 min left"],
    [59 * 60 + 1, "about 1 h left"],
    [2 * 3600 + 600, "about 2 h 10 min left"],
    [24 * 3600, "1 day or more left"],
  ]) {
    await running(10_000 + 1000 * left, 0);
    for (let s = 1; s < 10; s += 1) await second(1000 * s);
    assert.equal((await second(10_000)).split(", ").at(-1), text);
  }
  await running(0, 0);
  assert.equal(await page.locator("#entries .progress").isHidden(), true);
});

test("the progress of a real transfer is the part of the file that is there", async () => {
  const page = await found("made up progress");
  const connected = offer("ProgressBot", FILES.ProgressBot, MIB);
  await press(page, "Download");
  (await connected).write(bytes(MIB / 2));

  await page.waitForFunction(() => document.querySelector("#entries .progress").textContent.startsWith("50%"));
});

test("what happens behind a dialog is said once it closes", async () => {
  for (const close of [(page) => press(page, "Keep"), (page) => page.keyboard.press("Escape")]) {
    const page = await interrupted();
    // By bot, as each is asked for once.
    const routes = {};
    await page.route("**/api/download*", (route) => {
      routes[new URL(route.request().url()).searchParams.get("bot")] = route;
    });
    for (const words of ["made up tar", "made up cut"]) {
      const sent = page.waitForRequest("**/api/download*");
      await search(page, words);
      await says(page, "#results-title", `1 pack for "${words}"`);
      await press(page, "Download");
      await sent;
    }
    await press(page, "Remove from browser");
    const before = await page.textContent("#downloads-status");
    await page.evaluate(() => {
      const status = document.querySelector("#downloads-status");
      window.said = [];
      new MutationObserver(() => window.said.push(status.textContent)).observe(status, { childList: true });
    });

    await routes.ExampleBot.fulfill({ status: 200, body: "abc" });
    await says(page, "#entries li:nth-child(2) .state", COMPLETE);
    await json(routes.CutBot, 500, { error: "internal" });
    await says(page, ENTRY, UNKNOWN);
    assert.equal(await page.textContent("#downloads-status"), before);

    await close(page);

    const both = `pack-1: ${COMPLETE} made up cut.bin: ${UNKNOWN}`;
    await says(page, "#downloads-status", both);
    assert.deepEqual(await page.evaluate(() => window.said), [both]);
    await page.context().close();
  }
});

test("the second click of a double click does nothing on an entry or in the dialog", async () => {
  const page = await oneStored();
  await page.evaluate(() => {
    const real = FileSystemDirectoryHandle.prototype.getFileHandle;
    window.reads = 0;
    // Each save starts with one.
    FileSystemDirectoryHandle.prototype.getFileHandle = function (...given) {
      window.reads += 1;
      return real.apply(this, given);
    };
  });

  await control(page, "Save to disk").dblclick();

  await says(page, ENTRY, ASKED);
  assert.equal(await page.evaluate(() => window.reads), 1);

  await press(page, "Remove from browser");
  await control(page, "Remove").dispatchEvent("click", { detail: 2 });
  assert.equal(await dialog(page).isVisible(), true);
  assert.equal((await storedNames(page)).length, 2);

  await control(page, "Remove").press("Enter");
  await says(page, "#downloads-note", "No downloads in this browser.");
  assert.deepEqual(await files(page), {});
});

test("a file that cannot be read is not deleted by the resume or start again that failed on it", async () => {
  for (const [mark, act, shown] of [
    [false, (page) => press(page, "Resume"), KEPT],
    [true, startAgain, anotherFile("1 KB", "2 KB")],
  ]) {
    const page = await seeded([
      [`${id(1)}.data`, 1024], [`${id(1)}.part`, record(2048)], ...(mark ? [[`${id(1)}.other`, ""]] : []),
    ]);
    await page.goto(base);
    await enter(page, TOKEN);
    await page.locator("#entries li").waitFor();
    const before = await files(page);
    await inWorker(
      page,
      `const get = FileSystemDirectoryHandle.prototype.getFileHandle;
      FileSystemDirectoryHandle.prototype.getFileHandle = function (name, options) {
        if (name.endsWith(".done")) return Promise.reject(new DOMException("no", "InvalidStateError"));
        return get.call(this, name, options);
      };`,
    );

    await act(page);

    await page.waitForFunction(
      (selector) => document.querySelector(selector).textContent.startsWith("The browser could not write the file."),
      ENTRY,
    );
    assert.deepEqual(await files(page), before);
    await says(page, ENTRY, `The browser could not write the file. ${shown}`);
    await page.context().close();
  }
});

const cancel = (page) =>
  page.evaluate(() => {
    const worker = window.workers.at(-1);
    worker.addEventListener("message", ({ data }) => (window.last = data));
    worker.postMessage({ cancel: true });
  });

/** The one last message of the worker, which has freed its lock. */
async function ended(page) {
  await page.waitForFunction(() => window.ended.length > 0);
  assert.equal(await page.evaluate(async () => (await navigator.locks.query()).held.length), 0);
  return page.evaluate(() => window.ended);
}

const requested = (page, count) =>
  page.waitForFunction((count) => window.told.filter((m) => "request" in m).length === count, count);

const unanswered = `const post = postMessage;
  self.postMessage = (message) => {
    if (message.state === "ask") return told.postMessage({ asked: true });
    post(message);
  };`;

const refuseRemoval = `const drop = FileSystemDirectoryHandle.prototype.removeEntry;
  FileSystemDirectoryHandle.prototype.removeEntry = function (name) {
    if (name.endsWith(".data")) return Promise.reject(new DOMException("no", "NoModificationAllowedError"));
    return drop.call(this, name);
  };`;

test("a cancel deletes the files from wherever the transfer is, and nothing is asked after it", async () => {
  const startingAgain = async () => {
    const page = await seeded([[`${id(1)}.data`, K], [`${id(1)}.part`, record(2 * K)], [`${id(1)}.other`, ""]]);
    await page.goto(base);
    await enter(page, TOKEN);
    await scripted(page, ["hang"]);
    await startAgain(page);
    await requested(page, 1);
    return page;
  };
  for (const [requests, reach] of [
    [1, async () => {
      const page = await downloading([10 * K]);
      await willResume(page, "10 KB", "100 KB", 1);
      return page;
    }],
    [1, async () => {
      const page = await downloading([10 * K], { more: unanswered });
      await tick(page, 1);
      await page.waitForFunction(() => window.told.some((m) => m.asked));
      return page;
    }],
    [1, async () => {
      const page = await downloading(["hang"], { more: refuseRemoval });
      await requested(page, 1);
      return page;
    }],
    [2, async () => {
      const page = await downloading([10 * K, "hang"]);
      await tick(page, 1);
      await requested(page, 2);
      return page;
    }],
    [1, async () => {
      const page = await downloading([{ stall: 10 * K }]);
      await hasBytes(page, 10 * K);
      return page;
    }],
    [1, startingAgain],
  ]) {
    const page = await reach();

    await cancel(page);

    assert.deepEqual(await ended(page), ["cancelled"]);
    assert.deepEqual(await files(page), {});
    assert.equal((await froms(page)).length, requests);
    await page.context().close();
  }
});

test("a cancel never deletes a file that has every byte, and says when it cannot delete", async () => {
  // The end of the answer waits for the cancel.
  const held = `const read = ReadableStreamDefaultReader.prototype.read;
    ReadableStreamDefaultReader.prototype.read = async function () {
      const chunk = await read.call(this);
      if (chunk.done) {
        told.postMessage({ done: true });
        await new Promise((go) => addEventListener("message", ({ data }) => data.cancel && go()));
      }
      return chunk;
    };`;
  const noRecord = `const open = FileSystemFileHandle.prototype.createSyncAccessHandle;
    FileSystemFileHandle.prototype.createSyncAccessHandle = function () {
      if (this.name.endsWith(".done")) return Promise.reject(new DOMException("no", "InvalidStateError"));
      return open.call(this);
    };`;
  for (const [steps, more, state, code, kept] of [
    [[100 * K], held, "complete", undefined, [".data", ".done"]],
    [[100 * K], held + noRecord, "interrupted", "write", [".data", ".part"]],
    [[{ stall: 10 * K }], refuseRemoval, "interrupted", "not_removed", [".data", ".part"]],
  ]) {
    const page = await downloading(steps, { more });
    if (more === refuseRemoval) await hasBytes(page, 10 * K);
    else await page.waitForFunction(() => window.told.some((m) => m.done));

    await cancel(page);

    assert.deepEqual(await ended(page), [state]);
    assert.equal(await page.evaluate(() => window.last.code), code);
    assert.deepEqual((await storedNames(page)).map((name) => name.slice(36)), kept);
    assert.equal((await files(page))[(await storedNames(page))[0]], kept.includes(".done") || code === "write" ? 100 * K : 10 * K);
    await page.context().close();
  }
});

test("a cancel of a tab that waits for the file of another deletes nothing", async () => {
  const page = await interrupted();
  await listen(page);
  await lock(page, id(1));
  await press(page, "Resume");
  await says(page, ENTRY, ELSEWHERE);

  await cancel(page);
  await page.evaluate(() => window.release());

  await says(page, ENTRY, KEPT);
  assert.deepEqual(await files(page), ofPartial(1024, 2048));
});

const CANCELLED =
  "Cancelled. Nothing of this download is kept in this browser. The bot may need 30 seconds before it can be asked again.";
const CANCEL_TEXT = (name) =>
  `${name} is incomplete. The part kept in this browser will be deleted. This cannot be undone. To keep it, close this page instead. That stops every download of this page. You can resume them later, if the bots can continue a file.`;

// A close of the dialog moves the focus a task later.
const entryFocused = (page) => page.waitForFunction(() => document.activeElement.matches("#entries li"));

const confirmCancel = async (page) => {
  await press(page, "Cancel");
  await press(page, "Cancel download");
};

/** Collects what is announced from then on. */
const hear = (page) =>
  page.evaluate(() => {
    window.said = [];
    const status = document.querySelector("#downloads-status");
    new MutationObserver(() => window.said.push(status.textContent)).observe(status, { childList: true });
  });

/** What the worker of the newest transfer would say. */
const tellWorker = (page, data) => page.evaluate((data) => window.workers.at(-1).onmessage({ data }), data);

/** A download of the file of `bot`, cut nowhere, with `sent` of its `content` stored. */
async function runningOf(page, bot, content, sent, announced = content.length) {
  const connected = offer(bot, FILES[bot], announced);
  await press(page, "Download");
  const socket = await connected;
  socket.write(content.subarray(0, sent));
  // The page knows of every byte sent.
  await page.waitForFunction(
    (start) => document.querySelector("#entries li:first-child .progress").textContent.startsWith(start),
    `${Math.floor((sent * 100) / announced)}%`,
  );
  return socket;
}

test("a cancel before the offer asks nothing and withdraws the request", async () => {
  const page = await found("made up withdraw");
  const sent = received("WithdrawBot", "XDCC SEND #1");
  await press(page, "Download");
  await says(page, ENTRY, WAITING);
  await sent;
  const withdrawn = received("WithdrawBot", "XDCC CANCEL");

  await press(page, "Cancel");

  await says(page, ENTRY, CANCELLED);
  await says(page, RESULT, CANCELLED);
  assert.equal(await dialog(page).isVisible(), false);
  assert.equal(await page.locator(".state.error").count(), 0);
  assert.deepEqual(await buttons(page), ["Dismiss"]);
  await control(page, "Download").waitFor();
  await entryFocused(page);
  assert.deepEqual(await files(page), {});
  await withdrawn;

  await page.reload();
  await page.locator("#query").waitFor();
  assert.equal(await page.locator("#entries li").count(), 0);
});

test("a confirmed cancel stops the bot and keeps nothing, and Download then starts from 0", async () => {
  const page = await found("made up run");
  const content = bytes(MIB);
  // Far more than is ever sent, so that only the page can end this transfer.
  let socket = await runningOf(page, "RunBot", content, MIB, 64 * MIB);
  // The daemon may reset it, which `once` would take for a failure.
  const closed = new Promise((done) => socket.once("close", done));
  await hear(page);

  await control(page, "Cancel").press("Enter");
  await says(page, "#remove-title", "Cancel this download?");
  await says(page, "#remove-text", CANCEL_TEXT(FILES.RunBot));
  assert.equal(await focusedText(page), "Keep");
  await press(page, "Cancel download");

  await says(page, ENTRY, CANCELLED);
  await entryFocused(page);
  assert.deepEqual(await page.evaluate(() => window.said), [`${FILES.RunBot}: ${CANCELLED}`]);
  assert.deepEqual(await files(page), {});
  // The daemon sees that the page left when it next writes.
  keepSending(socket, MIB);
  await bounded(closed, "the bot connection to close");

  socket = await runningOf(page, "RunBot", content, MIB / 2);
  assert.equal(socket.position, 0);
  assert.equal(await page.locator("#entries li").count(), 1);
  for (const keep of [() => press(page, "Keep"), () => page.keyboard.press("Escape")]) {
    await press(page, "Cancel");
    await keep();
    assert.equal(await dialog(page).isVisible(), false);
    assert.equal(await focusedText(page), "Cancel");
    await says(page, ENTRY, RUNNING);
  }
  socket.end(content.subarray(MIB / 2));
  await says(page, ENTRY, COMPLETE);
  assert.equal(sha256((await saved(page)).data), sha256(content));
});

test("a cut leaves the cancel dialog open, and no request follows the cancel", async () => {
  for (const confirmed of [false, true]) {
    const page = await found("made up lost");
    const socket = await runningOf(page, "LostBot", bytes(MIB), MIB / 2);
    await press(page, "Cancel");

    socket.destroy();
    await willResume(page, "512 KB", "1 MB", 1);
    assert.equal(await dialog(page).isVisible(), true);

    if (confirmed) {
      await press(page, "Cancel download");
      await says(page, ENTRY, CANCELLED);
      assert.deepEqual(await files(page), {});
    } else {
      // The button that opened the dialog is gone.
      await press(page, "Keep");
      await entryFocused(page);
      assert.deepEqual(await buttons(page), ["Stop trying"]);
    }
    assert.equal(downloadRequests(page).length, 1);
    await page.context().close();
  }
});

test("a download that asks again can be cancelled", async () => {
  const page = await downloading([10 * K, "hang"]);
  await tick(page, 1);
  await says(page, ENTRY, ASKING);
  await requested(page, 2);

  await confirmCancel(page);

  await says(page, ENTRY, CANCELLED);
  assert.deepEqual(await files(page), {});
  assert.equal((await froms(page)).length, 2);
});

test("a download that ends behind the cancel dialog closes it and keeps its file", async () => {
  for (const failure of [false, true]) {
    const page = await found("made up end");
    await listen(page);
    const socket = await runningOf(page, "EndBot", bytes(MIB), MIB / 2);
    await hear(page);
    await press(page, "Cancel");

    let text = COMPLETE;
    if (failure) {
      text = `The browser could not write the file. ${keptText("512 KB", "1 MB")}`;
      await hasBytes(page, MIB / 2);
      const record = { name: FILES.EndBot, size: MIB, network: "example", bot: "EndBot", number: 1, started: 1 };
      await tellWorker(page, { state: "interrupted", code: "write", record, stored: MIB / 2 });
    } else {
      socket.end(bytes(MIB / 2, MIB / 2));
    }

    await says(page, ENTRY, text);
    assert.equal(await dialog(page).isVisible(), false);
    await entryFocused(page);
    await says(page, "#downloads-status", `${FILES.EndBot}: ${text}`);
    assert.deepEqual(await page.evaluate(() => window.said), [`${FILES.EndBot}: ${text}`]);
    assert.equal((await storedNames(page)).length, 2);
    await page.context().close();
  }
});

test("a cancel that comes too late or cannot delete keeps the file", async () => {
  // The end of the answer waits for the cancel.
  const held = `const read = ReadableStreamDefaultReader.prototype.read;
    ReadableStreamDefaultReader.prototype.read = async function () {
      const chunk = await read.call(this);
      if (chunk.done) await new Promise((go) => addEventListener("message", ({ data }) => data.cancel && go()));
      return chunk;
    };`;
  for (const [steps, more, text, offered, stored] of [
    [[100 * K], held, COMPLETE, ["Save to disk", "Remove from browser"], 100 * K],
    [
      [{ stall: 10 * K }],
      refuseRemoval,
      `${REMOVAL_FAILED} ${keptText("10 KB", "100 KB")}`,
      ["Resume", "Remove from browser"],
      10 * K,
    ],
  ]) {
    const page = await downloading(steps, { more });
    await hasBytes(page, stored);
    await says(page, ENTRY, RUNNING);
    await page.waitForFunction(() => document.querySelector("#entries .progress").textContent !== "");

    await confirmCancel(page);

    await says(page, ENTRY, text);
    assert.deepEqual(await buttons(page), offered);
    assert.equal((await files(page))[(await storedNames(page))[0]], stored);
    await page.context().close();
  }
});

test("a double click on Cancel leaves Cancelled, which Dismiss removes", async () => {
  const page = await downloading(["hang"]);
  await says(page, ENTRY, WAITING);

  await control(page, "Cancel").dblclick();

  await says(page, ENTRY, CANCELLED);
  assert.equal(await page.locator("#entries li").count(), 1);
  await press(page, "Dismiss");
  await says(page, "#downloads-note", "No downloads in this browser.");
});

test("a download cancelled in one tab is gone in the other", async () => {
  const first = await downloading([{ stall: 10 * K }]);
  await hasBytes(first, 10 * K);
  const second = await first.context().newPage();
  await second.goto(base);
  await says(second, ENTRY, ELSEWHERE);
  assert.equal(await second.locator("#entries button:visible").count(), 0);

  await confirmCancel(first);

  await says(second, ENTRY, GONE);
});

test("cancelling one of three downloads leaves the others, on a screen of 320px", async () => {
  if (screenshots) await mkdir(screenshots, { recursive: true });
  for (const colorScheme of ["light", "dark"]) {
    const page = await interrupted();
    await page.setViewportSize({ width: 320, height: 640 });
    await page.emulateMedia({ colorScheme });
    const shot = (view, fullPage = true) =>
      screenshots && page.screenshot({ path: join(screenshots, `cancel-${view}-320-${colorScheme}.png`), fullPage });
    const overflow = (selector) => page.$eval(selector, (node) => node.scrollWidth - node.clientWidth);
    await page.route("**/api/download*bot=ExampleBot*", () => {});
    await search(page, "made up tar");
    await says(page, "#results-title", '1 pack for "made up tar"');
    await press(page, "Download");
    await says(page, ENTRY, WAITING);
    await search(page, "made up three");
    await says(page, "#results-title", '1 pack for "made up three"');
    await runningOf(page, "ThreeBot", bytes(MIB), MIB / 2);
    const states = () => page.locator("#entries .state").allTextContents();
    assert.deepEqual(await states(), [RUNNING, WAITING, KEPT]);
    assert.equal(await overflow("html"), 0);
    await shot("states");

    await page.locator("#entries li:first-child").getByRole("button", { name: /^Cancel / }).click();
    assert.equal(await overflow("#remove-dialog"), 0);
    await shot("dialog", false);
    await press(page, "Cancel download");

    await says(page, ENTRY, CANCELLED);
    assert.deepEqual(await states(), [CANCELLED, WAITING, KEPT]);
    assert.equal(await overflow("html"), 0);
    await shot("cancelled");
    await page.context().close();
  }
});

test("a download that ends does not close the dialog of a removal", async () => {
  const page = await seeded([
    [`${id(1)}.data`, 10 * K], [`${id(1)}.part`, record(100 * K, { started: 2 })],
    [`${id(2)}.data`, 10 * K], [`${id(2)}.part`, record(100 * K)],
  ]);
  await page.goto(base);
  await enter(page, TOKEN);
  await page.locator("#entries li").nth(1).waitFor();
  await scripted(page, [{ stall: 10 * K }]);
  await page.locator("#entries li:first-child").getByRole("button", { name: /^Resume / }).click();
  await says(page, ENTRY, RUNNING);
  await press(page, "Cancel");
  await press(page, "Keep");
  await press(page, "Remove from browser");

  await tellWorker(page, { state: "interrupted", code: "write", record: JSON.parse(record(100 * K)), stored: 10 * K });

  await says(page, ENTRY, `The browser could not write the file. ${keptText("10 KB", "100 KB")}`);
  assert.equal(await dialog(page).isVisible(), true);
  await says(page, "#remove-title", "Remove this incomplete download?");
});

test("the bytes that come just before a silence are reported", async () => {
  // The one chunk of the answer arrives as two, one right after the other.
  const burst = `const read = ReadableStreamDefaultReader.prototype.read;
    let rest = null;
    ReadableStreamDefaultReader.prototype.read = async function () {
      if (rest !== null) {
        const value = rest;
        rest = null;
        return { done: false, value };
      }
      const chunk = await read.call(this);
      if (chunk.done) return chunk;
      rest = chunk.value.subarray(K);
      return { done: false, value: chunk.value.subarray(0, K) };
    };
    const K = 1024;`;

  const page = await downloading([{ stall: 49 * K }], { more: burst });

  await page
    .waitForFunction(() => document.querySelector("#entries .progress").textContent.startsWith("49%"))
    .catch(async () => assert.match(await line(page), /^49%/));
});
