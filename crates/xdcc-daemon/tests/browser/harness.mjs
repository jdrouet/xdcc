// What the browser tests share: a fake IRC server, the daemon and the tabs.
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { createServer } from "node:net";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { createInterface } from "node:readline";
import { after, afterEach, before } from "node:test";
import { fileURLToPath } from "node:url";

import { chromium } from "playwright-core";

export const TOKEN = "made-up-token-16";
const LIMIT = 10_000;
const DAEMON = resolve(
  process.env.XDCC_DAEMON ??
    fileURLToPath(new URL("../../../../target/debug/xdcc-daemon", import.meta.url)),
);

export let base;
let irc, daemon, dir, browser;
let contexts = [];
export const problems = [];
/** The bots a pack was asked of. */
export const asked = [];
const offers = new Map();
const transfers = new Set();

/**
 * Makes `bot` offer `name` to its next request. Resolves to the connection of the daemon,
 * whose `acked` is the last count it sent back.
 */
export function offer(bot, name, length) {
  return bounded(
    new Promise((connected) => offers.set(bot, { name, length, connected })),
    `the daemon to connect to ${bot}`,
  );
}

function sendFile(bot, send) {
  const { name, length, connected } = offers.get(bot);
  offers.delete(bot);
  const server = createServer((socket) => {
    server.close();
    transfers.add(socket);
    socket.acked = 0;
    let rest = Buffer.alloc(0);
    socket.on("error", () => {});
    socket.on("data", (data) => {
      rest = Buffer.concat([rest, data]);
      const whole = rest.length - (rest.length % 4);
      if (whole > 0) socket.acked = rest.readUInt32BE(whole - 4);
      rest = rest.subarray(whole);
    });
    connected(socket);
  });
  server.listen(0, "127.0.0.1", () =>
    // 2130706433 is 127.0.0.1.
    send(`:${bot}!b@host.example PRIVMSG finder :\u0001DCC SEND "${name}" 2130706433 ${server.address().port} ${length}\u0001`),
  );
}

export function bounded(promise, what, limit = LIMIT) {
  let timer;
  const late = new Promise((_, reject) => {
    timer = setTimeout(() => reject(new Error(`timed out: ${what}`)), limit);
  });
  return Promise.race([promise, late]).finally(() => clearTimeout(timer));
}

function fakeIrc(announced) {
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
      if (command === "PRIVMSG" && line.includes(" :XDCC SEND #")) {
        asked.push(argument);
        if (offers.has(argument)) sendFile(argument, send);
      }
      if (command === "JOIN") {
        send(":finder!f@host.example JOIN #made-up");
        for (const [bot, list] of announced) {
          list.forEach(([size, name], i) =>
            send(`:${bot}!b@host.example PRIVMSG #made-up :#${i + 1} 1x [${size}] ${name}`),
          );
        }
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

/** Gives the test file a daemon of its own that knows `packs`, by bot. */
export function start({ packs }) {
  before(async () => {
    process.on("exit", killDaemon);
    // Announced last: once it is found, every pack is stored.
    irc = fakeIrc([...Object.entries(packs), ["MarkerBot", [["1M", "zz.marker"]]]]);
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
allow_private_addresses = true
[[networks.example.channels]]
name = "#made-up"
`,
    );
    daemon = startDaemon(config);
    base = await bounded(daemon.address, "the web address");
    await stored();
    browser = await chromium.launch({
      // A name that is not loopback, so the page is not a secure context there.
      args: ["--host-resolver-rules=MAP xdcc.example 127.0.0.1"],
    });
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
    for (const socket of transfers) socket.destroy();
    transfers.clear();
    assert.deepEqual(problems.splice(0), []);
  });
}

/** The next dialog of `page`, which the test answers. Any other dialog fails the test. */
export function expectDialog(page) {
  return bounded(new Promise((opened) => (page.expected = opened)), "a dialog");
}

/** A tab of its own, on the token view. A `profile` directory keeps its files on the disk. */
export async function open({ profile, ...options } = {}) {
  const settings = { viewport: { width: 1280, height: 800 }, ...options };
  const context = profile
    ? await chromium.launchPersistentContext(profile, settings)
    : await browser.newContext(settings);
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
    const { expected } = dialog.page();
    if (expected) {
      dialog.page().expected = null;
      expected(dialog);
    } else {
      problems.push("a dialog opened");
      dialog.dismiss();
    }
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

export async function signedIn(options) {
  const page = await open(options);
  await enter(page, TOKEN);
  await page.locator("#query").waitFor();
  return page;
}

export async function enter(page, token) {
  await page.fill("#token", token);
  await page.press("#token", "Enter");
}

export async function search(page, words) {
  await page.fill("#query", words);
  await page.press("#query", "Enter");
}

export async function says(page, selector, text) {
  await page
    .waitForFunction(([s, t]) => document.querySelector(s)?.textContent === t, [selector, text])
    .catch(async () => assert.equal(await page.textContent(selector), text));
}

export const focused = (page) =>
  page.evaluate(() => document.activeElement.id || document.activeElement.tagName);

export const json = (route, status, body) =>
  route.fulfill({ status, contentType: "application/json", body: JSON.stringify(body) });

/** The next API request, left unanswered until the test decides. */
export async function hold(page) {
  let take;
  const caught = new Promise((resolve) => (take = resolve));
  await page.route("**/api/**", (route) => take(route), { times: 1 });
  return () => bounded(caught, "a request to hold");
}
