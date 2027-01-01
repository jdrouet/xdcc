"use strict";

// Without a byte or an answer. The daemon needs less to answer.
const STALL = 180_000;
// The codes of this worker, which an answer must not pass for.
const OWN = ["401", "unreachable", "no_size", "cut", "full", "write"];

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

// Resolves to the last message, once the file has its record or is gone.
async function download(id, token, { network, bot, number }) {
  const started = Date.now();
  const controller = new AbortController();
  const wait = (promise) => {
    const timer = setTimeout(() => controller.abort(), STALL);
    return promise.finally(() => clearTimeout(timer));
  };
  let directory = null;
  let handle = null;
  const fail = async (code, details) => {
    // So the daemon stops the bot.
    controller.abort();
    handle?.close();
    for (const name of [id, `${id}.json`]) {
      await directory?.removeEntry(name).catch(() => {});
    }
    return { state: "failed", code, ...details };
  };

  let response;
  try {
    const parameters = new URLSearchParams({ network, bot, number });
    response = await wait(
      fetch(`api/download?${parameters}`, {
        headers: { Authorization: `Bearer ${token}` },
        signal: controller.signal,
      }),
    );
  } catch {
    return fail("unreachable");
  }
  if (response.status !== 200) {
    const body = await wait(response.json()).catch(() => null);
    const theirs = OWN.includes(body?.error) ? undefined : body?.error;
    const code = response.status === 401 ? "401" : theirs;
    return fail(code, { message: body?.message, max: body?.max });
  }
  const length = response.headers.get("Content-Length") ?? "";
  const size = Number(length);
  if (!/^\d+$/.test(length) || !Number.isSafeInteger(size) || response.headers.has("Content-Encoding")) {
    return fail("no_size");
  }

  try {
    const name = fileName(response, number);
    const root = await navigator.storage.getDirectory();
    directory = await root.getDirectoryHandle("xdcc-downloads", { create: true });
    const file = await directory.getFileHandle(id, { create: true });
    handle = await file.createSyncAccessHandle();
    postMessage({ state: "running", name, size });
    const reader = response.body.getReader();
    let written = 0;
    for (;;) {
      const chunk = await wait(reader.read()).catch(() => null);
      if (chunk === null) return fail("cut");
      if (chunk.done) break;
      writeAll(handle, chunk.value, written);
      written += chunk.value.byteLength;
    }
    if (written !== size) return fail("cut");
    handle.flush();
    handle.close();
    // A file is complete once it has its record, so the data is closed first.
    const record = { name, size, network, bot, number, started };
    const recordFile = await directory.getFileHandle(`${id}.json`, { create: true });
    handle = await recordFile.createSyncAccessHandle();
    writeAll(handle, new TextEncoder().encode(JSON.stringify(record)), 0);
    handle.flush();
    handle.close();
    return { state: "complete" };
  } catch (error) {
    return fail(error.name === "QuotaExceededError" ? "full" : "write");
  }
}

onmessage = async ({ data: { id, token, pack } }) => {
  postMessage(await navigator.locks.request(id, () => download(id, token, pack)));
};
