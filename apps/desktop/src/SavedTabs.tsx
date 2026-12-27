import { useState } from "react";
import { ago, count } from "./format";
import { portal, type SavedTabs as Saved, type Snapshot } from "./portal";

/** Tabs that are open on the other devices, or were when they went offline. */
export function SavedTabs({ state }: { state: Snapshot }) {
  return (
    <section>
      <h2>Tabs on your other devices</h2>
      {state.savedTabs.length === 0 && (
        <p className="quiet">
          Tabs appear here once Chrome on the other device has Portal's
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
        Save this device's tabs on my other devices
      </label>
    </section>
  );
}

function DeviceTabs({ saved, name }: { saved: Saved; name: string }) {
  const [error, setError] = useState<string | null>(null);
  const open = (url: string | null) => {
    setError(null);
    portal
      .openSavedTabs(saved.device, url)
      .catch((e) => setError(String(e)));
  };
  const total = saved.windows.reduce((n, tabs) => n + tabs.length, 0);
  return (
    <details>
      <summary>
        <span className="grow">
          {name}
          <small className="quiet">
            {count(total, "tab")}, changed {ago(saved.changed)}
          </small>
        </span>
      </summary>
      <button onClick={() => open(null)}>
        {total === 1 ? "Open it" : `Open all ${total}`}
      </button>
      {error && <p className="error">{error}</p>}
      <div className="saved">
        {saved.windows.map((tabs, i) => (
          <div key={i}>
            {saved.windows.length > 1 && <h3>Window {i + 1}</h3>}
            <ul>
              {tabs.map((tab, j) => (
                <li key={j}>
                  <button
                    className="clip"
                    title={tab.url}
                    onClick={() => open(tab.url)}
                  >
                    <span className="text">{tab.title || tab.url}</span>
                  </button>
                </li>
              ))}
            </ul>
          </div>
        ))}
      </div>
    </details>
  );
}
