import { useEffect, useState } from "react";
import { portal } from "./portal";

export function Settings() {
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
      <label className="row">
        <input
          type="checkbox"
          checked={atLogin}
          onChange={(e) => change(e.target.checked)}
        />
        Start Portal when I log in
      </label>
      {error && <p className="error">{error}</p>}
    </section>
  );
}
