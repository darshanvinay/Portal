// Everything the window can ask the Rust side to do.
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

export type Device = {
  id: string;
  name: string;
  online: boolean;
  /** Unix seconds. */
  lastSeen: number | null;
};

export type Clip = { id: number; text: string; from: string | null };

export type Workspace = {
  id: number;
  from: string;
  status:
    | { kind: "new" | "waiting_for_chrome" | "opening" }
    | { kind: "failed"; error: string };
  tabs: number;
  windows: number;
  /** Names of the tab groups that have one. */
  groups: string[];
  titles: string[];
};

export type Snapshot = {
  /** Set if Portal could not start. */
  error: string | null;
  ready: boolean;
  name: string;
  devices: Device[];
  /** The name of a device waiting for approval. */
  pairRequest: string | null;
  paused: boolean;
  /** Set if clipboard sync is not working. */
  clipboardError: string | null;
  clips: Clip[];
  /** Whether the Chrome extension is connected. */
  chromeConnected: boolean;
  workspaces: Workspace[];
};

export const portal = {
  snapshot: () => invoke<Snapshot>("snapshot"),
  createLink: () => invoke<string>("create_link"),
  cancelLink: () => invoke<void>("cancel_link"),
  copy: (text: string) => invoke<void>("copy", { text }),
  pair: (link: string) => invoke<string>("pair", { link }),
  answerPairRequest: (approve: boolean) =>
    invoke<void>("answer_pair_request", { approve }),
  removeDevice: (id: string) => invoke<void>("remove_device", { id }),
  setPaused: (paused: boolean) => invoke<void>("set_paused", { paused }),
  clearHistory: () => invoke<void>("clear_history"),
  setUpChrome: () => invoke<void>("set_up_chrome"),
  openWorkspace: (id: number) => invoke<void>("open_workspace", { id }),
  dismissWorkspace: (id: number) => invoke<void>("dismiss_workspace", { id }),
  /** Calls `fn` whenever a new snapshot is worth fetching. */
  onChange: (fn: () => void) => listen("changed", fn),
};
