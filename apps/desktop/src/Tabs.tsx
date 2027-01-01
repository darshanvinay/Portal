import { useState } from "react";
import { count } from "./format";
import { portal, type Snapshot, type Workspace } from "./portal";

export function Tabs({ state }: { state: Snapshot }) {
  return (
    <section>
      <h2>Chrome tabs</h2>
      {state.workspaces.map((w) => (
        <Received key={w.id} workspace={w} />
      ))}
      {state.chromeOutdated && (
        <p>
          Portal's extension in Chrome is out of date. If this stays here, type{" "}
          <b>chrome://extensions</b> in Chrome's address bar, press Enter, and
          click the round arrow on Portal. If that doesn't help, click Remove
          there, then add it again here.
        </p>
      )}
      {state.chromeConnected ? (
        state.workspaces.length === 0 && (
          <p className="quiet">
            To send a tab or a window, click the Portal icon in Chrome's
            toolbar.
          </p>
        )
      ) : (
        <ConnectChrome />
      )}
    </section>
  );
}

function Received({ workspace: w }: { workspace: Workspace }) {
  const [error, setError] = useState<string | null>(null);
  const open = async () => {
    setError(null);
    try {
      await portal.openWorkspace(w.id);
    } catch (e) {
      setError(String(e));
    }
  };
  const { kind } = w.status;
  const busy = kind === "opening" || kind === "waiting_for_chrome";
  const shown = w.titles.slice(0, 3).join(", ");
  const more = w.titles.length - 3;
  return (
    <div className="workspace">
      <h3>
        {count(w.tabs, "tab")}
        {w.windows > 1 && ` in ${w.windows} windows`} from {w.from}
      </h3>
      {w.groups.length > 0 && <p>Groups: {w.groups.join(", ")}</p>}
      <p className="titles">
        {shown}
        {more > 0 && ` and ${more} more`}
      </p>
      {w.status.kind === "failed" && <p className="error">{w.status.error}</p>}
      {error && <p className="error">{error}</p>}
      <div className="row">
        <button className="primary" onClick={open} disabled={busy}>
          {kind === "opening"
            ? "Opening…"
            : kind === "waiting_for_chrome"
              ? "Waiting for Chrome…"
              : kind === "failed"
                ? "Open again"
                : "Open in Chrome"}
        </button>
        <button onClick={() => portal.dismissWorkspace(w.id)}>Dismiss</button>
      </div>
    </div>
  );
}

function ConnectChrome() {
  const [steps, setSteps] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const start = async () => {
    setError(null);
    try {
      await portal.setUpChrome();
      setSteps(true);
    } catch (e) {
      setError(String(e));
    }
  };
  return (
    <div className="step">
      {steps ? (
        <>
          <p>A folder named “Portal for Chrome” is now showing.</p>
          <ol>
            <li>
              In Chrome, type <b>chrome://extensions</b> in the address bar and
              press Enter.
            </li>
            <li>
              Turn on <b>Developer mode</b> in the top right corner.
            </li>
            <li>Drag the “Portal for Chrome” folder onto that page.</li>
          </ol>
          <button className="plain" onClick={start}>
            Show the folder again
          </button>
        </>
      ) : (
        <>
          <p className="quiet">
            Chrome isn't connected. If you've already added Portal to Chrome,
            open Chrome and wait up to 30 seconds.
          </p>
          <button onClick={start}>Add Portal to Chrome</button>
        </>
      )}
      {error && <p className="error">{error}</p>}
    </div>
  );
}
