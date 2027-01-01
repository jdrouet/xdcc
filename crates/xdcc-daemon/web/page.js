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

const dates = new Intl.DateTimeFormat("en-GB", { dateStyle: "medium", timeStyle: "short" });

let token = sessionStorage.getItem(KEY);
// The only request whose answer still counts.
let pending = null;
// The words and the cursor of the results on the page.
let shown = null;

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

function size(bytes) {
  if (bytes === 0) return "unknown";
  const units = ["KB", "MB", "GB", "TB"];
  let value = bytes / 1024;
  let unit = 0;
  while (Math.round(value * 10) >= 10240 && unit < units.length - 1) {
    value /= 1024;
    unit += 1;
  }
  return `about ${Math.round(value * 10) / 10} ${units[unit]}`;
}

function element(tag, ...children) {
  const node = document.createElement(tag);
  node.append(...children);
  return node;
}

function item(pack) {
  const file = element("bdi", clean(pack.file_name));
  // A right to left name must not move its extension to the left.
  file.dir = "ltr";
  const name = element("p", file);
  name.className = "name";
  const seen = new Date(pack.last_seen * 1000);
  const time = element("time", dates.format(seen));
  time.dateTime = seen.toISOString();
  const details = [
    ["Size", size(pack.approximate_size)],
    ["Bot", element("bdi", clean(pack.bot))],
    ["Network", pack.network],
    ["Pack", `#${pack.number}`],
    ["Last seen", time],
  ].map(([term, value]) => element("div", element("dt", term), element("dd", value)));
  const node = element("li", name, element("dl", ...details));
  node.tabIndex = -1;
  return node;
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
    return await root.getDirectoryHandle("xdcc-downloads", { create: true });
  } catch {
    return noDownloads(
      "The browser refused to store downloads, so this page can only search. If this is a private window, try a normal one.",
    );
  }
}

// The directory of the downloads, or null when this page cannot download.
const downloads = openDownloads();

tokenForm.addEventListener("submit", (event) => {
  event.preventDefault();
  enterToken();
});
searchForm.addEventListener("submit", (event) => {
  event.preventDefault();
  search();
});
more.addEventListener("click", showMore);
forget.addEventListener("click", () => {
  dropToken();
  queryInput.value = "";
  tokenInput.removeAttribute("aria-invalid");
  showTokenView("Token forgotten in this tab.");
});
for (const input of [tokenInput, queryInput]) {
  input.addEventListener("input", () => input.removeAttribute("aria-invalid"));
}

if (token === null) {
  showTokenView("");
} else {
  showSearchView();
}
