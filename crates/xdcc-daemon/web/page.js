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
const removeTitle = byId("remove-title");
const removeText = byId("remove-text");
const keepButton = byId("keep");
const removeButton = byId("remove");

const dates = new Intl.DateTimeFormat("en-GB", { dateStyle: "medium", timeStyle: "short" });
const clock = new Intl.DateTimeFormat("en-GB", { timeStyle: "medium" });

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
  asking: "Asking the bot to continue the file. The answer can take 2 minutes. Keep this page open.",
  running:
    "Downloading. Keep this page open: closing it stops the download. You can then resume it, if the bot can continue a file.",
  elsewhere:
    "Another tab of this browser is downloading this file, or is about to. This entry changes when that tab stops.",
  complete:
    "Complete. Save it to keep it: the browser may delete its copy. Saving needs the same room again on your disk.",
  asked:
    "The browser was asked to save this file. This page cannot see when it is done: look at the downloads of the browser, and keep this page open until then.",
  gone: "This file is no longer in the browser storage. Another tab or the browser may have removed it.",
  cancelled:
    "Cancelled. Nothing of this download is kept in this browser. The bot may need 30 seconds before it can be asked again.",
};
const REMOVAL_FAILED = "The browser could not remove this file. Another tab may be using it. Try again.";
// The messages after which a worker goes on.
const ONGOING = ["waiting", "running", "progress", "retry", "ask", "elsewhere"];
const CUT =
  "The connection closed before the end of the file. This page cannot know why: it can be the bot, the daemon or your connection. The logs of the daemon may say more.";
const UNKNOWN = "The daemon could not start the download. Try again. If it continues, check the logs of the daemon.";
// A Map, as the code comes from outside.
const FAILURES = new Map([
  ["invalid_pack", "The daemon cannot read this request. Search again and retry."],
  ["401", "The daemon no longer accepts this token. Enter it again, then try again."],
  ["unknown_pack", "This pack is no longer in the index. Search again."],
  [
    "bot_busy",
    "This bot is busy. Each bot sends one file at a time, and it can take 2 minutes before the daemon sees that a download was cut. Try again in a few minutes.",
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
  ["cut", CUT],
  ["full", "The browser storage is full. Remove stored files from the browser, or free some space on this disk."],
  ["write", "The browser could not write the file."],
  ["not_removed", REMOVAL_FAILED],
  [
    "not_rest",
    "The answer is not the rest of this file. If the daemon is behind a proxy, make it pass the Range header on.",
  ],
  ["no_token", "Resuming needs the token. Enter it, then try again."],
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

function timeLeft(seconds) {
  if (seconds < 60) return "less than 1 min left";
  let minutes = Math.ceil(seconds / 60);
  if (minutes <= 59) return `about ${minutes} min left`;
  minutes = Math.ceil(minutes / 10) * 10;
  if (minutes >= 24 * 60) return "1 day or more left";
  const rest = minutes % 60 === 0 ? "" : ` ${minutes % 60} min`;
  return `about ${Math.floor(minutes / 60)} h${rest} left`;
}

// `notes` are pairs of a time in milliseconds and the bytes written then, the oldest first.
function progressText({ notes, written, size: bytes }) {
  if (bytes === 0) return "";
  const percentage = `${Math.floor((written * 100) / bytes)}%`;
  const [now, last] = notes.at(-1);
  const stall = now - notes.find(([, then]) => then === last)[0];
  if (stall >= 10_000) return `${percentage}, no data arriving`;
  // What was added, and in how long, over the notes of a window.
  const over = (window) => {
    const [from, then] = notes.find(([time]) => now - time <= window);
    return [last - then, now - from];
  };
  const [added, time] = over(5000);
  // Equal notes give no speed rather than a speed of 0.
  if (stall >= 5000 || time < 3000 || added === 0) return percentage;
  const line = `${percentage}, ${amount((added * 1000) / time)}/s`;
  const [all, long] = over(30_000);
  return long < 10_000 ? line : `${line}, ${timeLeft(((bytes - written) * long) / all / 1000)}`;
}

function showProgress(download) {
  const text = download.state === "running" && !download.cancelling ? progressText(download) : "";
  const { progress } = download.entry;
  if (progress.textContent !== text) progress.textContent = text;
  progress.hidden = text === "";
}

// Runs while a download does.
let ticking = null;

function tick() {
  const now = performance.now();
  for (const download of kept) {
    if (download.state !== "running") continue;
    download.notes = [...download.notes, [now, download.written]].filter(([time]) => now - time <= 30_000);
    showProgress(download);
  }
}

function element(tag, ...children) {
  const node = document.createElement(tag);
  node.append(...children);
  return node;
}

function button(label, action) {
  const node = element("button", label);
  node.type = "button";
  node.addEventListener("click", (event) => {
    // The second click of a double click.
    if (event.detail <= 1) action();
  });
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
  result.button = button("Download", () => {
    const { download } = result;
    if (download === null || offersDownload(download)) {
      startDownload(pack, result);
    } else {
      download.entry.node.focus();
    }
  });
  label(result.button, result.name);
  node.append(field(result.button), result.state, result.answer);
  return node;
}

const isOver = ({ state }) => state === "failed" || state === "gone" || state === "cancelled";

// The states that have a partial file.
const isPartial = ({ state }) => state === "interrupted" || state === "not_resumed" || state === "other_file";

// "Download" on the result then starts a new download.
const offersDownload = (download) => isOver(download) || download.state === "other_file";

// An interrupted download with a reason is an error too. A cancel is not: the user asked for it.
const isError = (download) =>
  download.state !== "cancelled" &&
  (offersDownload(download) || download.state === "not_resumed" || (download.state === "interrupted" && download.reason));

function write(lines, download) {
  lines.state.textContent = download?.text ?? "";
  lines.state.classList.toggle("error", Boolean(download && isError(download)));
  lines.answer.hidden = !download?.message;
  lines.said.textContent = download?.message ?? "";
}

function warnBeforeLeaving(event) {
  event.preventDefault();
  // For browsers that ignore the line above.
  event.returnValue = true;
}

// A transfer is under way or about to go on: its missing bytes are reserved.
const holdsRoom = ({ state }) => state === "running" || state === "retry" || state === "asking";

const isBusy = (download) => download.state === "checking" || download.state === "waiting" || holdsRoom(download);

// The download whose cancel the dialog asks about, null when it asks about something else.
let confirming = null;

// A modal dialog silences the live region: the last text of each download waits for its end.
const held = new Map();

// Shows the state in the entry and in the result that started the download.
function paint(download, state, text = STATES[state], message = "") {
  const changed = state !== download.state || text !== download.text;
  const focused = document.activeElement;
  Object.assign(download, { state, text, message });
  // Only while leaving would lose something.
  const listen = [...kept].some(isBusy) ? addEventListener : removeEventListener;
  listen("beforeunload", warnBeforeLeaving);
  if ([...kept].some((other) => other.state === "running")) {
    ticking ??= setInterval(tick, 1000);
  } else {
    clearInterval(ticking);
    ticking = null;
  }
  const { entry, result } = download;
  write(entry, download);
  showProgress(download);
  entry.save.hidden = state !== "complete" && state !== "asked";
  entry.remove.hidden = entry.save.hidden && !isPartial(download);
  entry.resume.hidden = state !== "interrupted" && state !== "not_resumed";
  entry.again.hidden = state !== "not_resumed" && state !== "other_file";
  entry.stop.hidden = state !== "retry" || download.cancelling;
  entry.cancel.hidden = !["waiting", "running", "asking"].includes(state) || download.cancelling;
  entry.dismiss.hidden = !isOver(download);
  const name = clean(download.name);
  for (const node of [entry.save, entry.resume, entry.again, entry.stop, entry.cancel, entry.remove, entry.dismiss]) label(node, name);
  // The focused button is gone: stay on its entry.
  if (entry.node.contains(focused) && focused.hidden) entry.node.focus();
  // Automatic attempts would talk too much: of what repeats, each state is said once.
  const repeated = download.told !== undefined && (state === "asking" || download.told.has(state));
  if (state === "retry" || state === "running") download.told?.add(state);
  if (changed && !repeated) {
    const said = message === "" ? "" : ` Received from IRC: "${message}"`;
    const news = `${name}: ${text}${said}`;
    // Not empty until the close event, which comes after the dialog is closed.
    if (removeDialog.open || held.size > 0) held.set(download, news);
    else downloadsStatus.textContent = news;
  }
  if (result.download === download) {
    write(result, download);
    label(result.button, result.name, offersDownload(download) ? "Download" : "Show in Downloads");
  }
  // There is nothing left to cancel.
  if (confirming === download && !isBusy(download)) removeDialog.close();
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

function reason({ code, max, size: bytes, free }) {
  if (code === "too_many_downloads") {
    return Number.isFinite(max)
      ? `The daemon already runs ${max} downloads, its limit. Wait until one ends.`
      : "The daemon already runs as many downloads as it can.";
  }
  if (code === "no_room") {
    return `Not enough room in the browser. This file needs about ${amount(bytes)}, and the browser reports about ${amount(free)} left. Nothing was asked of the bot. Remove stored files from the browser, or free some space on this disk.`;
  }
  if (code === "no_exact_room") {
    return `Not enough room in the browser. This file has ${amount(bytes)}, and the browser reports about ${amount(free)} left. The download was stopped. Remove stored files from the browser, or free some space on this disk.`;
  }
  if (code === "no_rest_room") {
    return `Not enough room in the browser. The rest of this file needs ${amount(bytes)}, and the browser reports about ${amount(free)} left. Nothing was asked of the bot. Remove stored files from the browser, or free some space on this disk.`;
  }
  return FAILURES.get(code) ?? UNKNOWN;
}

const said = ({ message }) => (typeof message === "string" ? clean(message) : "");

const SPENT = new Map([
  ["failures", "Stopped after 5 attempts without progress. "],
  ["attempts", "Stopped after 50 attempts. "],
]);

// What a partial file is, by its state.
function partialText(state, { written, size: bytes }) {
  const kept = `${amount(written)} of ${amount(bytes)}`;
  if (state === "not_resumed") {
    return `The bot did not continue the file from where it stopped. It may not be able to. Wait 30 seconds, then choose "Resume" to ask once more, or "Start again" to download the whole file. ${kept} are kept until then.`;
  }
  if (state === "other_file") {
    return `The bot now offers another file under this pack number. Nothing of it was added to yours. ${kept} of the first file are kept, but this page cannot complete them. Wait 30 seconds, then choose "Start again" to replace them with the new file, or remove them.`;
  }
  return `${kept} are kept in this browser. "Resume" continues the download.`;
}

// Without a failure, the partial file was found as it is.
function interrupt(download, failure) {
  const code = failure?.code;
  const state = download.other ? "other_file" : code === "not_resumed" ? "not_resumed" : "interrupted";
  // These two codes are said by the text of their state.
  download.reason = failure !== undefined && code !== "other_file" && code !== "not_resumed";
  const text = partialText(state, download);
  const why = download.reason ? `${SPENT.get(failure.spent) ?? ""}${reason(failure)} ` : "";
  paint(download, state, why + text, said(failure ?? {}));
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
    const handle = await (await directory).getFileHandle(download.data);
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

// One worker for each thing done with the files of a download.
function work(job, receive) {
  const worker = new Worker(workerScript);
  worker.onerror = () => {
    worker.terminate();
    receive({ state: "crashed" });
  };
  worker.onmessage = ({ data }) => {
    if (!ONGOING.includes(data.state)) worker.terminate();
    receive(data);
  };
  worker.postMessage(job);
  return worker;
}

// What a worker found in the storage, or that another tab has it.
function found(download, data) {
  if (data.state === "complete") {
    finish(download, data);
  } else if (data.state === "interrupted") {
    describe(download, data.record);
    download.written = data.stored;
    download.other = data.other;
    interrupt(download);
  } else {
    paint(download, data.state === "absent" ? "gone" : "elsewhere");
  }
}

function removeStored(download) {
  work({ mode: "remove", id: download.id, partial: isPartial(download) }, (data) => {
    if (data.state === "removed") {
      forgetDownload(download);
    } else if (["complete", "interrupted", "absent", "elsewhere"].includes(data.state)) {
      found(download, data);
    } else {
      download.reason = true;
      paint(download, download.state === "elsewhere" ? "interrupted" : download.state, REMOVAL_FAILED);
    }
  });
}

// "Keep" has the focus. `action` runs on the other button.
function ask(heading, text, choice, action, cancelOf = null) {
  confirming = cancelOf;
  removeTitle.textContent = heading;
  removeText.replaceChildren(...text);
  removeButton.textContent = choice;
  removeButton.onclick = (event) => {
    // A double click on the button that opened the dialog can end here.
    if (event.detail > 1) return;
    removeDialog.close();
    action();
  };
  removeDialog.showModal();
}

function fileNameText(download) {
  const name = element("bdi", clean(download.name));
  name.dir = "ltr";
  return name;
}

function confirmRemoval(download) {
  const partial = isPartial(download);
  ask(
    partial ? "Remove this incomplete download?" : "Remove this file from the browser?",
    [
      fileNameText(download),
      partial
        ? ` is incomplete. The ${amount(download.written)} kept in this browser will be deleted. This cannot be undone.`
        : ` will be deleted from the browser. This cannot be undone. If you saved it, first check that the browser has finished, and that the file on your disk has ${download.size.toLocaleString("en-GB")} bytes.`,
    ],
    "Remove",
    () => removeStored(download),
  );
}

function cancelDownload(download) {
  download.cancelling = true;
  download.worker.postMessage({ cancel: true });
  paint(download, download.state, download.text, download.message);
  download.entry.node.focus();
}

function confirmCancel(download) {
  // 0 or unknown: nothing to lose.
  if (!(download.written > 0)) {
    cancelDownload(download);
    return;
  }
  const keep = download.other
    ? ""
    : " To keep it, close this page instead. That stops every download of this page. You can resume them later, if the bots can continue a file.";
  ask(
    "Cancel this download?",
    [
      fileNameText(download),
      ` is incomplete. The part kept in this browser will be deleted. This cannot be undone.${keep}`,
    ],
    "Cancel download",
    () => cancelDownload(download),
    download,
  );
}

function confirmStartAgain(download) {
  const name = fileNameText(download);
  const stored = amount(download.written);
  const [heading, text] =
    download.state === "other_file"
      ? [
          "Download the new file instead?",
          [
            `The file that the bot now offers will be downloaded from the beginning. The ${stored} of `,
            name,
            " kept in this browser will be deleted when the bot sends it. This cannot be undone.",
          ],
        ]
      : [
          "Start this download again?",
          [
            name,
            ` will be downloaded from the beginning. The ${stored} kept in this browser will be deleted when the bot sends the file. This cannot be undone.`,
          ],
        ];
  ask(heading, text, "Start again", () => {
    download.entry.node.focus();
    transfer(download, "again");
  });
}

const packKey = ({ network, bot, number }) => JSON.stringify([network, bot, number]);

function showExactSize(download, bytes) {
  download.size = bytes;
  download.entry.node.querySelector("dd").textContent = `${amount(bytes)} (${bytes.toLocaleString("en-GB")} bytes)`;
}

// The name and the size that the record of a download has.
function describe(download, { name, announced, size: bytes }) {
  download.name = name;
  download.announced = announced;
  download.entry.node.querySelector(".name bdi").textContent = clean(name);
  showExactSize(download, bytes);
}

function finish(download, { record, data }) {
  describe(download, record);
  download.data = data;
  paint(download, "complete");
}

// Adds the entry of `download`, the newest first.
function addEntry(pack, download) {
  download.key = packKey(pack);
  download.number = pack.number;
  const node = card(pack);
  node.dataset.started = download.started;
  const entry = { node, ...stateLines(), progress: element("p") };
  entry.progress.className = "progress";
  entry.save = button("Save to disk", () => save(download));
  entry.resume = button("Resume", () => transfer(download, "resume"));
  entry.again = button("Start again", () => confirmStartAgain(download));
  entry.stop = button("Stop trying", () => download.worker.postMessage({ stop: true }));
  entry.cancel = button("Cancel", () => confirmCancel(download));
  entry.remove = button("Remove from browser", () => confirmRemoval(download));
  entry.dismiss = button("Dismiss", () => forgetDownload(download));
  node.append(entry.state, entry.answer, entry.progress, field(entry.save, entry.resume, entry.again, entry.stop, entry.cancel, entry.remove, entry.dismiss));
  download.entry = entry;
  kept.add(download);
  const older = [...entries.children].find((other) => Number(other.dataset.started) < download.started);
  entries.insertBefore(node, older ?? null);
  countDownloads();
  downloadsSection.hidden = false;
}

// What the other downloads of this tab still have to write.
const reservedRoom = (asker) =>
  [...kept].reduce(
    (sum, download) => sum + (download !== asker && holdsRoom(download) ? download.size - download.written : 0),
    0,
  );

// Follows a transfer, new or resumed, to its end.
function follow(download, job) {
  const resuming = job.mode === "resume";
  // The token that the worker has.
  let sent = job.token;
  download.told = undefined;
  download.cancelling = false;
  download.worker = work(job, (data) => {
    // Once cancelled, only the end of the worker matters.
    if (download.cancelling && ONGOING.includes(data.state)) return;
    if (data.state === "waiting") {
      paint(download, resuming || data.again ? "asking" : "waiting");
    } else if (data.state === "progress") {
      download.written = data.written;
    } else if (data.state === "running") {
      download.written = data.written;
      // The partial file is now of the file that arrives.
      download.other = false;
      describe(download, data.record);
      download.notes = [[performance.now(), data.written]];
      paint(download, "running");
    } else if (data.state === "cancelled") {
      paint(download, "cancelled");
    } else if (data.state === "retry") {
      download.told ??= new Set();
      describe(download, data.record);
      download.written = data.stored;
      download.wait = data.wait;
      const text = `The download was interrupted. ${amount(data.stored)} of ${amount(data.record.size)} are kept. The page tries again after ${clock.format(data.at)}, attempt ${data.attempt} of 5. Keep this page open.`;
      paint(download, "retry", text);
    } else if (data.state === "ask") {
      sent = token;
      download.worker.postMessage({ n: data.n, token, reserved: reservedRoom(download) });
    } else if (data.state === "interrupted" && "code" in data) {
      describe(download, data.record);
      download.written = data.stored;
      // Kept without a mark on the disk until the page closes.
      download.other ||= data.other;
      // Nothing is said of a stop: the user asked for it.
      interrupt(download, data.code === "stopped" ? undefined : data);
    } else if (["complete", "interrupted", "absent", "elsewhere"].includes(data.state)) {
      found(download, data);
    } else {
      const failure = { code: data.state === "unreadable" ? "write" : data.code ?? "unreachable" };
      if (data.state === "failed") {
        paint(download, "failed", reason(data), said(data));
      } else if (job.mode !== "new" || holdsRoom(download)) {
        interrupt(download, failure);
      } else {
        paint(download, "failed", reason(failure));
      }
    }
    if (data.code === "401" && token === sent) expired();
  });
}

// The browser is asked once not to delete what it stores.
let persisted = null;

function startDownload(pack, result) {
  for (const old of kept) {
    if (old.key === packKey(pack) && isOver(old)) forgetDownload(old);
  }
  // A second partial file of the same pack would be of no use.
  const [earlier] = [...kept]
    .filter(
      ({ key, name, announced, state }) =>
        key === packKey(pack) &&
        [name, announced].includes(pack.file_name) &&
        ["interrupted", "retry", "elsewhere"].includes(state),
    )
    .sort((a, b) => b.started - a.started);
  if (earlier !== undefined) {
    result.download = earlier;
    earlier.result = result;
    if (earlier.state === "retry") {
      earlier.worker.postMessage({ now: earlier.wait });
      paint(earlier, earlier.state, earlier.text, earlier.message);
      // The "Asking again" that follows is not announced.
      downloadsStatus.textContent = `${clean(earlier.name)}: ${STATES.asking}`;
    } else if (earlier.state === "elsewhere") {
      paint(earlier, earlier.state, earlier.text, earlier.message);
      earlier.entry.node.focus();
    } else {
      transfer(earlier, "resume");
    }
    return;
  }
  const download = { id: crypto.randomUUID(), name: pack.file_name, started: Date.now(), result };
  result.download = download;
  addEntry(pack, download);
  downloadsNote.textContent = "";
  paint(download, "checking");
  persisted ??= navigator.storage.persist().catch(() => {});

  const { network, bot, number } = pack;
  follow(download, {
    mode: "new",
    id: download.id,
    token,
    pack: { network, bot, number, announced: pack.file_name },
    announced: pack.approximate_size,
    reserved: reservedRoom(),
  });
}

// Resumes a partial file, or starts it again.
function transfer(download, mode) {
  if (token === null) {
    interrupt(download, { code: "no_token" });
    return;
  }
  const job = { mode, id: download.id, token, reserved: reservedRoom() };
  paint(download, "checking");
  follow(download, job);
}

function showStored(id, { state, record, data, other, stored }) {
  const { name, announced, size: bytes, network, bot, number, started } = record;
  const download = { id, name, announced, started, result: {}, data, other, written: stored };
  // As if already shown: a file listed on opening is no change to announce.
  download.state = other ? "other_file" : state;
  download.text = isPartial(download) ? partialText(download.state, { ...download, size: bytes }) : STATES[state];
  addEntry({ file_name: name, approximate_size: bytes, network, bot, number }, download);
  showExactSize(download, bytes);
  paint(download, download.state, download.text);
  return download;
}

function listNote(text) {
  downloadsNote.textContent = text;
  downloadsSection.hidden = false;
}

// Lists a stored download. While another tab has it, its worker says so and waits.
function listStored(id) {
  let download = null;
  work({ mode: "list", id }, (data) => {
    if (download !== null) {
      // A worker that stops leaves the entry as it is.
      if (data.state === "complete" || data.state === "interrupted" || data.state === "absent") found(download, data);
    } else if (["complete", "interrupted", "elsewhere"].includes(data.state)) {
      download = showStored(id, data);
    } else if (data.state === "crashed") {
      listNote("Some stored downloads could not be listed. Reload the page.");
    } else if (data.had) {
      listNote("Incomplete downloads that cannot be resumed were deleted.");
    }
  });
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

// The files of a download: crypto.randomUUID() names them.
const OURS = /^([\da-f]{8}-[\da-f]{4}-4[\da-f]{3}-[89ab][\da-f]{3}-[\da-f]{12})(\.(json|data|part|done|other))?$/;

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
    for (const id of ids) listStored(id);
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
removeDialog.addEventListener("close", () => {
  // The button that opened it may be gone. The browser then leaves the focus in the closed dialog.
  const { activeElement } = document;
  if (confirming && (activeElement === document.body || removeDialog.contains(activeElement))) {
    confirming.entry.node.focus();
  }
  if (held.size === 0) return;
  downloadsStatus.textContent = [...held.values()].join(" ");
  held.clear();
});
forget.addEventListener("click", () => {
  dropToken();
  queryInput.value = "";
  tokenInput.removeAttribute("aria-invalid");
  showTokenView(
    kept.size === 0
      ? "Token forgotten in this tab."
      : "Token forgotten in this tab. Running downloads continue, but cannot resume without a token. Files, complete or not, stay in this browser until you remove them.",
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
