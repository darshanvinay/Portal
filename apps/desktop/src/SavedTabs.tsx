import { useState } from "react";
import { ago, count } from "./format";
import {
  portal,
  type Device,
  type SavedTabs as Saved,
  type SavedWindow,
  type Snapshot,
} from "./portal";

/** Tabs that are open on the other devices, or were when they went offline. */
export function SavedTabs(props: {
  state: Snapshot;
  /** Called when the user opens tabs from here. */
  onOpen: () => void;
}) {
  const { state } = props;
  return (
    <section>
      <h2>Windows on your other computers</h2>
      {state.savedTabs.length === 0 && (
        <p className="quiet">
          Windows appear here once the browser on your other computer has
          Portal's extension.
        </p>
      )}
      {state.savedTabs.map((saved) => (
        <DeviceTabs
          key={saved.device}
          saved={saved}
          device={state.devices.find((d) => d.id === saved.device)}
          onOpen={props.onOpen}
        />
      ))}
      {state.sharesTabs && state.storesTabsOnline === null && <AskOnline />}
    </section>
  );
}

function AskOnline() {
  return (
    <div className="workspace ask">
      <h3>Always get the latest tabs, even if this computer is off?</h3>
      <p className="quiet">
        Portal can keep a copy of this computer's open tabs online. It is
        encrypted, so only your paired computers can read it. Without it, they
        see the tabs from the last time both were on.
      </p>
      <div className="row wrap">
        <button className="primary" onClick={() => portal.setStoresOnline(true)}>
          Keep a copy online
        </button>
        <button onClick={() => portal.setStoresOnline(false)}>No thanks</button>
      </div>
    </div>
  );
}

function DeviceTabs(props: {
  saved: Saved;
  device?: Device;
  onOpen: () => void;
}) {
  const { saved, device } = props;
  const [error, setError] = useState<string | null>(null);
  const open = (window?: number, tab?: number) => {
    setError(null);
    portal
      .openSavedTabs(saved.device, window, tab)
      .then(props.onOpen)
      .catch((e) => setError(String(e)));
  };
  return (
    <div className="workspace">
      <div className="row spread wrap">
        <h3>
          {device?.name}
          <small className="quiet">
            {device?.online ? "Online" : "Offline"}, tabs from{" "}
            {ago(saved.changed)}
          </small>
        </h3>
        {saved.windows.length > 1 && (
          <button onClick={() => open()}>
            Open all {saved.windows.length} windows
          </button>
        )}
      </div>
      {error && <p className="error">{error}</p>}
      <ul>
        {saved.windows.map((window, i) => (
          <li key={i}>
            <WindowTabs window={window} open={(tab) => open(i, tab)} />
          </li>
        ))}
      </ul>
    </div>
  );
}

function WindowTabs(props: {
  window: SavedWindow;
  /** Opens one tab, or the whole window. */
  open: (tab?: number) => void;
}) {
  const { tabs, groups } = props.window;
  const names = groups.length > 0 ? groups : tabs.map((t) => t.title || t.url);
  return (
    <div className="window">
      <details>
        <summary>
          <span className="text">{names.join(", ")}</span>
          <small className="quiet">{count(tabs.length, "tab")}</small>
        </summary>
        <ul className="saved">
          {tabs.map((tab, i) => (
            <li key={i}>
              <button
                className="clip"
                title={tab.url}
                onClick={() => props.open(i)}
              >
                <span className="text">{tab.title || tab.url}</span>
              </button>
            </li>
          ))}
        </ul>
      </details>
      <button className="primary" onClick={() => props.open()}>
        Open window
      </button>
    </div>
  );
}
