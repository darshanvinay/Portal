import { useState } from "react";
import { ago } from "./format";
import { portal, type Device } from "./portal";

export function Devices(props: { devices: Device[]; onAdd?: () => void }) {
  return (
    <section>
      <div className="row spread">
        <h2>Devices</h2>
        {props.onAdd && <button onClick={props.onAdd}>Add device</button>}
      </div>
      <ul>
        {props.devices.map((d) => (
          <DeviceRow key={d.id} device={d} />
        ))}
      </ul>
    </section>
  );
}

function DeviceRow({ device }: { device: Device }) {
  const [confirming, setConfirming] = useState(false);
  if (confirming) {
    return (
      <li>
        <span className="grow">Stop trusting {device.name}?</span>
        <button
          className="danger"
          onClick={() => portal.removeDevice(device.id)}
        >
          Remove
        </button>
        <button onClick={() => setConfirming(false)}>Keep</button>
      </li>
    );
  }
  return (
    <li>
      <span className={device.online ? "dot online" : "dot"} />
      <span className="grow">
        {device.name}
        <small className="quiet">{status(device)}</small>
      </span>
      <button
        className="plain"
        onClick={() => setConfirming(true)}
        aria-label={`Remove ${device.name}`}
      >
        Remove
      </button>
    </li>
  );
}

function status({ online, lastSeen }: Device): string {
  if (online) return "Online";
  if (!lastSeen) return "Offline";
  return `Offline, last seen ${ago(lastSeen)}`;
}
