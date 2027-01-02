// Checks that nothing makes the window scroll sideways, however long the names
// and titles are. Run `npm run build` first. Uses the installed Chrome, or the
// one in CHROME.
import assert from "node:assert/strict";
import { createServer } from "node:http";
import { readFile } from "node:fs/promises";
import { extname, join } from "node:path";
import { after, before, test } from "node:test";
import { chromium } from "playwright-core";

const dist = join(import.meta.dirname, "../dist");
const extension = join(import.meta.dirname, "../../chrome-extension");
const types = { ".html": "text/html", ".js": "text/javascript", ".css": "text/css" };

const title = "Introduction to Computer Science, lecture 14: slides and recording";
const url = `https://example.com/${"withoutbreaks".repeat(40)}`;
const name = "DESKTOP 7HQ2K1L in the den upstairs, old";
const window = (groups) => ({
  groups,
  tabs: [url, title, title, title].map((t) => ({ url, title: t.repeat(3) })),
});
const empty = {
  error: null, ready: true, name, devices: [], pairRequest: null, nearby: [], update: null,
  version: "0.0.0", paused: false, clipboardError: null, clips: [], chromeConnected: false,
  chromeOutdated: false, workspaces: [], sharesTabs: true, storesTabsOnline: null,
  savedTabs: [], dragging: false, chosen: [], transfers: [],
};
const transfer = { id: 1, sending: true, peer: name, name: `${"x".repeat(200)}.pdf`, items: 3, total: 9e8, done: 4e8, skipped: 2 };
const states = {
  "a new user": { ...empty, nearby: [{ id: "n", name }], pairRequest: { name, code: "402 913" } },
  "a busy user": {
    ...empty,
    devices: [{ id: "a", name, online: true, lastSeen: 1 }, { id: "b", name, online: false, lastSeen: 1 }],
    update: "9.9.9",
    chromeConnected: true,
    chromeOutdated: true,
    clips: [{ id: 1, text: url, from: name }],
    clipboardError: url,
    workspaces: [{ id: 1, from: name, status: { kind: "failed", error: url }, tabs: 2, windows: 2, groups: [title], titles: [url, title] }],
    savedTabs: [{ device: "a", changed: 1, windows: [window([]), window([title, title])] }],
    chosen: [`${"x".repeat(200)}.pdf`],
    transfers: [{ ...transfer, state: "moving", error: null }, { ...transfer, id: 2, state: "failed", error: url }],
  },
};

let browser, server, base;
before(async () => {
  server = createServer(async (request, response) => {
    const path = new URL(request.url, "http://x").pathname;
    const file = path.startsWith("/extension/") ? join(extension, path.slice(11)) : join(dist, path === "/" ? "index.html" : path);
    try {
      const body = await readFile(file);
      response.setHeader("content-type", types[extname(file)] ?? "application/octet-stream");
      response.end(body);
    } catch {
      response.writeHead(404).end();
    }
  });
  await new Promise((done) => server.listen(0, "127.0.0.1", done));
  base = `http://127.0.0.1:${server.address().port}`;
  const executablePath = process.env.CHROME;
  browser = await chromium.launch(executablePath ? { executablePath } : { channel: "chrome" });
});
after(async () => {
  await browser?.close();
  server?.close();
});

/** Opens a page and returns how far it reaches past its right edge. */
async function overflow(path, width, prepare, data, ready) {
  const page = await browser.newPage({ viewport: { width, height: 480 } });
  const errors = [];
  page.on("pageerror", (e) => errors.push(e.message));
  await page.addInitScript(prepare, data);
  await page.goto(base + path);
  await page.waitForSelector(ready);
  const extra = await page.evaluate(() => {
    for (const d of document.querySelectorAll("details")) d.open = true;
    const scrollers = [document.documentElement, ...document.querySelectorAll("ul, #open div")];
    return Math.max(...scrollers.map((e) => e.scrollWidth - e.clientWidth));
  });
  await page.close();
  assert.deepEqual(errors, []);
  return extra;
}

for (const [who, state] of Object.entries(states)) {
  for (const width of [320, 380, 480, 900]) {
    test(`the window fits ${who} at ${width} pixels`, async () => {
      const prepare = (snapshot) => {
        window.__TAURI_INTERNALS__ = {
          transformCallback: () => 1,
          invoke: async (command) => (command === "snapshot" ? snapshot : command === "starts_at_login" ? false : 1),
        };
      };
      assert.equal(await overflow("/", width, prepare, state, "main section"), 0);
    });
  }
}

test("a code and a link can be shown in a narrow window", async () => {
  const page = await browser.newPage({ viewport: { width: 320, height: 480 } });
  await page.addInitScript(([snapshot, link]) => {
    const answers = { snapshot, create_code: "K7QM-4XZP", create_link: link, starts_at_login: false };
    window.__TAURI_INTERNALS__ = {
      transformCallback: () => 1,
      invoke: async (command) => answers[command] ?? 1,
    };
  }, [empty, `portal://pair/${url}`]);
  await page.goto(base);
  await page.click("summary");
  const fits = () => page.evaluate(() => document.documentElement.scrollWidth <= document.documentElement.clientWidth);
  await page.click("text=Show a code");
  await page.waitForSelector("text=K7QM-4XZP");
  assert.ok(await fits());
  if (process.env.SHOT) await page.screenshot({ path: process.env.SHOT, fullPage: true });
  await page.click("text=Use a link instead");
  await page.waitForSelector("text=Copy link");
  assert.equal(await page.getByText("K7QM-4XZP").count(), 0);
  assert.ok(await fits());
  await page.close();
});

test("the popup in Chrome fits", async () => {
  const prepare = ([name, title]) => {
    const windows = [{ tabs: 4, groups: [title], titles: [title, title] }];
    const devices = [{ id: "a", name, online: true, windows }, { id: "b", name, online: false, windows }];
    window.chrome = {
      tabs: { query: async () => [] },
      runtime: { onMessage: { addListener() {} }, sendMessage: async () => ({ devices }) },
    };
  };
  const extra = await overflow("/extension/popup.html", 332, prepare, [name, url], "#devices button");
  assert.equal(extra, 0);
});
