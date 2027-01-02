// Runs the extension's worker with a stand-in for Chrome.
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { join } from "node:path";
import { test } from "node:test";
import vm from "node:vm";

const file = join(import.meta.dirname, "../../chrome-extension/worker.js");
const code = await readFile(file, "utf8");

/** Starts the worker. Returns what it sent to the app, and a way to answer. */
function start(windows, groups = []) {
  const sent = [];
  const opened = [];
  let answer;
  let nextId = 100;
  const event = { addListener() {}, removeListener() {} };
  const chrome = {
    runtime: {
      onStartup: event, onInstalled: event, onMessage: event,
      getManifest: () => ({ version: "0.0.0" }),
      sendMessage: async () => {},
      connectNative: () => ({
        postMessage: (m) => sent.push(JSON.parse(JSON.stringify(m))),
        onMessage: { addListener: (f) => (answer = f) },
        onDisconnect: event,
      }),
    },
    alarms: { create() {}, onAlarm: event },
    storage: { local: { get: async () => ({}), set: async () => {} } },
    windows: {
      onRemoved: event,
      getAll: async () => windows,
      create: async ({ url }) => {
        opened.push({ url });
        return { id: 9, tabs: [{ id: nextId++ }] };
      },
    },
    tabs: {
      onUpdated: event, onRemoved: event, onMoved: event, onAttached: event,
      create: async ({ url, pinned }) => {
        opened.push({ url, pinned });
        return { id: nextId++ };
      },
      update: async () => {},
      get: async () => ({ status: "complete" }),
      group: async ({ tabIds }) => {
        opened.push({ grouped: tabIds.length });
        return 1;
      },
    },
    tabGroups: {
      onUpdated: event,
      query: async ({ windowId }) => groups.filter((g) => g.windowId === windowId),
      update: async (_id, { title }) => opened.push({ title }),
    },
  };
  const context = vm.createContext({ chrome, setTimeout: (f) => setTimeout(f, 0), clearTimeout });
  vm.runInContext(code, context);
  return { sent, opened, answer: (m) => answer(m) };
}

const until = async (check) => {
  for (let i = 0; i < 200 && !check(); i++) await new Promise((r) => setTimeout(r, 5));
  assert.ok(check(), "it never happened");
};

test("open tabs are reported without private or local pages", async () => {
  const tab = (url, more) => ({ url, title: "Page", pinned: false, groupId: -1, ...more });
  const { sent } = start(
    [
      { id: 1, tabs: [tab("https://a.example/", { pinned: true }), tab("https://b.example/", { groupId: 5 }), tab("file:///secret.txt"), tab("chrome://settings")] },
      { id: 2, incognito: true, tabs: [tab("https://private.example/")] },
    ],
    [{ id: 5, windowId: 1, title: "Chem", color: "red", collapsed: false }],
  );
  await until(() => sent.some((m) => m.type === "tabs"));
  assert.deepEqual(sent.find((m) => m.type === "tabs").workspace, {
    loose: false,
    windows: [
      {
        groups: [{ title: "Chem", color: "red", collapsed: false }],
        tabs: [
          { url: "https://a.example/", title: "Page", pinned: true, group: null },
          { url: "https://b.example/", title: "Page", pinned: false, group: 0 },
        ],
      },
    ],
  });
});

test("a window opens with its tabs in order and its groups", async () => {
  const { sent, opened, answer } = start([]);
  const tab = (url, group) => ({ url, title: "", pinned: false, group });
  const tabs = [tab("https://1.example/", null), tab("https://2.example/", 0), tab("https://3.example/", 0)];
  const groups = [{ title: "Chem", color: "red", collapsed: false }];
  answer({ type: "open", id: 7, workspace: { loose: false, windows: [{ tabs, groups }] } });
  await until(() => sent.some((m) => m.type === "opened"));
  assert.deepEqual(sent.find((m) => m.type === "opened"), { type: "opened", id: 7, error: null });
  assert.deepEqual(opened.filter((o) => o.url).map((o) => o.url), tabs.map((t) => t.url));
  assert.deepEqual(opened.slice(-2), [{ grouped: 2 }, { title: "Chem" }]);
});
