// Holds the latest encrypted copy of each device's open tabs, so that its other
// devices can read them while it is off.
//
// A mailbox's address is a public key. Only the device with the matching private
// key can write to it, and this server can't read what is inside.
// `crates/portal-core/src/mailbox.rs` is the other half.
import { DurableObject } from "cloudflare:workers";

const MAX_BYTES = 1_000_000;
const SIGNATURE = 64;
const HEADER = SIGNATURE + 8; // The signature, then the time in milliseconds
const CONTEXT = new TextEncoder().encode("portal/mailbox/1");
const KEEP_FOR = 90 * 24 * 60 * 60 * 1000;

export default {
  async fetch(request, env) {
    const { pathname, searchParams } = new URL(request.url);
    if (pathname === "/") return new Response("Portal's mailbox is running.\n");
    const address = pathname.match(/^\/v1\/([0-9a-f]{64})$/)?.[1];
    if (!address) return new Response(null, { status: 404 });
    const mailbox = env.MAILBOX.get(env.MAILBOX.idFromName(address));

    if (request.method === "GET") {
      const message = await mailbox.read();
      if (!message) return new Response(null, { status: 404 });
      if (timeOf(message) <= Number(searchParams.get("after"))) {
        return new Response(null, { status: 204 });
      }
      return new Response(message, { headers: { "cache-control": "no-store" } });
    }

    if (request.method === "PUT") {
      if (!(Number(request.headers.get("content-length")) <= MAX_BYTES)) {
        return new Response(null, { status: 413 });
      }
      const message = new Uint8Array(await request.arrayBuffer());
      if (message.length <= HEADER || message.length > MAX_BYTES) {
        return new Response(null, { status: 400 });
      }
      if (!(await isSigned(address, message))) return new Response(null, { status: 403 });
      // An older message can't replace a newer one, even if someone replays it.
      const newest = await mailbox.write(message);
      return newest === null
        ? new Response(null, { status: 204 })
        : new Response(String(newest), { status: 409 });
    }
    return new Response(null, { status: 405 });
  },
};

export class Mailbox extends DurableObject {
  read() {
    return this.ctx.storage.get("message");
  }

  /** Returns null, or the time of the stored message if that one is newer. */
  async write(message) {
    const old = await this.read();
    if (old && timeOf(old) >= timeOf(message)) return timeOf(old);
    await this.ctx.storage.put("message", message);
    await this.ctx.storage.setAlarm(Date.now() + KEEP_FOR);
    return null;
  }

  /** Runs when a device hasn't written for a long time. */
  async alarm() {
    await this.ctx.storage.deleteAll();
  }
}

function timeOf(message) {
  const view = new DataView(message.buffer, message.byteOffset, message.byteLength);
  return Number(view.getBigUint64(SIGNATURE));
}

async function isSigned(address, message) {
  const signed = new Uint8Array(CONTEXT.length + message.length - SIGNATURE);
  signed.set(CONTEXT);
  signed.set(message.subarray(SIGNATURE), CONTEXT.length);
  try {
    const bytes = Uint8Array.from(address.match(/../g), (hex) => parseInt(hex, 16));
    const key = await crypto.subtle.importKey("raw", bytes, "Ed25519", false, ["verify"]);
    return await crypto.subtle.verify("Ed25519", key, message.subarray(0, SIGNATURE), signed);
  } catch {
    return false; // The address is not a valid key.
  }
}
