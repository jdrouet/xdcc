"use strict";

// Without a byte or an answer. The daemon needs less to answer.
const STALL = 180_000;
const FLUSH = 4 * 1024 * 1024;
// After a crash, this much at the end of a file may never have been written.
const REWIND = 8 * 1024 * 1024;
// The codes of this worker, which an answer must not pass for.
const OWN = ["401", "unreachable", "no_size", "cut", "full", "write", "no_room", "no_exact_room", "no_rest_room", "not_rest", "not_removed"];
// Before each automatic attempt, by the attempts in a row that added nothing.
const WAITS = [35_000, 60_000, 120_000, 240_000, 300_000];
const MOST_ATTEMPTS = 50;
// Answered with 502 to 504 for a cause that stays.
const LASTING = ["no_such_pack", "offer_refused", "address_refused", "not_resumed"];
// What follows the identifier in the names of a download, the data first. Version 0.4.0 used "" and ".json".
const SUFFIXES = ["", ".data", ".json", ".done", ".part", ".other"];

// What can go away by itself. A proxy answers 502 to 504 while the daemon restarts.
const passing = ({ code, status }) =>
  ["cut", "unreachable", "bot_busy"].includes(code) || (status >= 502 && status <= 504 && !LASTING.includes(code));

// Gets the messages of the page that follow the job.
let listener = () => {};

function fileName(response, number) {
  const header = response.headers.get("Content-Disposition") ?? "";
  try {
    return decodeURIComponent(/filename\*=UTF-8''([^;\s]+)/i.exec(header)[1]);
  } catch {
    return `pack-${number}`;
  }
}

function writeAll(handle, bytes, at) {
  if (handle.write(bytes, { at }) < bytes.byteLength) {
    throw new DOMException("short write", "QuotaExceededError");
  }
}

// Infinity when the browser cannot tell.
async function freeRoom(reserved) {
  try {
    const { quota, usage } = await navigator.storage.estimate();
    return Math.max(quota - usage - reserved, 0);
  } catch {
    return Infinity;
  }
}

// A record comes from the storage: check it like anything foreign.
const isRecord = (record) =>
  ["name", "network", "bot"].every((key) => typeof record?.[key] === "string" && record[key] !== "") &&
  ["size", "number", "started"].every((key) => Number.isSafeInteger(record[key]) && record[key] >= 0);

// Null when there is no such file. Any other failure is thrown, and nothing is deleted.
async function storedFile(directory, name) {
  try {
    return await (await directory.getFileHandle(name)).getFile();
  } catch (error) {
    if (error.name === "NotFoundError") return null;
    throw error;
  }
}

async function readRecord(directory, name) {
  const text = await (await storedFile(directory, name))?.text();
  try {
    const record = JSON.parse(text);
    return isRecord(record) ? record : null;
  } catch {
    return null;
  }
}

async function remove(directory, id, suffixes) {
  for (const suffix of suffixes) {
    await directory.removeEntry(id + suffix).catch((error) => {
      if (error.name !== "NotFoundError") throw error;
    });
  }
}

// What is stored of a download, under its lock. Deletes what can be neither saved nor resumed.
async function classify(directory, id) {
  const data = await storedFile(directory, `${id}.data`);
  const done = await readRecord(directory, `${id}.done`);
  if (done !== null && data?.size === done.size) {
    await remove(directory, id, [".part", ".other"]).catch(() => {});
    return { state: "complete", record: done, data: `${id}.data` };
  }
  const part = await readRecord(directory, `${id}.part`);
  if (part !== null && data !== null && data.size <= part.size) {
    return { state: "interrupted", record: part, stored: data.size, other: (await storedFile(directory, `${id}.other`)) !== null };
  }
  const old = await storedFile(directory, id);
  const record = await readRecord(directory, `${id}.json`);
  if (record !== null && old?.size === record.size) return { state: "complete", record, data: id };
  await remove(directory, id, SUFFIXES).catch(() => {});
  return { state: "absent", had: data !== null || old !== null };
}

// Resolves to the last message, once every file operation is over.
async function download({ id, mode, token, pack, announced, reserved }, directory) {
  const started = Date.now();
  // There is a partial file to keep once this is set.
  let record = null;
  let stored = 0;
  // Marked as another file: never resumed.
  let other = false;
  let handle = null;
  // Starting again takes any file, then resumes it like any other.
  let restarting = mode === "again";
  // A transfer started, so that a failure can be tried again without the user.
  let accepted = false;
  // The largest the file has been.
  let best = 0;
  let stopped = false;
  // A stop after which the files are deleted.
  let cancelled = false;
  let controller = null;
  // Ends the wait for the timer or for the token.
  let expect = () => {};
  listener = (message) => {
    if (!message.stop && !message.cancel) return expect(message);
    cancelled ||= message.cancel === true;
    stopped = true;
    controller?.abort();
    expect(null);
  };

  // The page ends the wait early with its number.
  const pause = (delay, n) =>
    new Promise((resolve) => {
      const timer = setTimeout(resolve, delay);
      expect = (message) => {
        if (message !== null && message.now !== n) return;
        clearTimeout(timer);
        resolve();
      };
    });
  // Resolves to the token and the reserved room of now, or to null on a stop.
  const ask = (n) =>
    new Promise((resolve) => {
      expect = (message) => {
        if (message === null || message.n === n) resolve(message);
      };
      postMessage({ state: "ask", n });
    });

  const close = () => {
    handle?.close();
    handle = null;
  };
  const writeRecord = async (suffix, value) => {
    const file = await directory.getFileHandle(id + suffix, { create: true });
    const out = await file.createSyncAccessHandle();
    try {
      out.truncate(0);
      writeAll(out, new TextEncoder().encode(JSON.stringify(value)), 0);
      out.flush();
    } finally {
      out.close();
    }
  };
  const fail = async (failure) => {
    if (record !== null) stored = handle?.getSize() ?? stored;
    close();
    const interrupted = (why) => ({ state: "interrupted", record, stored, other, ...why });
    // Without a record, only a new download knows that the files are not a complete one.
    const ours = record === null ? mode === "new" : stored !== record.size;
    if (cancelled && ours) {
      try {
        await remove(directory, id, [".data"]);
      } catch {
        if (record !== null) return interrupted({ code: "not_removed" });
      }
      await remove(directory, id, [".part"]).catch(() => {});
      await remove(directory, id, [".other"]).catch(() => {});
      return { state: "cancelled" };
    }
    if (record === null) {
      // What could not be read is kept: the page says so.
      if (!ours) return { state: "unreadable" };
      await remove(directory, id, [".data", ".part"]).catch(() => {});
      return { state: "failed", ...failure };
    }
    return interrupted(failure);
  };

  // One request, and its bytes into the data file. Resolves to null once the file is whole, else to the failure.
  const attempt = async (position) => {
    controller = new AbortController();
    const wait = (promise) => {
      const timer = setTimeout(() => controller.abort(), STALL);
      return promise.finally(() => clearTimeout(timer));
    };
    // Reports what a burst ends with.
    let report = null;
    try {
      const { network, bot, number } = record ?? pack;
      // What the answer must be the rest of.
      const known = restarting ? null : record;
      const parameters = new URLSearchParams({ network, bot, number, ...(known && { name: known.name, size: known.size }) });
      const headers = { Authorization: `Bearer ${token}` };
      if (position > 0) headers.Range = `bytes=${position}-`;

      let response;
      try {
        // The HTTP cache of the browser must neither serve nor keep a part of a file.
        const options = { headers, cache: "no-store", signal: controller.signal };
        response = await wait(fetch(`api/download?${parameters}`, options));
      } catch {
        return { code: "unreachable" };
      }
      if (response.status !== 200 && response.status !== 206) {
        const body = await wait(response.json()).catch(() => null);
        const theirs = OWN.includes(body?.error) ? undefined : body?.error;
        const code = response.status === 401 ? "401" : theirs;
        return { code, status: response.status, message: body?.message, max: body?.max };
      }
      const length = response.headers.get("Content-Length") ?? "";
      const sent = Number(length);
      if (!/^\d+$/.test(length) || !Number.isSafeInteger(sent) || response.headers.has("Content-Encoding")) {
        return { code: "no_size" };
      }
      const asked =
        position > 0
          ? response.status === 206 &&
            response.headers.get("Content-Range") === `bytes ${position}-${known.size - 1}/${known.size}`
          : response.status === 200;
      if (!asked || (known !== null && sent !== known.size - position)) {
        return { code: known === null ? undefined : "not_rest" };
      }

      if (known === null) {
        const free = await freeRoom(0);
        // The bytes kept until now are deleted first.
        if (sent - stored > free) return { code: "no_exact_room", size: sent, free };
        const next = {
          name: fileName(response, number),
          size: sent,
          network,
          bot,
          number,
          // The name in the result, which the daemon may have changed in `name`.
          announced: record?.announced ?? pack?.announced,
          started: record?.started ?? started,
        };
        const file = await directory.getFileHandle(`${id}.data`, { create: true });
        // Emptied before the new record, so that no old byte is ever under the new name.
        handle = await file.createSyncAccessHandle();
        handle.truncate(0);
        handle.flush();
        close();
        stored = 0;
        best = 0;
        restarting = false;
        // Before the first byte, so that whatever arrives can be resumed.
        await writeRecord(".part", next);
        record = next;
        await remove(directory, id, [".other"]);
        other = false;
      }
      handle = await (await directory.getFileHandle(`${id}.data`)).createSyncAccessHandle();
      handle.truncate(position);
      stored = position;
      accepted = true;
      postMessage({ state: "running", record, written: stored });

      const reader = response.body.getReader();
      let flushed = stored;
      let told = 0;
      let over = false;
      for (;;) {
        const chunk = await wait(reader.read()).catch(() => null);
        if (chunk === null || chunk.done) break;
        over = stored + chunk.value.byteLength > record.size;
        if (over) break;
        writeAll(handle, chunk.value, stored);
        stored += chunk.value.byteLength;
        if (stored - flushed >= FLUSH) {
          handle.flush();
          flushed = stored;
        }
        const tell = () => {
          told = Date.now();
          postMessage({ state: "progress", written: stored });
        };
        clearTimeout(report);
        if (Date.now() - told >= 250) tell();
        else report = setTimeout(tell, 250);
      }
      handle.flush();
      return !over && stored === record.size ? null : { code: "cut" };
    } finally {
      clearTimeout(report);
      // So the daemon stops the bot.
      controller.abort();
    }
  };

  const complete = async () => {
    close();
    try {
      await writeRecord(".done", record);
    } catch (error) {
      await remove(directory, id, [".done"]).catch(() => {});
      throw error;
    }
    await remove(directory, id, [".part", ".other"]).catch(() => {});
    return { state: "complete", record, data: `${id}.data` };
  };

  // Requests until the file is whole, waiting between the attempts.
  const transfer = async (position) => {
    let failures = 0;
    let attempts = 0;
    for (;;) {
      if (stopped) return fail({ code: "stopped" });
      postMessage({ state: "waiting", again: attempts > 0 });
      const failure = await attempt(position);
      stored = handle?.getSize() ?? stored;
      close();
      // Once every byte is flushed, a stop comes too late.
      if (failure === null) return complete();
      if (stopped) return fail({ code: "stopped" });
      if (failure.code === "other_file" && record !== null) {
        // Without the mark, the daemon refuses again after a reload.
        await directory.getFileHandle(`${id}.other`, { create: true }).catch(() => {});
        other = true;
      }
      if (attempts > 0) failures = stored > best ? 0 : failures + 1;
      best = Math.max(best, stored);
      if (!accepted || !passing(failure)) return fail(failure);
      if (failures === WAITS.length) return fail({ ...failure, spent: "failures" });
      if (attempts === MOST_ATTEMPTS) return fail({ ...failure, spent: "attempts" });

      const wait = attempts + 1;
      postMessage({ state: "retry", record, stored, wait, attempt: failures + 1, at: Date.now() + WAITS[failures] });
      await pause(WAITS[failures], wait);
      if (stopped) return fail({ code: "stopped" });
      const answer = await ask(wait);
      if (stopped) return fail({ code: "stopped" });
      if (answer.token === null) return fail({ code: "no_token" });
      const missing = record.size - stored;
      const free = await freeRoom(answer.reserved);
      if (missing > free) return fail({ code: "no_rest_room", size: missing, free });
      token = answer.token;
      attempts += 1;
      // What was flushed is there: no going back.
      position = stored;
    }
  };

  try {
    let position = 0;
    if (mode !== "new") {
      const found = await classify(directory, id);
      if (found.state !== "interrupted" || (mode === "resume" && found.other)) return found;
      ({ record, stored, other } = found);
      best = stored;
      // Starting again has no size to check before the answer.
      if (mode === "resume") {
        position = Math.max(stored - REWIND, 0);
        const missing = record.size - stored;
        const free = await freeRoom(reserved);
        if (missing > free) return await fail({ code: "no_rest_room", size: missing, free });
      }
    } else {
      const free = await freeRoom(reserved);
      // 0 means unknown.
      if (announced > 0 && announced > free) return await fail({ code: "no_room", size: announced, free });
    }
    // A position equal to the size has nothing left to ask.
    if (mode === "resume" && position === record.size) return await complete();
    return await transfer(position);
  } catch (error) {
    return await fail({ code: error.name === "QuotaExceededError" ? "full" : "write" });
  } finally {
    close();
  }
}

const downloads = async () =>
  (await navigator.storage.getDirectory()).getDirectoryHandle("xdcc-downloads", { create: true });

// What to show of a download that another tab has. Read without the lock, so nothing is changed.
async function peek(id) {
  try {
    const directory = await downloads();
    if ((await readRecord(directory, `${id}.done`)) !== null) return null;
    const record = await readRecord(directory, `${id}.part`);
    return record && { state: "elsewhere", record };
  } catch {
    return null;
  }
}

async function run(job) {
  try {
    const directory = await downloads();
    if (["new", "resume", "again"].includes(job.mode)) return await download(job, directory);
    const found = await classify(directory, job.id);
    // A partial file that another tab completed meanwhile is not deleted.
    if (job.mode === "list" || found.state === "absent" || (job.partial && found.state === "complete")) return found;
    await remove(directory, job.id, SUFFIXES);
    return { state: "removed" };
  } catch {
    return { state: "unreadable" };
  }
}

async function start(data) {
  const { id, mode } = data;
  let last = await navigator.locks.request(id, { ifAvailable: true }, (lock) => lock && run(data));
  if (last === null) {
    // A complete file has nothing to wait for.
    if (mode === "remove" && !data.partial) return postMessage({ state: "busy" });
    const elsewhere = mode === "list" ? await peek(id) : { state: "elsewhere" };
    if (elsewhere !== null) postMessage(elsewhere);
    // Whatever was asked, only say what the other tab left.
    last = await navigator.locks.request(id, () => run({ id, mode: "list" }));
  }
  postMessage(last);
}

onmessage = ({ data }) => (data.mode ? start(data) : listener(data));
