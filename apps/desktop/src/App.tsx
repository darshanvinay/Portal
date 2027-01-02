import { useEffect, useState } from "react";
import { Chrome, Received } from "./Chrome";
import { Clipboard } from "./Clipboard";
import { Devices } from "./Devices";
import { Files } from "./Files";
import { Guide, useGuide } from "./Guide";
import { PairDevice } from "./PairDevice";
import { PairRequest } from "./PairRequest";
import { SavedTabs } from "./SavedTabs";
import { Settings } from "./Settings";
import { portal, type Snapshot } from "./portal";

export function App() {
  const [state, setState] = useState<Snapshot | null>(null);
  const [pairing, setPairing] = useState(false);
  const guide = useGuide(state);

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

  const hasDevices = state.devices.length > 0;
  return (
    <main>
      <header>
        <h1>Portal</h1>
        <span className="quiet">This device: {state.name}</span>
      </header>

      <PairRequest state={state} />
      {state.update && <Update version={state.update} />}
      {state.workspaces.map((w) => (
        <Received key={w.id} workspace={w} />
      ))}
      {guide.show && <Guide state={state} guide={guide} />}
      {pairing && hasDevices && (
        <section>
          <h2>Add a device</h2>
          <PairDevice state={state} onClose={() => setPairing(false)} />
        </section>
      )}

      {hasDevices && (
        <>
          {/* The guide shows the same while it is on this step. */}
          {!(guide.show && guide.step === "chrome") && <Chrome state={state} />}
          <SavedTabs state={state} onOpen={guide.opened} />
          <Files state={state} />
          <Clipboard state={state} />
          <Devices
            devices={state.devices}
            onAdd={pairing ? undefined : () => setPairing(true)}
          />
        </>
      )}
      <Settings state={state} />
    </main>
  );
}

function Update({ version }: { version: string }) {
  return (
    <section className="row spread">
      <p>Portal {version} is out.</p>
      <button className="primary" onClick={() => portal.openDownloads()}>
        Download
      </button>
    </section>
  );
}
