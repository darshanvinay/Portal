const list = document.getElementById("devices");
const status = document.getElementById("status");
let sending = false;

function show(devices) {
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
  const tabs = result.sent === 1 ? "1 tab" : `${result.sent} tabs`;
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
