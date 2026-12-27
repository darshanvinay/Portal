import { useState } from "react";
import { count, size } from "./format";
import { portal, type Snapshot, type Transfer } from "./portal";

export function Files({ state }: { state: Snapshot }) {
  const finished = state.transfers.some((t) => !isRunning(t));
  return (
    <section className={state.dragging ? "dragging" : undefined}>
      <div className="row spread">
        <h2>Files</h2>
        {finished && (
          <button className="plain" onClick={() => portal.clearTransfers()}>
            Clear finished
          </button>
        )}
      </div>
      {state.dragging ? (
        <p>Drop to send.</p>
      ) : state.chosen.length > 0 ? (
        <ChooseDevice state={state} />
      ) : (
        <div className="row spread">
          <p className="quiet">Drop files or folders on this window.</p>
          <button onClick={() => portal.chooseFiles()}>Choose files</button>
        </div>
      )}
      {state.transfers.length > 0 && (
        <ul>
          {state.transfers.map((t) => (
            <TransferRow key={t.id} transfer={t} />
          ))}
        </ul>
      )}
    </section>
  );
}

function ChooseDevice({ state }: { state: Snapshot }) {
  const online = state.devices.filter((d) => d.online);
  const [first, ...rest] = state.chosen;
  return (
    <div className="step">
      <p className="titles">
        {online.length > 0
          ? `Send ${title(first, 1 + rest.length)} to:`
          : `No device is online. Open Portal on the other one to send ${title(first, 1 + rest.length)}.`}
      </p>
      <div className="row wrap">
        {online.map((d) => (
          <button
            key={d.id}
            className="primary"
            onClick={() => portal.sendChosen(d.id)}
          >
            {d.name}
          </button>
        ))}
        <button onClick={() => portal.sendChosen(null)}>Cancel</button>
      </div>
    </div>
  );
}

function TransferRow({ transfer: t }: { transfer: Transfer }) {
  const [error, setError] = useState<string | null>(null);
  const show = () => {
    setError(null);
    portal.showTransfer(t.id).catch((e) => setError(String(e)));
  };
  return (
    <li>
      <div className="grow">
        <span className="name">{title(t.name, t.items)}</span>
        <small className={t.state === "failed" ? "error" : "quiet"}>
          {status(t)}
        </small>
        {t.sending && t.skipped > 0 && (
          <small className="quiet">
            Left out {count(t.skipped, "shortcut or link", "shortcuts or links")}
          </small>
        )}
        {error && <small className="error">{error}</small>}
        {t.state === "moving" && (
          <progress max={t.total} value={t.done} aria-label={t.name} />
        )}
      </div>
      {isRunning(t) && (
        <button onClick={() => portal.cancelTransfer(t.id)}>Cancel</button>
      )}
      {t.state === "done" && !t.sending && <button onClick={show}>Show</button>}
    </li>
  );
}

const isRunning = (t: Transfer) =>
  t.state === "starting" || t.state === "moving";

const title = (first: string, items: number) =>
  items > 1 ? `${first} and ${items - 1} more` : first;

function status(t: Transfer): string {
  const way = t.sending ? `to ${t.peer}` : `from ${t.peer}`;
  switch (t.state) {
    case "starting":
      return t.sending ? `Waiting for ${t.peer}` : `Starting, ${way}`;
    case "moving":
      return `${size(t.done)} of ${size(t.total)} ${way}`;
    case "done":
      return t.sending
        ? `Sent ${size(t.total)} ${way}`
        : `Saved in Downloads, ${size(t.total)} ${way}`;
    case "cancelled":
      return `Cancelled, ${way}`;
    case "failed":
      return `${t.sending ? "Not sent" : "Not received"}, ${way}. ${t.error}.`;
  }
}
