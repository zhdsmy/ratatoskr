// A task on the router that takes a while: a spinner and what it is doing.
import { Loader } from "@cloudflare/kumo/components/loader";
import { useApp } from "../app/context";

export function Running({ label }: { label: string }) {
  const { t } = useApp();
  return (
    <div className="flex items-center gap-2 rounded-lg border border-kumo-line bg-kumo-recessed px-3 py-2 text-sm text-kumo-default">
      <Loader size="sm" aria-label={t("common.loadingAction")} />
      <span>{label}</span>
    </div>
  );
}
