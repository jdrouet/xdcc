// The cleanup of the page of version 0.4.0, as released. A page of a newer version can
// share its storage with an older tab, which must leave the new files alone.
export async function cleanup040() {
  const kept = new Set();
  const downloadsNote = {};
  const downloadsSection = {};
  const showStored = () => {};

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

  const OURS = /^([\da-f]{8}-[\da-f]{4}-4[\da-f]{3}-[89ab][\da-f]{3}-[\da-f]{12})(\.json)?$/;
  const root = await navigator.storage.getDirectory();
  const found = await root.getDirectoryHandle("xdcc-downloads");
  const ids = new Set();
  for await (const name of found.keys()) {
    const id = OURS.exec(name)?.[1];
    if (id) ids.add(id);
  }
  await Promise.all([...ids].map((id) => restore(found, id)));
}
