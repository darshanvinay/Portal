# Portal

Portal makes your Mac and Windows computers feel like one workspace. Copy text on one and paste it on the other, or send a whole Chrome window across.

Devices talk to each other directly and every connection is encrypted. There are no accounts, and Portal has no server that stores your data.

## Status

An early test version. Working today: pairing by link, the device list, text clipboard sync, and sending Chrome tabs and tab groups. Next: file transfer.

## Sending Chrome tabs

1. In Portal, choose **Add Portal to Chrome** and follow the steps. Do this on both computers.
2. In Chrome, click the Portal icon in the toolbar and choose a device.
3. On the other computer, choose **Open in Chrome**.

Pages, order, pinned tabs and groups move across. Logins, half-filled forms and page history don't. Incognito windows are never sent.

## What to know

- Both devices must be on, with Portal open. Text copied while a device is offline isn't sent to it later.
- Portal skips text that a password manager marks as private. It can't recognise a password copied from an ordinary document, so pause sync before copying one.
- Clipboard history holds the last 25 items in memory, and is gone when you quit.
- When devices can't connect directly, iroh's public relays pass the encrypted data along. Relays can't read it, but they can see IP addresses and how much was sent.

## Development

You need [Rust](https://rustup.rs), [Node.js](https://nodejs.org) and [Tauri's system requirements](https://v2.tauri.app/start/prerequisites/).

```sh
cd apps/desktop
npm install
npm run tauri dev
```

`cargo test -p portal-core` tests pairing and sync between devices simulated on one computer. To run two copies of the app at once, set `PORTAL_PROFILE` to a different name for each.

| Folder | Contents |
| --- | --- |
| `crates/portal-core` | Identity, trusted devices, networking and clipboard. It has no interface. |
| `apps/chrome-extension` | The Chrome extension, in plain JavaScript with no build step |
| `apps/desktop/src` | The window, in React |
| `apps/desktop/src-tauri` | The app that joins the two |
