import { useState } from "react";
import { ago, count } from "./format";
import {
  portal,
  type SavedTabs as Saved,
  type SavedWindow,
  type Snapshot,
} from "./portal";

/** Tabs that are open on the other devices, or were when they went offline. */
export function SavedTabs({ state }: { state: Snapshot }) {
  return (
    <section>
      <h2>Open windows on your other devices</h2>
      {state.savedTabs.length === 0 && (
        <p className="quiet">
          Windows appear here once Chrome on the other device has Portal's
          extension. You can open them even while that device is off.
        </p>
      )}
      {state.savedTabs.map((saved) => (
        <DeviceTabs
          key={saved.device}
          saved={saved}
          name={state.devices.find((d) => d.id === saved.device)?.name ?? ""}
        />
      ))}
      <label className="row">
        <input
          type="checkbox"
          checked={state.sharesTabs}
          onChange={(e) => portal.setSharesTabs(e.target.checked)}
        />
        <span>
          Save this device's tabs on my other devices
          {state.sharesTabs && state.storesTabsOnline && (
            <small className="quiet note">
              Includes an encrypted online copy that only they can read.
            </small>
          )}
        </span>
      </label>
    </section>
  );
}

function DeviceTabs({ saved, name }: { saved: Saved; name: string }) {
  const [error, setError] = useState<string | null>(null);
  const open = (window?: number, tab?: number) => {
    setError(null);
    portal
      .openSavedTabs(saved.device, window, tab)
      .catch((e) => setError(String(e)));
  };
  return (
    <div className="workspace">
      <div className="row spread">
        <h3>
          {name}
          <small className="quiet">Tabs changed {ago(saved.changed)}</small>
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
