"use strict";

const KEY = "xdcc-token";
const LIMIT = 15000;

const byId = (id) => document.getElementById(id);
const forget = byId("forget");
const tokenView = byId("token-view");
const tokenForm = byId("token-form");
const tokenInput = byId("token");
const tokenStatus = byId("token-status");
const searchView = byId("search-view");
const searchForm = byId("search-form");
const queryInput = byId("query");
const searchStatus = byId("search-status");
const results = byId("results");
const title = byId("results-title");
const list = byId("packs");
const moreStatus = byId("more-status");
const more = byId("more");
const downloadsNotice = byId("downloads-notice");
const downloadsSection = byId("downloads");
const downloadsNote = byId("downloads-note");
const entries = byId("entries");
const downloadsTitle = byId("downloads-title");
const downloadsStatus = byId("downloads-status");
const showDownloads = byId("show-downloads");
const removeDialog = byId("remove-dialog");
const removeText = byId("remove-text");
const keepButton = byId("keep");
const removeButton = byId("remove");

const dates = new Intl.DateTimeFormat("en-GB", { dateStyle: "medium", timeStyle: "short" });

let token = sessionStorage.getItem(KEY);
// The only request whose answer still counts.
let pending = null;
// The words and the cursor of the results on the page.
let shown = null;
// The downloads that have an entry.
const kept = new Set();

// The only script a worker may be made of.
const workerScript =
  window.trustedTypes?.createPolicy("download", { createScriptURL: () => "download.js" }).createScriptURL("") ??
  "download.js";

const STATES = {
  checking: "Checking the room in the browser.",
  waiting: "Asking the bot for the file. The answer can take 2 minutes. Keep this page open.",
  running: "Downloading. Keep this page open: closing it stops the download, and the partial file is lost.",
  complete:
    "Complete. Save it to keep it: the browser may delete its copy. Saving needs the same room again on your disk.",
  asked:
    "The browser was asked to save this file. This page cannot see when it is done: look at the downloads of the browser, and keep this page open until then.",
  gone: "This file is no longer in the browser storage. Another tab or the browser may have removed it.",
};
const CUT =
  "The connection closed before the end of the file. This page cannot know why: it can be the bot, the daemon or your connection. The logs of the daemon may say more.";
const DELETED = "The partial file was deleted.";
const UNKNOWN = "The daemon could not start the download. Try again. If it continues, check the logs of the daemon.";
// A Map, as the code comes from outside.
const FAILURES = new Map([
  ["invalid_pack", "The daemon cannot read this request. Search again and retry."],
  ["401", "The daemon no longer accepts this token. Enter it again, then start the download again."],
  ["unknown_pack", "This pack is no longer in the index. Search again."],
  [
    "bot_busy",
    "This bot is busy with another download, or a request to it was given up less than 30 seconds ago. Each bot sends one file at a time. Try again later.",
  ],
  ["bot_offline", "The bot is not on the network. Try again later, or choose another bot."],
  ["no_such_pack", "The bot says that this pack does not exist. Its list may have changed."],
  [
    "bot_queued",
    "The bot has no free place and put the request in its queue. The daemon cannot wait there, so it left the queue. Try again later.",
  ],
  ["bot_refused", "The request was refused. Try again later, or choose another bot."],
  ["offer_refused", "The bot offered the file in a way that the daemon does not support. Choose another bot."],
  ["address_refused", "The bot gave a private address, and the daemon does not connect to those. Choose another bot."],
  ["transfer_failed", "The daemon could not get the file from the bot. Wait 30 seconds and try again, or choose another bot."],
  ["network_down", "The daemon is not connected to this network. Try again in a few minutes."],
  ["unavailable", "The index is too busy to answer. Try again."],
  ["bot_silent", "The bot did not offer the file within 60 seconds. Wait 30 seconds and try again, or choose another bot."],
  ["unreachable", "Cannot reach the daemon, or it stopped before answering. Check your connection and try again."],
  [
    "no_size",
    "The size of the file is missing, so this page could not tell if it is complete. If the daemon is behind a proxy, turn off its compression for downloads.",
  ],
  ["cut", `${CUT} ${DELETED}`],
  ["full", `The browser storage is full. Remove stored files from the browser, or free some space on this disk. ${DELETED}`],
  ["write", `The browser could not write the file. ${DELETED}`],
]);

// Names come from bots: no invisible or direction-changing character reaches the page.
const clean = (name) =>
  name
    .replace(/[\p{Cc}\p{Zl}\p{Zp}\p{Bidi_Control}\u00AD\u115F\u1160\u200B\u2060\u2800\u3164\uFEFF\uFFA0]/gu, "\uFFFD")
    .replace(/\p{Zs}/gu, " ");

function say(status, message, isError = false) {
  status.textContent = message;
  status.classList.toggle("error", isError);
}

function cancel() {
  pending?.abort();
  pending = null;
}

// Resolves to null once the request is cancelled or replaced. Status 0 means no answer.
async function request(path, bearer) {
  cancel();
  const controller = new AbortController();
  pending = controller;
  const timer = setTimeout(() => controller.abort(), LIMIT);
  let answer = { status: 0, body: null };
  try {
    const response = await fetch(path, {
      headers: { Authorization: `Bearer ${bearer}` },
      signal: controller.signal,
    });
    const text = await response.text();
    answer = { status: response.status, body: null };
    answer.body = JSON.parse(text);
  } catch {
    // No complete answer, or one that is not JSON.
  }
  clearTimeout(timer);
  return pending === controller ? answer : null;
}

const isPack = (pack) =>
  ["network", "bot", "file_name"].every((key) => typeof pack?.[key] === "string") &&
  ["number", "last_seen"].every((key) => Number.isSafeInteger(pack[key])) &&
  // Bots can announce more than a number holds exactly.
  Number.isFinite(pack.approximate_size) &&
  pack.approximate_size >= 0;

const isPage = ({ status, body }) =>
  status === 200 &&
  Array.isArray(body?.packs) &&
  body.packs.every(isPack) &&
  (body.next === null || typeof body.next === "string");

function amount(bytes) {
  const units = ["KB", "MB", "GB", "TB"];
  let value = bytes / 1024;
  let unit = 0;
  while (Math.round(value * 10) >= 10240 && unit < units.length - 1) {
    value /= 1024;
    unit += 1;
  }
  return `${Math.round(value * 10) / 10} ${units[unit]}`;
}

const size = (bytes) => (bytes === 0 ? "unknown" : `about ${amount(bytes)}`);

function element(tag, ...children) {
  const node = document.createElement(tag);
  node.append(...children);
  return node;
}

function button(label, action) {
  const node = element("button", label);
  node.type = "button";
  node.addEventListener("click", action);
  return node;
}

// What a result and an entry show of a pack.
function card(pack, ...more) {
  const file = element("bdi", clean(pack.file_name));
  // A right to left name must not move its extension to the left.
  file.dir = "ltr";
  const name = element("p", file);
  name.className = "name";
  const details = [
    ["Size", size(pack.approximate_size)],
    ["Bot", element("bdi", clean(pack.bot))],
    ["Network", pack.network],
    ["Pack", `#${pack.number}`],
    ...more,
  ].map(([term, value]) => element("div", element("dt", term), element("dd", value)));
  const node = element("li", name, element("dl", ...details));
  node.tabIndex = -1;
  return node;
}

function stateLines() {
  const state = element("p");
  state.className = "state";
  const said = element("bdi");
  const answer = element("p", 'Received from IRC: "', said, '"');
  answer.className = "answer";
  answer.hidden = true;
  return { state, answer, said };
}

// Buttons repeat in the lists: the name tells them apart.
function label(node, fileName, text = node.textContent) {
  node.textContent = text;
  node.setAttribute("aria-label", `${text} ${fileName}`);
}

function field(...buttons) {
  const node = element("div", ...buttons);
  node.className = "field";
  return node;
}

function item(pack) {
  const seen = new Date(pack.last_seen * 1000);
  const time = element("time", dates.format(seen));
  time.dateTime = seen.toISOString();
  const node = card(pack, ["Last seen", time]);
  const result = { ...stateLines(), download: null, name: clean(pack.file_name) };
  result.button = button("Download", (event) => {
    // The second click of a double click.
    if (event.detail > 1) return;
    const { download } = result;
    if (download === null || isOver(download)) {
      startDownload(pack, result);
    } else {
      download.entry.node.focus();
    }
  });
  label(result.button, result.name);
  node.append(field(result.button), result.state, result.answer);
  return node;
}

const isOver = ({ state }) => state === "failed" || state === "gone";

function write(lines, download) {
  lines.state.textContent = download?.text ?? "";
  lines.state.classList.toggle("error", download !== null && isOver(download));
  lines.answer.hidden = !download?.message;
  lines.said.textContent = download?.message ?? "";
}

function warnBeforeLeaving(event) {
  event.preventDefault();
  // For browsers that ignore the line above.
  event.returnValue = true;
}

const isBusy = ({ state }) => state === "checking" || state === "waiting" || state === "running";

// Shows the state in the entry and in the result that started the download.
function paint(download, state, text = STATES[state], message = "") {
  const changed = state !== download.state || text !== download.text;
  const focused = document.activeElement;
  Object.assign(download, { state, text, message });
  // Only while leaving would lose something.
  const listen = [...kept].some(isBusy) ? addEventListener : removeEventListener;
  listen("beforeunload", warnBeforeLeaving);
  const { entry, result } = download;
  write(entry, download);
  entry.save.hidden = entry.remove.hidden = state !== "complete" && state !== "asked";
  entry.dismiss.hidden = !isOver(download);
  const name = clean(download.name);
  for (const node of [entry.save, entry.remove, entry.dismiss]) label(node, name);
  // The focused button is gone: stay on its entry.
  if (entry.node.contains(focused) && focused.hidden) entry.node.focus();
  if (changed) {
    const said = message === "" ? "" : ` Received from IRC: "${message}"`;
    downloadsStatus.textContent = `${name}: ${text}${said}`;
  }
  if (result.download === download) {
    write(result, download);
    label(result.button, result.name, isOver(download) ? "Download" : "Show in Downloads");
  }
}

function countDownloads() {
  showDownloads.textContent = `Downloads (${kept.size})`;
  showDownloads.hidden = kept.size === 0;
}

function forgetDownload(download) {
  kept.delete(download);
  URL.revokeObjectURL(download.url);
  const focused = download.entry.node.contains(document.activeElement);
  download.entry.node.remove();
  countDownloads();
  if (focused) downloadsTitle.focus();
  const { result } = download;
  if (result.download === download) {
    result.download = null;
    write(result, null);
    label(result.button, result.name, "Download");
  }
  downloadsNote.textContent = kept.size === 0 ? "No downloads in this browser." : "";
}

function fail(download, { code, message, max, size: bytes, free }) {
  let text = FAILURES.get(code) ?? UNKNOWN;
  if (code === "too_many_downloads") {
    text = Number.isFinite(max)
      ? `The daemon already runs ${max} downloads, its limit. Wait until one ends.`
      : "The daemon already runs as many downloads as it can.";
  } else if (code === "no_room") {
    text = `Not enough room in the browser. This file needs about ${amount(bytes)}, and the browser reports about ${amount(free)} left. Nothing was asked of the bot. Remove stored files from the browser, or free some space on this disk.`;
  } else if (code === "no_exact_room") {
    text = `Not enough room in the browser. This file has ${amount(bytes)}, and the browser reports about ${amount(free)} left. The download was stopped. Remove stored files from the browser, or free some space on this disk.`;
  }
  paint(download, "failed", text, typeof message === "string" ? clean(message) : "");
}

// A stored name gets what safe_name does in the daemon before it names a file on the disk.
const safeName = (name) =>
  name
    .split(/[/\\]/)
    .pop()
    .replace(/[\p{Cc}\p{Bidi_Control}]/gu, "")
    .replace(/^[ .]+|[ .]+$/g, "");

async function save(download) {
  try {
    const handle = await (await directory).getFileHandle(download.id);
    const file = await handle.getFile();
    // Never a type the browser would open: the address belongs to the origin of the page.
    download.url ??= URL.createObjectURL(file.slice(0, file.size, "application/octet-stream"));
  } catch {
    paint(download, "gone");
    return;
  }
  const link = element("a");
  link.href = download.url;
  link.download = safeName(download.name) || `pack-${download.number}`;
  link.click();
  paint(download, "asked");
}

async function removeStored(download) {
  const { id } = download;
  try {
    const found = await directory;
    await navigator.locks.request(id, async () => {
      const file = await storedFile(found, id);
      if (file !== null) await found.removeEntry(id);
      await found.removeEntry(`${id}.json`).catch((error) => {
        if (error.name !== "NotFoundError") throw error;
      });
      if (file === null) {
        paint(download, "gone");
      } else {
        forgetDownload(download);
      }
    });
  } catch {
    paint(download, download.state, "The browser could not remove this file. Another tab may be using it. Try again.");
  }
}

function confirmRemoval(download) {
  const name = element("bdi", clean(download.name));
  name.dir = "ltr";
  const bytes = download.size.toLocaleString("en-GB");
  removeText.replaceChildren(
    name,
    ` will be deleted from the browser. This cannot be undone. If you saved it, first check that the browser has finished, and that the file on your disk has ${bytes} bytes.`,
  );
  removeButton.onclick = () => {
    removeDialog.close();
    removeStored(download);
  };
  removeDialog.showModal();
}

const packKey = ({ network, bot, number }) => JSON.stringify([network, bot, number]);

function showExactSize(download, bytes) {
  download.size = bytes;
  download.entry.node.querySelector("dd").textContent = `${amount(bytes)} (${bytes.toLocaleString("en-GB")} bytes)`;
}

// Adds the entry of `download`, the newest first.
function addEntry(pack, download) {
  download.key = packKey(pack);
  download.number = pack.number;
  const node = card(pack);
  node.dataset.started = download.started;
  const entry = { node, ...stateLines() };
  entry.save = button("Save to disk", () => save(download));
  entry.remove = button("Remove from browser", () => confirmRemoval(download));
  entry.dismiss = button("Dismiss", () => forgetDownload(download));
  node.append(entry.state, entry.answer, field(entry.save, entry.remove, entry.dismiss));
  download.entry = entry;
  kept.add(download);
  const older = [...entries.children].find((other) => Number(other.dataset.started) < download.started);
  entries.insertBefore(node, older ?? null);
  countDownloads();
  downloadsSection.hidden = false;
}

// What the running downloads of this tab still have to write.
const reservedRoom = () =>
  [...kept].reduce((sum, { state, size: bytes, written }) => sum + (state === "running" ? bytes - written : 0), 0);

// The browser is asked once not to delete what it stores.
let persisted = null;

function startDownload(pack, result) {
  for (const old of kept) {
    if (old.key === packKey(pack) && isOver(old)) forgetDownload(old);
  }
  const download = { id: crypto.randomUUID(), name: pack.file_name, started: Date.now(), result };
  result.download = download;
  addEntry(pack, download);
  downloadsNote.textContent = "";
  paint(download, "checking");
  persisted ??= navigator.storage.persist().catch(() => {});

  const bearer = token;
  const worker = new Worker(workerScript);
  worker.onerror = () => {
    worker.terminate();
    fail(download, { code: "unreachable" });
  };
  worker.onmessage = ({ data }) => {
    if (data.state === "waiting") {
      paint(download, "waiting");
      return;
    }
    if (data.state === "progress") {
      download.written = data.written;
      return;
    }
    if (data.state === "running") {
      download.written = 0;
      download.name = data.name;
      download.entry.node.querySelector(".name bdi").textContent = clean(data.name);
      showExactSize(download, data.size);
      paint(download, "running");
      return;
    }
    worker.terminate();
    if (data.state === "complete") {
      paint(download, "complete");
      return;
    }
    fail(download, data);
    if (data.code === "401" && token === bearer) expired();
  };
  const { network, bot, number } = pack;
  worker.postMessage({
    id: download.id,
    token: bearer,
    pack: { network, bot, number },
    announced: pack.approximate_size,
    reserved: reservedRoom(),
  });
}

// The record of a complete file comes from the storage: check it like anything foreign.
const isRecord = (record) =>
  ["name", "network", "bot"].every((key) => typeof record?.[key] === "string" && record[key] !== "") &&
  ["size", "number", "started"].every((key) => Number.isSafeInteger(record[key]) && record[key] >= 0);

// Null when there is no such file. Any other failure is thrown.
async function storedFile(directory, name) {
  try {
    return await (await directory.getFileHandle(name)).getFile();
  } catch (error) {
    if (error.name === "NotFoundError") return null;
    throw error;
  }
}

// The data of a stored download, and its record if the file is complete.
async function inspect(directory, id) {
  const file = await storedFile(directory, id);
  const text = await (await storedFile(directory, `${id}.json`))?.text();
  let record = null;
  try {
    record = JSON.parse(text);
  } catch {
    // Absent or malformed.
  }
  return { file, record: isRecord(record) && file?.size === record.size ? record : null };
}

function showStored(id, record) {
  const { name, size: bytes, network, bot, number, started } = record;
  // As if already complete: a file listed on opening is no change to announce.
  const download = { id, name, started, result: {}, state: "complete", text: STATES.complete };
  addEntry({ file_name: name, approximate_size: bytes, network, bot, number }, download);
  showExactSize(download, bytes);
  paint(download, "complete");
}

// Lists a stored download, or deletes what is left of an abandoned one.
async function restore(directory, id) {
  const ours = () => [...kept].some((download) => download.id === id);
  if (ours()) return;
  try {
    const { record } = await inspect(directory, id);
    if (record !== null) {
      showStored(id, record);
      return;
    }
    // Queued: another tab, or the page before a reload, may still be writing it.
    await navigator.locks.request(id, async () => {
      const { file, record } = await inspect(directory, id);
      if (record !== null) {
        showStored(id, record);
        return;
      }
      if (file !== null) {
        await directory.removeEntry(id);
        downloadsNote.textContent = "Incomplete downloads from an earlier visit were deleted.";
        downloadsSection.hidden = false;
      }
      await directory.removeEntry(`${id}.json`).catch(() => {});
    });
  } catch {
    // What cannot be read or removed stays as it is.
  }
}

function heading() {
  const count = list.children.length;
  const packs = count === 1 ? "1 pack" : `${count} packs`;
  const start = shown.next === null ? packs : `First ${packs}`;
  title.textContent = `${start} for "${clean(shown.q)}"`;
}

function clearResults() {
  shown = null;
  results.hidden = true;
  title.textContent = "";
  list.replaceChildren();
  say(moreStatus, "");
  more.hidden = false;
  more.removeAttribute("aria-disabled");
}

function showTokenView(message, isError = false) {
  searchView.hidden = true;
  forget.hidden = true;
  tokenView.hidden = false;
  say(tokenStatus, message, isError);
  tokenInput.focus();
}

function showSearchView() {
  tokenView.hidden = true;
  searchView.hidden = false;
  forget.hidden = false;
  queryInput.focus();
}

function dropToken() {
  cancel();
  token = null;
  sessionStorage.removeItem(KEY);
  clearResults();
  say(searchStatus, "");
  queryInput.removeAttribute("aria-invalid");
}

function expired() {
  // A modal dialog would keep the focus from the token.
  removeDialog.close();
  dropToken();
  tokenInput.setAttribute("aria-invalid", "true");
  showTokenView("The daemon no longer accepts this token. Enter it again.", true);
}

function refuseQuery(message) {
  queryInput.setAttribute("aria-invalid", "true");
  say(searchStatus, message, true);
  queryInput.focus();
}

function mistake(body) {
  switch (body?.error) {
    case "no_words":
      return "Type at least one word.";
    case "query_too_long":
      return `This search is too long. Use at most ${body.max} characters.`;
    case "too_many_words":
      return `This search has too many words. Use at most ${body.max}.`;
    default:
      return null;
  }
}

async function search() {
  const typed = queryInput.value;
  const q = typed.trim();
  cancel();
  clearResults();
  queryInput.removeAttribute("aria-invalid");
  if (q === "") {
    refuseQuery("Type at least one word.");
    return;
  }
  say(searchStatus, "Searching...");
  const answer = await request(`api/packs?${new URLSearchParams({ q })}`, token);
  if (answer === null) return;
  if (answer.status === 401) {
    expired();
  } else if (isPage(answer)) {
    const { packs, next } = answer.body;
    if (packs.length === 0) {
      say(searchStatus, `No pack found for "${clean(q)}". Try fewer words, or only the beginning of a word.`);
      return;
    }
    shown = { q, next };
    list.append(...packs.map(item));
    heading();
    more.hidden = next === null;
    results.hidden = false;
    const focused = document.activeElement;
    // Some browsers leave the focus on the body after a click on a button.
    if (queryInput.value === typed && (focused === document.body || searchForm.contains(focused))) {
      say(searchStatus, "");
      title.focus();
    } else {
      // Without the focus, only the status announces the results.
      say(searchStatus, title.textContent);
    }
  } else if (answer.status === 400 && mistake(answer.body) !== null) {
    refuseQuery(mistake(answer.body));
  } else if (answer.status === 0) {
    say(searchStatus, "Cannot reach the daemon. Check your connection and search again.", true);
  } else {
    say(searchStatus, "The daemon could not search. Try again. If it continues, check the logs of the daemon.", true);
  }
}

async function showMore() {
  if (more.getAttribute("aria-disabled") === "true") return;
  more.setAttribute("aria-disabled", "true");
  say(moreStatus, "Loading more packs...");
  more.scrollIntoView({ block: "nearest" });
  const parameters = new URLSearchParams({ q: shown.q, after: shown.next });
  const answer = await request(`api/packs?${parameters}`, token);
  if (answer === null) return;
  if (answer.status === 401) {
    expired();
    return;
  }
  more.removeAttribute("aria-disabled");
  if (!isPage(answer)) {
    say(moreStatus, "Could not load more packs. Try again.", true);
    more.scrollIntoView({ block: "nearest" });
    return;
  }
  const added = answer.body.packs.map(item);
  shown.next = added.length === 0 ? null : answer.body.next;
  list.append(...added);
  heading();
  if (added.length === 0) {
    say(moreStatus, "There are no more packs.");
    title.focus();
  } else {
    const count = added.length === 1 ? "1 more pack" : `${added.length} more packs`;
    const end = shown.next === null ? " This is the end of the list." : "";
    say(moreStatus, `${count} shown.${end}`);
    added[0].focus();
  }
  more.hidden = shown.next === null;
  // Once the layout is final.
  added[0]?.scrollIntoView({ block: "nearest" });
}

async function enterToken() {
  const typed = tokenInput.value.trim();
  const refuse = () => {
    tokenInput.setAttribute("aria-invalid", "true");
    say(tokenStatus, "The daemon refused this token. Check it and try again.", true);
    tokenInput.focus();
    tokenInput.select();
  };
  cancel();
  tokenInput.removeAttribute("aria-invalid");
  // fetch cannot put every character in a header.
  if (!/^[!-~]*$/.test(typed)) {
    refuse();
    return;
  }
  say(tokenStatus, "Checking the token...");
  const answer = await request("api/token", typed);
  if (answer === null) return;
  if (answer.status === 204) {
    token = typed;
    sessionStorage.setItem(KEY, token);
    tokenInput.value = "";
    say(tokenStatus, "");
    showSearchView();
    if (queryInput.value.trim() !== "") search();
  } else if (answer.status === 401) {
    refuse();
  } else if (answer.status === 0) {
    say(tokenStatus, "Cannot reach the daemon. Check your connection and try again.", true);
  } else {
    say(tokenStatus, "The daemon had a problem. Try again. If it continues, check the logs of the daemon.", true);
  }
}

function noDownloads(why) {
  downloadsNotice.textContent = why;
  downloadsNotice.hidden = false;
  return null;
}

// The data of a download, or its record: crypto.randomUUID() names them.
const OURS = /^([\da-f]{8}-[\da-f]{4}-4[\da-f]{3}-[89ab][\da-f]{3}-[\da-f]{12})(\.json)?$/;

async function openDownloads() {
  // First: an insecure context lacks the storage functions too.
  if (!isSecureContext) {
    return noDownloads(
      'Downloads need HTTPS. This page was opened without it, so it can only search. Open it with HTTPS or through an SSH tunnel: see "From another machine" in the README.',
    );
  }
  if (!navigator.storage?.getDirectory || !navigator.locks || !window.Worker) {
    return noDownloads(
      "This browser cannot store downloads, so this page can only search. Update the browser or use another one.",
    );
  }
  try {
    const root = await navigator.storage.getDirectory();
    const found = await root.getDirectoryHandle("xdcc-downloads", { create: true });
    const ids = new Set();
    for await (const name of found.keys()) {
      const id = OURS.exec(name)?.[1];
      if (id) ids.add(id);
    }
    for (const id of ids) restore(found, id);
    return found;
  } catch {
    return noDownloads(
      "The browser refused to store downloads, so this page can only search. If this is a private window, try a normal one.",
    );
  }
}

// The directory of the downloads, or null when this page cannot download.
const directory = openDownloads();
// A class, so that results have their final height as soon as they are added.
directory.then((found) => document.body.classList.toggle("can-download", found !== null));

tokenForm.addEventListener("submit", (event) => {
  event.preventDefault();
  enterToken();
});
searchForm.addEventListener("submit", (event) => {
  event.preventDefault();
  search();
});
more.addEventListener("click", showMore);
showDownloads.addEventListener("click", () => downloadsTitle.focus());
keepButton.addEventListener("click", () => removeDialog.close());
forget.addEventListener("click", () => {
  dropToken();
  queryInput.value = "";
  tokenInput.removeAttribute("aria-invalid");
  showTokenView(
    kept.size === 0
      ? "Token forgotten in this tab."
      : "Token forgotten in this tab. Running downloads continue, and files stay in this browser until you remove them.",
  );
});
for (const input of [tokenInput, queryInput]) {
  input.addEventListener("input", () => input.removeAttribute("aria-invalid"));
}

if (token === null) {
  showTokenView("");
} else {
  showSearchView();
}
