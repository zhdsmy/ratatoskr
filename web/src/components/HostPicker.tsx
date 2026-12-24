// The device a rule forwards to, as its LAN IPv4 address: pick it from the
// devices the router knows (`lan_hosts`), or type the address. The address
// field alone carries `label` as its accessible name, and it always works:
// without a list (an older backend has none) it is all there is.
import { useEffect, useId, type ReactNode } from "react";
import { ArrowsClockwiseIcon } from "@phosphor-icons/react/dist/csr/ArrowsClockwise";
import { Button } from "@cloudflare/kumo/components/button";
import { Input } from "@cloudflare/kumo/components/input";
import { Select } from "@cloudflare/kumo/components/select";
import { useApp, type AppContextValue } from "../app/context";
import { shared } from "../core/shared";
import type { LanHost } from "../core/types";
import { describedBy, Field } from "./Fields";

/** One list for every picker on the page. `hosts` is unset before the first answer, null when there is no list. */
const list = shared<{ hosts?: LanHost[] | null; loading: boolean }>({ loading: false });

async function read(call: AppContextValue["call"]) {
  const { hosts = null, loading } = list.get();
  if (loading) return;
  list.set({ ...list.get(), loading: true });
  try {
    list.set({ hosts: (await call<{ hosts: LanHost[] }>("lan_hosts")).hosts, loading: false });
  } catch {
    list.set({ hosts, loading: false });
  }
}

/** The name the router knows for the device at `ip`; empty without one. */
export const useDeviceName = (ip: string) => list.use().hosts?.find((h) => h.ip === ip)?.name ?? "";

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
  const { call, overlays, t } = useApp();
  const { hosts, loading } = list.use();
  const id = useId();
  useEffect(() => {
    if (!list.get().hosts) void read(call);
  }, [call]);
  const help = hosts?.length === 0 ? t("host.none") : description;
  const title = (h: LanHost) => `${h.name ? `${h.name} · ` : ""}${h.ip}${h.online ? "" : t("host.offline")}`;
  // An address typed by hand shows the name of its device too.
  const chosen = hosts?.find((h) => h.ip === value);
  return (
    <Field label={label} htmlFor={id} description={help} errors={errors}>
      {hosts !== null && (
        <div className="grid grid-cols-[minmax(0,1fr)_auto] gap-2">
          <Select<string>
            aria-label={t("host.pick")}
            placeholder={t(hosts ? "host.pick" : "host.loading")}
            items={(hosts ?? []).map((h) => ({ value: h.ip, label: <span data-raw-value="true">{title(h)}</span> }))}
            value={chosen ? value : null}
            renderValue={() => chosen && <span data-raw-value="true" className="block truncate">{title(chosen)}</span>}
            modal={false}
            container={overlays}
            disabled={!hosts?.length}
            className="w-full min-w-0"
            onValueChange={(ip) => {
              if (ip) onChange(ip);
            }}
          />
          <Button
            variant="secondary"
            shape="square"
            aria-label={t("host.refresh")}
            loading={loading}
            disabled={loading}
            onClick={() => void read(call)}
          >
            <ArrowsClockwiseIcon size={16} aria-hidden />
          </Button>
        </div>
      )}
      <Input
        id={id}
        className="w-full font-mono"
        value={value}
        placeholder={t("host.placeholder")}
        variant={errors && errors.length > 0 ? "error" : "default"}
        autoComplete="off"
        spellCheck={false}
        {...describedBy(id, help, errors)}
        onChange={(e) => onChange(e.target.value.trim())}
      />
    </Field>
  );
}
