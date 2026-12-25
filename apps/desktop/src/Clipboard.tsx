import { useState } from "react";
import { portal, type Clip, type Snapshot } from "./portal";

export function Clipboard({ state }: { state: Snapshot }) {
  return (
    <section>
      <div className="row spread">
        <h2>Clipboard</h2>
        <label className="row">
          <input
            type="checkbox"
            role="switch"
            checked={!state.paused}
            onChange={(e) => portal.setPaused(!e.target.checked)}
          />
          Sync
        </label>
      </div>
      {state.clipboardError && <p className="error">{state.clipboardError}</p>}
      {state.paused ? (
        <p className="quiet">Paused. Nothing you copy leaves this device.</p>
      ) : state.clips.length === 0 ? (
        <p className="quiet">
          Copy some text on one device, then paste it on another.
        </p>
      ) : null}
      {state.clips.length > 0 && (
        <>
          <ul>
            {state.clips.map((clip) => (
              <ClipRow key={clip.id} clip={clip} />
            ))}
          </ul>
          <div className="row spread">
            <small className="quiet">Forgotten when you quit Portal</small>
            <button className="plain" onClick={portal.clearHistory}>
              Clear
            </button>
          </div>
        </>
      )}
    </section>
  );
}

function ClipRow({ clip }: { clip: Clip }) {
  const [copied, setCopied] = useState(false);
  const copy = async () => {
    await portal.copy(clip.text);
    setCopied(true);
    setTimeout(() => setCopied(false), 1500);
  };
  return (
    <li>
      <button className="clip" onClick={copy} title="Copy again">
        <span className="text">{clip.text.trim().slice(0, 200)}</span>
        <small className="quiet">
          {copied ? "Copied" : clip.from ? `From ${clip.from}` : "Copied here"}
        </small>
      </button>
    </li>
  );
}
