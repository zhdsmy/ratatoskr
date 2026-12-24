// The device a rule forwards to, as its LAN IPv4 address. This is the
// contract and a plain text field; the device list (`lan_hosts`) comes next.
// The address field keeps `label` as its accessible name, and typing an
// address by hand always works.
import type { ReactNode } from "react";
import { TextField } from "./Fields";

export function HostPicker({
  label,
  value,
  errors,
  description,
  onChange,
}: {
  label: string;
  /** IPv4 address of the device; empty while none is chosen. */
  value: string;
  errors?: string[];
  description?: ReactNode;
  onChange: (ip: string) => void;
}) {
  return (
    <TextField
      label={label}
      value={value}
      errors={errors}
      mono
      placeholder="192.168.77.10"
      description={description}
      onChange={(ip) => onChange(ip.trim())}
    />
  );
}
