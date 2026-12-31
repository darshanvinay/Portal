const list = document.getElementById("devices");
const status = document.getElementById("status");
let sending = false;

const count = (n, noun) => `${n} ${noun}${n === 1 ? "" : "s"}`;

function show(devices) {
  showOpen(devices);
  list.replaceChildren(
    ...devices.map((device) => {
      const button = document.createElement("button");
      button.textContent = device.online ? `Send to ${device.name}` : `${device.name} is offline`;
      button.disabled = !device.online || sending;
      button.onclick = () => send(device, devices);
      return button;
    }),
  );
  if (devices.length === 0) {
    status.textContent = "Open the Portal app and pair a device first.";
  } else if (status.textContent.startsWith("Open the Portal app")) {
    status.textContent = "";
  }
}

/** Lists the windows of the other devices, each of which opens here with a click. */
function showOpen(devices) {
  const parts = devices
    .filter((device) => device.windows.length > 0)
    .flatMap((device) => {
      const title = document.createElement("h1");
      title.textContent = `Open from ${device.name}`;
      const windows = document.createElement("div");
      windows.append(...device.windows.map((window, i) => windowButton(device, window, i)));
      return [title, windows];
    });
  document.getElementById("open").replaceChildren(...parts);
}

function windowButton(device, window, i) {
  const button = document.createElement("button");
  button.className = "window";
  const groups = window.groups.length > 0 ? `: ${window.groups.join(", ")}` : "";
  button.textContent = `Window with ${count(window.tabs, "tab")}${groups}`;
  const titles = document.createElement("small");
  titles.textContent = window.titles.join(", ");
  button.append(titles);
  button.onclick = async () => {
    status.textContent = "Opening…";
    const { error } = await chrome.runtime.sendMessage({ type: "fetch", device: device.id, window: i });
    status.textContent = error ?? "";
  };
  return button;
}

async function send(device, devices) {
  sending = true;
  show(devices);
  status.textContent = "Sending…";
  const what = document.querySelector("input[name=what]:checked").value;
  const windowId = (await chrome.windows.getCurrent()).id;
  const result = await chrome.runtime.sendMessage({ type: "send", device: device.id, what, windowId });
  sending = false;
  show(devices);
  if (result.error) {
    status.textContent = result.error;
    return;
  }
  const tabs = count(result.sent, "tab");
  const skipped = result.skipped > 0 ? ` Skipped ${result.skipped} that can't be opened elsewhere.` : "";
  status.textContent = `Sent ${tabs} to ${device.name}.${skipped}`;
}

chrome.tabs.query({ highlighted: true, currentWindow: true }).then(({ length }) => {
  if (length < 2) return;
  document.getElementById("selected").textContent = `${length} selected tabs`;
  document.querySelector("input[value=selected]").checked = true;
});
chrome.runtime.onMessage.addListener((message) => {
  if (message.type === "devices") show(message.devices);
});
chrome.runtime.sendMessage({ type: "hello" }).then(({ devices }) => show(devices));
