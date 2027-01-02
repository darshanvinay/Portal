import { useEffect, useState } from "react";
import { portal, type Snapshot } from "./portal";

/** Asks the user to trust a device, and says what that means. */
export function PairRequest({ state }: { state: Snapshot }) {
  // The other user may still have to answer after this one has.
  const [waitingFor, setWaitingFor] = useState<string | null>(null);
  const request = state.pairRequest;
  const deviceCount = state.devices.length;
  useEffect(() => setWaitingFor(null), [deviceCount, request?.code]);
  useEffect(() => {
    if (!waitingFor) return;
    const timer = setTimeout(() => setWaitingFor(null), 30_000);
    return () => clearTimeout(timer);
  }, [waitingFor]);

  if (!request) {
    return waitingFor ? (
      <section className="request">
        <p>Now choose “Yes, pair” on {waitingFor} too.</p>
      </section>
    ) : null;
  }
  const answer = (approve: boolean) => {
    portal.answerPairRequest(approve);
    if (approve && request.code) setWaitingFor(request.name);
  };
  return (
    <section className="request" role="alertdialog" aria-label="Pairing request">
      <h2>
        {request.code
          ? `Does “${request.name}” show this code?`
          : `Pair with “${request.name}”?`}
      </h2>
      {request.code ? (
        <p className="code">{request.code}</p>
      ) : (
        <p>Only if you just used your code or link on that computer.</p>
      )}
      <div>
        <p>Once paired, each of the two computers:</p>
        <ul className="bullets">
          <li>gets the text you copy on the other</li>
          <li>sees the pages that are open in the other's browser</li>
          <li>can send files to the other's Downloads folder</li>
        </ul>
      </div>
      <div className="row wrap">
        <button className="primary" onClick={() => answer(true)}>
          Yes, pair
        </button>
        <button onClick={() => answer(false)}>No</button>
      </div>
    </section>
  );
}
