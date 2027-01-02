# Portal

Portal makes your Mac and Windows computers feel like one workspace. Copy text on one and paste it on the other, send files, or open the Chrome tabs you left on the other one.

Devices talk to each other directly and every connection is encrypted. There are no accounts, and nothing is stored online unless you agree to keep an encrypted copy of your open tabs there. See [what Portal shares](docs/privacy.html).

## Status

An early test version. Working today: pairing with a nearby computer or by a short code, the device list, text clipboard sync, sending files and folders, sending Chrome tabs and tab groups, and opening another device's tabs while it is off.

## Pairing

Open Portal on both computers while they're on the same network. Each shows the other's name. Choose **Pair** on one, and confirm on both that they show the same code. If a computer doesn't show up, for example because it's on another network, choose **Can't see it?** and type the eight-character code that one shows into the other.

## Sending files

Drop files or folders on Portal's window, or choose **Choose files**. They arrive in the other computer's Downloads folder, and never replace a file that is already there. A transfer that is cancelled or cut off leaves nothing behind, and can't be resumed. Shortcuts and links inside folders are left out.

## Sending Chrome tabs

1. In Portal, choose **Add Portal to Chrome** and follow the steps, which also work in Brave. Do this on both computers.
2. In Chrome, click the Portal icon in the toolbar. Pick this tab, this window or all windows, and then a device. To send a few tabs, select them first with Cmd or Ctrl and a click.
3. On the other computer, choose **Open in Chrome**.

Pages, order, pinned tabs and groups move across. Logins, half-filled forms and page history don't. Incognito windows are never sent.

Each device also keeps a copy of the tabs that are open on your others, under **Windows on your other computers**. Open a whole window with its groups, or one tab, while the other device is on or off. The Portal icon in Chrome lists the same windows. You don't have to touch the other device. If the other computer keeps a copy online, you get its latest tabs even if this one was off when they changed. Otherwise you get the tabs from the last time both were on.

## What to know

- Both devices must be on, with Portal open. Text copied while a device is offline isn't sent to it later.
- Portal skips text that a password manager marks as private. It can't recognise a password copied from an ordinary document, so pause sync before copying one.
- Your paired devices store the addresses and titles of your open tabs, unencrypted. To stop that and delete the copies, turn off **Show this computer's tabs on my other computers**. A device that is offline deletes its copy when it next connects.
- If you choose **Keep a copy online**, your open tabs are also stored in an online mailbox, encrypted on your device with a key that only your paired devices get. The server can see your IP address, when your tabs change and roughly how much data there is. It deletes a copy that hasn't changed for 90 days.
- While the pairing screen is open, other computers on the same network can see your computer's name.
- Portal asks GitHub once a day whether there is a new version, and tells you. It doesn't install it by itself.
- Anyone who can use a paired device can send files to yours without asking. Remove devices you no longer have.
- Clipboard history holds the last 25 items in memory, and is gone when you quit.
- When devices can't connect directly, iroh's public relays pass the encrypted data along. Relays can't read it, but they can see IP addresses and how much was sent.

## Releasing

1. Raise the version in `Cargo.toml`, `apps/desktop/package.json`, and the extension's `manifest.json` and `worker.js`.
2. On GitHub, open **Actions > Build > Run workflow**, tick **Publish this version** and run it on `main`.

Portal then tells everyone who has an older version. The website is in `docs`, for GitHub Pages.

## Development

You need [Rust](https://rustup.rs), [Node.js](https://nodejs.org) and [Tauri's system requirements](https://v2.tauri.app/start/prerequisites/).

```sh
cd apps/desktop
npm install
npm run tauri dev
```

`cargo test -p portal-core` tests pairing and sync between devices simulated on one computer. `npm test` in `apps/desktop` tests the extension, and checks that the window and the popup never scroll sideways. Run `npm run build` first.

To run two copies of the app at once, set `PORTAL_PROFILE` to a different name for each.

The mailbox runs on Cloudflare's free plan:

[![Deploy to Cloudflare](https://deploy.workers.cloudflare.com/button)](https://deploy.workers.cloudflare.com/?url=https://github.com/darshanvinay/portal/tree/main/apps/mailbox)

To use your own, put its address in `MAILBOX` in `apps/desktop/src-tauri/src/state.rs`. To run the mailbox on your computer, use `npm install` and `npm run dev` in `apps/mailbox`, and start Portal with `PORTAL_MAILBOX` set to its address.

| Folder | Contents |
| --- | --- |
| `crates/portal-core` | Identity, trusted devices, networking and clipboard. It has no interface. |
| `apps/chrome-extension` | The Chrome extension, in plain JavaScript with no build step |
| `apps/mailbox` | The Cloudflare Worker that holds encrypted copies of open tabs |
| `apps/desktop/src` | The window, in React |
| `apps/desktop/src-tauri` | The app that joins the two |

## License

Portal is free and open source under the [MIT license](LICENSE).
