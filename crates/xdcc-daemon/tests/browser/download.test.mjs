// Downloads in a real browser, as designed in docs/design/downloads.md.
import assert from "node:assert/strict";
import { test } from "node:test";

import { TOKEN, base, enter, open, says, search, signedIn, start } from "./harness.mjs";

start({ packs: { ExampleBot: [["45M", "Made-up.File.tar"]] } });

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
    await search(page, "made");
    await says(page, "#results-title", '1 pack for "made"');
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
