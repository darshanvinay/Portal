// Talks to the Portal app, collects tabs to send, and opens tabs that arrive.
// The shape of a workspace is defined in crates/portal-core/src/workspace.rs.

const HOST = "app.portal.bridge";
// Also in the manifest. Chrome can run an old worker with a new manifest when the
// files changed while it was closed, so the worker has to know its own version.
const VERSION = "0.4.1";
const BATCH = 6; // Tabs loading at once
const LOAD_TIMEOUT = 8000;
const KEEP_LOADED = 10; // In larger windows, unload tabs until they're needed
const REPORT_DELAY = 2000; // Lets a burst of changes settle first
const RELOAD_AGAIN = 60 * 60 * 1000;

let port = null;
let devices = [];
let nextRequest = 1;
const waiting = new Map(); // Request number -> function that takes the answer
let report = null; // The timer for the next report of open tabs

// --- Connection to the app ---

function connect() {
  if (port) return;
  const p = chrome.runtime.connectNative(HOST);
  port = p;
  p.onMessage.addListener(receive);
  p.postMessage({ type: "hello", version: chrome.runtime.getManifest().version, worker: VERSION });
  reportSoon();
  p.onDisconnect.addListener(() => {
    void chrome.runtime.lastError; // Expected whenever Portal isn't running
    if (port !== p) return;
    port = null;
    devices = [];
    for (const answer of waiting.values()) answer("Portal isn't running");
    waiting.clear();
    tellPopup();
  });
}

function receive(message) {
  if (message.type === "devices") {
    devices = message.devices;
    tellPopup();
  } else if (message.type === "sent") {
    waiting.get(message.request)?.(message.error);
    waiting.delete(message.request);
  } else if (message.type === "version") {
    updateTo(message.version);
  } else if (message.type === "open") {
    open(message.workspace).then(
      () => port?.postMessage({ type: "opened", id: message.id, error: null }),
      (e) => port?.postMessage({ type: "opened", id: message.id, error: String(e.message ?? e) }),
    );
  }
}

/** Loads the files that a newer app has put in place of this extension's. */
async function updateTo(version) {
  if (version === VERSION) return;
  // Not over and over, in case the files are not the app's own.
  const { reloadedAt = 0 } = await chrome.storage.local.get("reloadedAt");
  if (Math.abs(Date.now() - reloadedAt) < RELOAD_AGAIN) return;
  await chrome.storage.local.set({ reloadedAt: Date.now() });
  chrome.runtime.reload();
}

// Chrome may start before Portal does, so keep trying.
chrome.alarms.create("connect", { periodInMinutes: 0.5 });
chrome.alarms.onAlarm.addListener(connect);
chrome.runtime.onStartup.addListener(connect);
chrome.runtime.onInstalled.addListener(connect);
connect();

// --- The popup ---

function tellPopup() {
  // Fails when the popup is closed, which is fine.
  chrome.runtime.sendMessage({ type: "devices", devices }).catch(() => {});
}

chrome.runtime.onMessage.addListener((message, _sender, reply) => {
  if (message.type === "hello") {
    connect();
    port?.postMessage({ type: "refresh" });
    reply({ devices });
  } else if (message.type === "send") {
    send(message.device, message.what, message.windowId).then(reply);
    return true; // The reply comes later
  } else if (message.type === "fetch") {
    ask({ type: "fetch", device: message.device, window: message.window }).then((error) => reply({ error }));
    return true;
  }
});

/** Asks the app to do something. Returns the error, if there is one. */
async function ask(message) {
  if (!port) return "Portal isn't running.";
  const request = nextRequest++;
  return new Promise((answer) => {
    waiting.set(request, answer);
    port.postMessage({ ...message, request });
  });
}

/** Returns `{ error }` or `{ sent, skipped }`. */
async function send(device, what, windowId) {
  const { workspace, skipped } = await capture(what, windowId);
  const sent = workspace.windows.reduce((n, w) => n + w.tabs.length, 0);
  if (sent === 0) return { error: "There are no web pages to send." };
  const error = await ask({ type: "send", device, workspace });
  return error ? { error } : { sent, skipped };
}

// --- Collecting tabs ---

/** Collects the "selected" tabs of a window, the whole "window", or "all" windows. */
async function capture(what, windowId) {
  const loose = what === "selected";
  const all = await chrome.windows.getAll({ populate: true, windowTypes: ["normal"] });
  let skipped = 0;
  const windows = [];
  for (const window of all) {
    // Incognito tabs never leave this computer.
    if (window.incognito || (what !== "all" && window.id !== windowId)) continue;
    const chromeGroups = await chrome.tabGroups.query({ windowId: window.id });
    const groups = [];
    const position = new Map();
    const tabs = [];
    for (const tab of window.tabs) {
      if (loose && !tab.highlighted) continue;
      const url = tab.pendingUrl || tab.url || "";
      // Chrome's own pages and local files can't be opened elsewhere.
      if (!/^https?:\/\//.test(url)) {
        if (!url.startsWith("chrome://newtab")) skipped++;
        continue;
      }
      const group = loose ? undefined : chromeGroups.find((g) => g.id === tab.groupId);
      if (group && !position.has(group.id)) {
        position.set(group.id, groups.length);
        groups.push({ title: group.title ?? "", color: group.color, collapsed: group.collapsed });
      }
      tabs.push({
        url,
        title: tab.title ?? "",
        pinned: tab.pinned && !loose,
        group: group ? position.get(group.id) : null,
      });
    }
    if (tabs.length > 0) windows.push({ tabs, groups });
  }
  return { workspace: { windows, loose }, skipped };
}

// --- Sharing what is open ---

// Portal keeps the other devices' copy of these tabs up to date, so that they
// can be opened while this computer is off.
function reportSoon() {
  if (report !== null) return;
  report = setTimeout(async () => {
    report = null;
    const { workspace } = await capture("all");
    port?.postMessage({ type: "tabs", workspace });
  }, REPORT_DELAY);
}

chrome.tabs.onUpdated.addListener((_id, change) => {
  // Skips changes to the title alone, because some pages change it all the time.
  if (change.url || change.status === "complete" || "pinned" in change || "groupId" in change) {
    reportSoon();
  }
});
chrome.tabs.onRemoved.addListener((_id, { isWindowClosing }) => {
  if (!isWindowClosing) reportSoon();
});
chrome.windows.onRemoved.addListener(reportSoon);
chrome.tabs.onMoved.addListener(reportSoon);
chrome.tabs.onAttached.addListener(reportSoon);
chrome.tabGroups.onUpdated.addListener(reportSoon);

// --- Opening tabs ---

async function open(workspace) {
  for (const window of workspace.windows) {
    if (!workspace.loose || !(await addToCurrentWindow(window.tabs))) await openWindow(window);
  }
}

/** Returns false if no window is open. */
async function addToCurrentWindow(tabs) {
  const all = await chrome.windows.getAll({ windowTypes: ["normal"] });
  const usable = all.filter((w) => !w.incognito);
  if (usable.length === 0) return false;
  const last = await chrome.windows.getLastFocused({ windowTypes: ["normal"] }).catch(() => null);
  const windowId = (usable.find((w) => w.id === last?.id) ?? usable[0]).id;
  for (const [i, tab] of tabs.entries()) {
    await chrome.tabs.create({ windowId, url: tab.url, active: i === 0 });
  }
  await chrome.windows.update(windowId, { focused: true });
  return true;
}

async function openWindow({ tabs, groups }) {
  const [first, ...rest] = tabs;
  const window = await chrome.windows.create({ url: first.url, focused: true });
  const firstTab = window.tabs[0];
  if (first.pinned) await chrome.tabs.update(firstTab.id, { pinned: true });
  const members = groups.map(() => []);
  if (first.group !== null) members[first.group].push(firstTab.id);

  const unload = tabs.length > KEEP_LOADED;
  for (let i = 0; i < rest.length; i += BATCH) {
    const opened = [];
    // One at a time, because the order of the tabs matters.
    for (const tab of rest.slice(i, i + BATCH)) {
      const { id } = await chrome.tabs.create({
        windowId: window.id,
        url: tab.url,
        pinned: tab.pinned,
        active: false,
      });
      if (tab.group !== null) members[tab.group].push(id);
      opened.push(id);
    }
    if (i + BATCH < rest.length || unload) await Promise.all(opened.map(loaded));
    if (!unload) continue;
    for (const id of opened) {
      const kept = await chrome.tabs.discard(id).catch(() => null);
      // Older versions of Chrome give an unloaded tab a new ID.
      if (kept && kept.id !== id) {
        for (const list of members) {
          const at = list.indexOf(id);
          if (at >= 0) list[at] = kept.id;
        }
      }
    }
  }

  for (const [i, tabIds] of members.entries()) {
    if (tabIds.length === 0) continue;
    const groupId = await chrome.tabs.group({ tabIds, createProperties: { windowId: window.id } });
    const { title, color, collapsed } = groups[i];
    await chrome.tabGroups.update(groupId, { title, color, collapsed });
  }
}

/** Waits until a tab has loaded, been closed, or taken too long. */
function loaded(id) {
  return new Promise((resolve) => {
    const finish = () => {
      clearTimeout(timer);
      chrome.tabs.onUpdated.removeListener(updated);
      chrome.tabs.onRemoved.removeListener(removed);
      resolve();
    };
    const updated = (tabId, change) => {
      if (tabId === id && change.status === "complete") finish();
    };
    const removed = (tabId) => {
      if (tabId === id) finish();
    };
    const timer = setTimeout(finish, LOAD_TIMEOUT);
    chrome.tabs.onUpdated.addListener(updated);
    chrome.tabs.onRemoved.addListener(removed);
    // It may have finished before we started listening.
    chrome.tabs.get(id).then((tab) => tab.status === "complete" && finish(), finish);
  });
}
