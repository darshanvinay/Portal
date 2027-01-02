import { useEffect, useState } from "react";
import { portal, type Snapshot } from "./portal";

export function Settings({ state }: { state: Snapshot }) {
  const [atLogin, setAtLogin] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const refresh = () => portal.startsAtLogin().then(setAtLogin);
  useEffect(() => {
    refresh().catch((e) => setError(String(e)));
  }, []);
  const change = async (on: boolean) => {
    setError(null);
    try {
      await portal.setStartsAtLogin(on);
      await refresh();
    } catch (e) {
      setError(String(e));
    }
  };
  return (
    <section>
      <h2>Settings</h2>
      <label className="row">
        <input
          type="checkbox"
          checked={atLogin}
          onChange={(e) => change(e.target.checked)}
        />
        Start Portal when I log in
      </label>
      <label className="row">
        <input
          type="checkbox"
          checked={state.sharesTabs}
          onChange={(e) => portal.setSharesTabs(e.target.checked)}
        />
        Show this computer's tabs on my other computers
      </label>
      {state.sharesTabs && (
        <label className="row">
          <input
            type="checkbox"
            checked={state.storesTabsOnline === true}
            onChange={(e) => portal.setStoresOnline(e.target.checked)}
          />
          <span>
            Keep an encrypted copy of them online
            <small className="quiet note">
              So that they're up to date even if this computer is off.
            </small>
          </span>
        </label>
      )}
      {error && <p className="error">{error}</p>}
      <div className="row spread wrap">
        <small className="quiet">Portal {state.version}</small>
        <button
          className="plain"
          title="Opens a form on GitHub, and a log file you can attach"
          onClick={() => portal.reportProblem().catch((e) => setError(String(e)))}
        >
          Report a problem
        </button>
      </div>
    </section>
  );
}
