// Talks to the Portal app, collects tabs to send, and opens tabs that arrive.
// The shape of a workspace is defined in crates/portal-core/src/workspace.rs.

const HOST = "app.portal.bridge";
const BATCH = 6; // Tabs loading at once
const LOAD_TIMEOUT = 8000;
const KEEP_LOADED = 10; // In larger windows, unload tabs until they're needed

let port = null;
let devices = [];
let nextRequest = 1;
const waiting = new Map(); // Request number -> function that takes the answer

// --- Connection to the app ---

function connect() {
  if (port) return;
  const p = chrome.runtime.connectNative(HOST);
  port = p;
  p.onMessage.addListener(receive);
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
  } else if (message.type === "open") {
    open(message.workspace).then(
      () => port?.postMessage({ type: "opened", id: message.id, error: null }),
      (e) => port?.postMessage({ type: "opened", id: message.id, error: String(e.message ?? e) }),
    );
  }
}

// Chrome may start before Portal does, so keep trying.
chrome.alarms.create("connect", { periodInMinutes: 0.5 });
chrome.alarms.onAlarm.addListener(connect);
chrome.runtime.onStartup.addListener(connect);
chrome.runtime.onInstalled.addListener(connect);
connect();
