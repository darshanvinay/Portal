import { useEffect, useRef, useState, type FormEvent } from "react";
import { portal } from "./portal";

export function PairDevice(props: {
  deviceCount: number;
  onClose?: () => void;
}) {
  const [link, setLink] = useState<string | null>(null);
  const [copied, setCopied] = useState(false);
  const [entered, setEntered] = useState("");
  const [busy, setBusy] = useState<"creating" | "pairing" | null>(null);
  const [error, setError] = useState<string | null>(null);

  // Close once a device has been added, whichever side started it.
  const countAtOpen = useRef(props.deviceCount);
  const { onClose, deviceCount } = props;
  useEffect(() => {
    if (deviceCount > countAtOpen.current) onClose?.();
  }, [deviceCount, onClose]);

  async function attempt(kind: "creating" | "pairing", task: () => Promise<void>) {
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

  const pair = (event: FormEvent) => {
    event.preventDefault();
    attempt("pairing", async () => {
      await portal.pair(entered);
      setEntered("");
    });
  };

  const close = () => {
    portal.cancelLink();
    onClose?.();
  };

  return (
    <section>
      <div className="row spread">
        <h2>Pair a device</h2>
        {onClose && <button onClick={close}>Cancel</button>}
      </div>

      <div className="step">
        <h3>On this device</h3>
        {link ? (
          <>
            <p>
              Send this link to your other device, for example in a message to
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
          <button
            className="primary"
            onClick={create}
            disabled={busy !== null}
          >
            {busy === "creating" ? "Creating…" : "Create pairing link"}
          </button>
        )}
      </div>

      <form className="step" onSubmit={pair}>
        <h3>Have a link from your other device?</h3>
        <div className="row">
          <input
            value={entered}
            onChange={(e) => setEntered(e.target.value)}
            placeholder="portal://pair/…"
            aria-label="Link from your other device"
          />
          <button disabled={!entered.trim() || busy !== null}>Pair</button>
        </div>
        {busy === "pairing" && (
          <p className="quiet">Connecting. Choose Allow on your other device.</p>
        )}
      </form>

      {error && <p className="error">{error}</p>}
    </section>
  );
}
