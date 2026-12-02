// Setup guide, check results and permission note of one app connection
// (PLAN §4.6 "设置引导与检查", "安全"; ui-rpc.md §8 `app_check`).
import type { ReactNode } from "react";
import { Banner } from "@cloudflare/kumo/components/banner";
import { Button } from "@cloudflare/kumo/components/button";
import { useApp } from "../../app/context";
import { Guide, type GuideStep } from "../../components/Guide";
import { formatTime, type BadgeVariant } from "../../core/format";
import { hasKey, t as translate } from "../../i18n";
import type { App, AppCheck, AppCheckItem, AppType, CheckStatus } from "../../core/types";

export interface CheckState {
  running: boolean;
  result?: AppCheck;
  error?: string;
  time?: number;
}

/** Check items each step reports, in the order of the guide. */
function stepKeys(app: App): Array<{ key: string; checks: string[] }> {
  switch (app.type) {
    case "qbittorrent":
      return [
        { key: "webui", checks: ["reach", "tls"] },
        { key: app.username ? "login" : "whitelist", checks: ["auth"] },
        { key: "random", checks: ["random_port"] },
        { key: "upnp", checks: ["upnp"] },
        { key: "port", checks: ["permission", "port"] },
      ];
    case "plex":
      return [
        { key: "server", checks: ["reach", "tls"] },
        { key: "network", checks: ["auth"] },
        { key: "manual", checks: ["manual_port"] },
        { key: "port", checks: ["permission", "port"] },
      ];
    case "downloadstation":
      return [
        { key: "account", checks: ["auth"] },
        { key: "password", checks: [] },
        { key: "admin", checks: ["permission"] },
        { key: "https", checks: ["reach", "tls"] },
        { key: "port", checks: ["port"] },
      ];
  }
}

const RANK: Record<CheckStatus, number> = { skip: 0, ok: 1, warn: 2, fail: 3 };
const VARIANT: Record<CheckStatus, BadgeVariant> = { ok: "success", warn: "warning", fail: "error", skip: "secondary" };

function worst(items: AppCheckItem[]): CheckStatus | null {
  if (items.length === 0) return null;
  return items.reduce((a, b) => (RANK[b.status] > RANK[a.status] ? b : a)).status;
}

/** `check.<key>.<code>` with its params; unknown codes show themselves. */
export function checkText(lang: "zh-CN" | "en", item: AppCheckItem): string {
  const key = `check.${item.key}.${item.code}`;
  if (!hasKey(key)) {
    if (item.status === "skip") return translate(lang, "appcheck.skipped");
    // A failure without its own code (`error`) carries the backend's message.
    if (typeof item.params.message === "string" && item.params.message) return item.params.message;
    return translate(lang, "appcheck.unknown", { key: item.key, code: item.code });
  }
  const text = translate(lang, key, item.params);
  // DSM login errors carry a Synology WebAPI code with its own hint.
  const hint = `dsm.${item.params.code ?? ""}`;
  if (item.key === "auth" && item.code === "dsm" && hasKey(hint)) {
    return `${text}${translate(lang, "punct.sentence")}${translate(lang, hint)}`;
  }
  return text;
}

export function PermissionNote({ type }: { type: AppType }) {
  const { t } = useApp();
  return (
    <Banner
      variant="default"
      title={t("apps.perm.title")}
      description={
        <span className="grid gap-0.5">
          <span>{t(`apps.perm.${type}.can`)}</span>
          <span>{t(`apps.perm.${type}.who`)}</span>
          <span>{t(`apps.perm.${type}.revoke`)}</span>
        </span>
      }
    />
  );
}

export function AppGuide({
  app,
  check,
  onTrust,
  trusting,
}: {
  app: App;
  check?: CheckState;
  /** Saves `spki` as the connection's fingerprint. */
  onTrust: (spki: string) => void;
  trusting: boolean;
}) {
  const { data, lang, t } = useApp();
  const ip = data?.lan_ip || t("apps.routerIp");
  const items = check?.result?.items ?? [];
  const claimed = new Set<string>();

  const steps: GuideStep[] = stepKeys(app).map(({ key, checks }) => {
    const mine = items.filter((i) => checks.includes(i.key));
    for (const i of mine) claimed.add(i.key);
    return step(`apps.guide.${app.type}.${key}`, key, mine);
  });
  const rest = items.filter((i) => !claimed.has(i.key));
  if (rest.length > 0) {
    steps.push({ key: "other", title: t("apps.guide.other"), ...result(rest) });
  }

  function step(base: string, key: string, mine: AppCheckItem[]): GuideStep {
    return {
      key,
      title: t(`${base}` as Parameters<typeof t>[0]),
      body: t(`${base}Desc` as Parameters<typeof t>[0], { ip }),
      ...result(mine),
    };
  }

  function result(mine: AppCheckItem[]): Pick<GuideStep, "badge" | "detail"> {
    const status = worst(mine);
    if (!status) return {};
    return {
      badge: { variant: VARIANT[status], label: t(`appcheck.status.${status}`) },
      detail: (
        <ul className="grid gap-1 text-xs">
          {mine.map((item) => (
            <li key={item.key} className="grid gap-1">
              <span className={item.status === "fail" ? "text-kumo-danger" : item.status === "warn" ? "text-kumo-warning" : "text-kumo-subtle"}>
                {t(`appcheck.key.${item.key}` as Parameters<typeof t>[0])}
                {t("punct.colon")}
                {checkText(lang, item)}
              </span>
              {item.key === "tls" && (item.code === "untrusted" || item.code === "pin_mismatch") && item.params.spki && (
                <Trust spki={String(item.params.spki)} onTrust={onTrust} trusting={trusting} />
              )}
            </li>
          ))}
        </ul>
      ),
    };
  }

  let summary: ReactNode = <p className="text-xs text-kumo-subtle">{t("apps.guide.hint")}</p>;
  if (check?.error) summary = <Banner variant="error" size="sm" role="alert" title={check.error} />;
  else if (check?.result) {
    summary = (
      <p className="text-xs text-kumo-subtle">
        {t("apps.check.at", { time: formatTime(check.time ?? 0) })}
        {" · "}
        {check.result.port !== null
          ? t("apps.check.port", { port: check.result.port })
          : t("apps.check.noPort")}
      </p>
    );
  }

  return (
    <div className="grid gap-4">
      <div className="grid gap-1">
        <h3 className="text-sm font-semibold text-kumo-strong">{t("apps.guide.title")}</h3>
        {summary}
      </div>
      {check?.result?.resumed && <Banner variant="default" size="sm" title={t("apps.check.resumed")} />}
      <Guide label={t("apps.guide.title")} steps={steps} />
    </div>
  );
}

function Trust({ spki, onTrust, trusting }: { spki: string; onTrust: (spki: string) => void; trusting: boolean }) {
  const { t } = useApp();
  return (
    <span className="grid gap-1.5 rounded-lg border border-kumo-line bg-kumo-recessed p-2">
      <span className="text-kumo-subtle">{t("apps.trust.desc")}</span>
      <code data-raw-value="true" className="font-mono break-all text-kumo-default">{spki}</code>
      <span>
        <Button size="sm" variant="secondary" loading={trusting} disabled={trusting} onClick={() => onTrust(spki)}>
          {t("apps.trust.button")}
        </Button>
      </span>
    </span>
  );
}
