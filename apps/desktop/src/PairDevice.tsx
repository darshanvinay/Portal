import { useEffect, useRef, useState, type FormEvent } from "react";
import { portal, type Snapshot } from "./portal";

export function PairDevice(props: { state: Snapshot; onClose?: () => void }) {
  const [link, setLink] = useState<string | null>(null);
  const [copied, setCopied] = useState(false);
  const [entered, setEntered] = useState("");
  const [busy, setBusy] = useState<"creating" | "link" | "nearby" | null>(null);
  const [error, setError] = useState<string | null>(null);

  // Close once a device has been added, whichever side started it.
  const deviceCount = props.state.devices.length;
  const countAtOpen = useRef(deviceCount);
  const { onClose } = props;
  useEffect(() => {
    if (deviceCount > countAtOpen.current) onClose?.();
  }, [deviceCount, onClose]);

  // Closing the window stops the search, and using it again resumes it.
  useEffect(() => {
    const look = () => void portal.startNearby().catch(() => {});
    look();
    window.addEventListener("focus", look);
    return () => {
      window.removeEventListener("focus", look);
      void portal.stopNearby().catch(() => {});
    };
  }, []);

  async function attempt(
    kind: "creating" | "link" | "nearby",
    task: () => Promise<void>,
  ) {
    setBusy(kind);
    setError(null);
    try {
      await task();
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(null);
    }
  }

  const create = () =>
    attempt("creating", async () => {
      setCopied(false);
      setLink(await portal.createLink());
    });

  const copy = () =>
    attempt("creating", async () => {
      await portal.copy(link!);
      setCopied(true);
    });

  const pairByLink = (event: FormEvent) => {
    event.preventDefault();
    attempt("link", async () => {
      await portal.pair(entered);
      setEntered("");
    });
  };

  const close = () => {
    portal.cancelLink();
    onClose?.();
  };

  const { nearby } = props.state;
  return (
    <div className="step">
      <p>
        On your other computer, open Portal
        {deviceCount > 0 ? " and choose Add device" : ""}. Both have to be on the
        same Wi-Fi or network.
      </p>
      {nearby.length > 0 ? (
        <ul>
          {nearby.map((d) => (
            <li key={d.id}>
              <span className="grow name">{d.name}</span>
              <button
                className="primary"
                disabled={busy !== null}
                onClick={() =>
                  attempt("nearby", async () => {
                    await portal.pairNearby(d.id);
                  })
                }
              >
                Pair
              </button>
            </li>
          ))}
        </ul>
      ) : (
        <p className="quiet" role="status">
          Looking for your other computer…
        </p>
      )}
      {error && <p className="error">{error}</p>}

      <details>
        <summary>Can't see it? Use a link instead</summary>
        <div className="step">
          <p className="quiet">This works on any network.</p>
          {link ? (
            <>
              <p>
                Send this link to your other computer, for example in an email to
                yourself. It works once, for 10 minutes.
              </p>
              <div className="row">
                <input readOnly value={link} aria-label="Pairing link" />
                <button className="primary" onClick={copy}>
                  {copied ? "Copied" : "Copy link"}
                </button>
              </div>
              <button className="plain" onClick={create} disabled={busy !== null}>
                Create a new link
              </button>
            </>
          ) : (
            <button onClick={create} disabled={busy !== null}>
              {busy === "creating" ? "Creating…" : "Create pairing link"}
            </button>
          )}
        </div>
        <form className="step" onSubmit={pairByLink}>
          <h3>Have a link from your other computer?</h3>
          <div className="row">
            <input
              value={entered}
              onChange={(e) => setEntered(e.target.value)}
              placeholder="portal://pair/…"
              aria-label="Link from your other computer"
            />
            <button disabled={!entered.trim() || busy !== null}>Pair</button>
          </div>
          {busy === "link" && (
            <p className="quiet">
              Connecting. Choose “Yes, pair” on your other computer.
            </p>
          )}
        </form>
      </details>
      {onClose && <button onClick={close}>Cancel</button>}
    </div>
  );
}
