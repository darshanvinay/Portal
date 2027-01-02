import { useEffect, useState } from "react";
import { ConnectChrome } from "./Chrome";
import { PairDevice } from "./PairDevice";
import type { Snapshot } from "./portal";

type Step = "pair" | "chrome" | "open" | "done";

type State = {
  show: boolean;
  step: Step;
  /** Call when the user opens tabs from another device. */
  opened: () => void;
  hide: () => void;
};

const FINISHED = "guideFinished";

/** Follows the first steps of a new user, until the last one is done. */
export function useGuide(state: Snapshot | null): State {
  const [finished, setFinished] = useState(
    () => localStorage.getItem(FINISHED) !== null,
  );
  const finish = () => {
    localStorage.setItem(FINISHED, "1");
    setFinished(true);
  };
  // Chrome can be closed for a while, which doesn't undo the step.
  const [chromeSeen, setChromeSeen] = useState(false);
  const connected = state?.chromeConnected ?? false;
  useEffect(() => {
    if (connected) setChromeSeen(true);
  }, [connected]);

  const paired = (state?.devices.length ?? 0) > 0;
  const step = !paired ? "pair" : !chromeSeen ? "chrome" : "open";
  return {
    show: !paired || !finished,
    step: finished && paired ? "done" : step,
    opened: finish,
    hide: finish,
  };
}

export function Guide({ state, guide }: { state: Snapshot; guide: State }) {
  const { step } = guide;
  return (
    <section>
      <div className="row spread">
        <h2>Get started</h2>
        {step !== "pair" && (
          <button className="plain" onClick={guide.hide}>
            Hide
          </button>
        )}
      </div>
      <ol className="steps">
        <li className={step === "pair" ? "now" : "done"}>
          <h3>Pair your other computer</h3>
          {step === "pair" && <PairDevice state={state} />}
        </li>
        <li className={step === "chrome" ? "now" : step === "open" ? "done" : ""}>
          <h3>Add Portal to your browser, on both computers</h3>
          {step === "chrome" && <ConnectChrome />}
        </li>
        <li className={step === "open" ? "now" : ""}>
          <h3>Open a window from your other computer</h3>
          {step === "open" && (
            <p className="quiet">
              {state.savedTabs.length > 0
                ? "Choose Open window below, or click the Portal icon in your browser's toolbar."
                : "Its windows show up below once its browser has Portal too."}
            </p>
          )}
        </li>
      </ol>
    </section>
  );
}
