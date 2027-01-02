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

export type SavedWindow = {
  /** Names of the tab groups that have one. */
  groups: string[];
  tabs: { url: string; title: string }[];
};

/** The tabs that were last open on another device. */
export type SavedTabs = {
  device: string;
  /** Unix seconds. */
  changed: number;
  windows: SavedWindow[];
};

export type Transfer = {
  id: number;
  sending: boolean;
  peer: string;
  /** The first file or folder. */
  name: string;
  items: number;
  /** In bytes. */
  total: number;
  done: number;
  /** Links and special files, which can't be sent. */
  skipped: number;
  state: "starting" | "moving" | "done" | "cancelled" | "failed";
  error: string | null;
};

export type Snapshot = {
  /** Set if Portal could not start. */
  error: string | null;
  ready: boolean;
  name: string;
  devices: Device[];
  /** A device waiting for approval, with a code to compare if it is nearby. */
  pairRequest: { name: string; code: string | null } | null;
  /** Devices on this network whose pairing screen is open too. */
  nearby: { id: string; name: string }[];
  /** A newer version that can be downloaded. */
  update: string | null;
  version: string;
  paused: boolean;
  /** Set if clipboard sync is not working. */
  clipboardError: string | null;
  clips: Clip[];
  /** Whether the Chrome extension is connected. */
  chromeConnected: boolean;
  /** Whether the extension still has to be updated to this version of Portal. */
  chromeOutdated: boolean;
  workspaces: Workspace[];
  /** Whether the other devices keep a copy of this device's open tabs. */
  sharesTabs: boolean;
  /** Whether an encrypted copy is kept online, or null before the user decides. */
  storesTabsOnline: boolean | null;
  savedTabs: SavedTabs[];
  /** Whether files are being held over the window. */
  dragging: boolean;
  /** Names of files that wait for the user to pick a device. */
  chosen: string[];
  /** Newest first. */
  transfers: Transfer[];
};

export const portal = {
  snapshot: () => invoke<Snapshot>("snapshot"),
  createLink: () => invoke<string>("create_link"),
  createCode: () => invoke<string>("create_code"),
  cancelLink: () => invoke<void>("cancel_link"),
  copy: (text: string) => invoke<void>("copy", { text }),
  /** Accepts a code or a link. */
  pair: (text: string) => invoke<string>("pair", { text }),
  /** Makes this device visible to others nearby, and looks for them. */
  startNearby: () => invoke<void>("start_nearby"),
  stopNearby: () => invoke<void>("stop_nearby"),
  pairNearby: (id: string) => invoke<string>("pair_nearby", { id }),
  answerPairRequest: (approve: boolean) =>
    invoke<void>("answer_pair_request", { approve }),
  removeDevice: (id: string) => invoke<void>("remove_device", { id }),
  setPaused: (paused: boolean) => invoke<void>("set_paused", { paused }),
  clearHistory: () => invoke<void>("clear_history"),
  setUpChrome: () => invoke<void>("set_up_chrome"),
  openWorkspace: (id: number) => invoke<void>("open_workspace", { id }),
  dismissWorkspace: (id: number) => invoke<void>("dismiss_workspace", { id }),
  setSharesTabs: (share: boolean) =>
    invoke<void>("set_shares_tabs", { share }),
  setStoresOnline: (store: boolean) =>
    invoke<void>("set_stores_online", { store }),
  openDownloads: () => invoke<void>("open_downloads"),
  reportProblem: () => invoke<void>("report_problem"),
  /** Opens everything, or only one window, or only one tab of that window. */
  openSavedTabs: (device: string, window?: number, tab?: number) =>
    invoke<void>("open_saved_tabs", { device, window, tab }),
  chooseFiles: () => invoke<void>("choose_files"),
  /** Sends the chosen files, or forgets them if there is no device. */
  sendChosen: (device: string | null) =>
    invoke<void>("send_chosen", { device }),
  cancelTransfer: (id: number) => invoke<void>("cancel_transfer", { id }),
  showTransfer: (id: number) => invoke<void>("show_transfer", { id }),
  clearTransfers: () => invoke<void>("clear_transfers"),
  startsAtLogin: () => invoke<boolean>("starts_at_login"),
  setStartsAtLogin: (on: boolean) =>
    invoke<void>("set_starts_at_login", { on }),
  /** Calls `fn` whenever a new snapshot is worth fetching. */
  onChange: (fn: () => void) => listen("changed", fn),
};
