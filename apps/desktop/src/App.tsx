import { useEffect, useState } from "react";
import { Clipboard } from "./Clipboard";
import { Devices } from "./Devices";
import { Files } from "./Files";
import { PairDevice } from "./PairDevice";
import { SavedTabs } from "./SavedTabs";
import { Settings } from "./Settings";
import { Tabs } from "./Tabs";
import { portal, type Snapshot } from "./portal";

export function App() {
  const [state, setState] = useState<Snapshot | null>(null);
  const [pairing, setPairing] = useState(false);

  useEffect(() => {
    const refresh = () => portal.snapshot().then(setState);
    const stop = portal.onChange(refresh);
    // Fetch only once listening, so that no change is missed.
    stop.then(refresh);
    // Keeps "last seen 5 minutes ago" correct.
    const timer = setInterval(refresh, 60_000);
    return () => {
      stop.then((f) => f());
      clearInterval(timer);
    };
  }, []);

  if (!state) return null;
  if (state.error) {
    return (
      <main>
        <h1>Portal couldn't start</h1>
        <p className="error">{state.error}</p>
        <p className="quiet">Quit Portal and open it again to retry.</p>
      </main>
    );
  }
  if (!state.ready) return <main className="quiet">Starting…</main>;

  const showPairing = pairing || state.devices.length === 0;
  return (
    <main>
      <header>
        <h1>Portal</h1>
        <span className="quiet">This device: {state.name}</span>
      </header>

      {state.pairRequest && <PairRequest name={state.pairRequest} />}

      {state.devices.length > 0 && (
        <Devices
          devices={state.devices}
          onAdd={showPairing ? undefined : () => setPairing(true)}
        />
      )}
      {showPairing && (
        <PairDevice
          deviceCount={state.devices.length}
          onClose={
            state.devices.length > 0 ? () => setPairing(false) : undefined
          }
        />
      )}
      {state.devices.length > 0 && <Files state={state} />}
      {(state.devices.length > 0 || state.workspaces.length > 0) && (
        <Tabs state={state} />
      )}
      {state.devices.length > 0 && <SavedTabs state={state} />}
      {state.devices.length > 0 && <Clipboard state={state} />}
      <Settings />
    </main>
  );
}

function PairRequest({ name }: { name: string }) {
  return (
    <section className="request" role="alertdialog" aria-label="Pairing request">
      <h2>Pair with “{name}”?</h2>
      <p>
        It will receive the text you copy. Allow it only if you just used your
        pairing link on that device.
      </p>
      <div className="row">
        <button
          className="primary"
          onClick={() => portal.answerPairRequest(true)}
        >
          Allow
        </button>
        <button onClick={() => portal.answerPairRequest(false)}>Decline</button>
      </div>
    </section>
  );
}
