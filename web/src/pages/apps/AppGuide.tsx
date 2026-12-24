// Setup guide, check results and permission note of one app connection
// (PLAN §4.6 "设置引导与检查", "安全"; ui-rpc.md §8 `app_check`).
import type { ReactNode } from "react";
import { Banner } from "@cloudflare/kumo/components/banner";
import { Button, LinkButton } from "@cloudflare/kumo/components/button";
import { useApp } from "../../app/context";
import { Guide, type GuideStep } from "../../components/Guide";
import { formatTime, type BadgeVariant } from "../../core/format";
import { hasKey, t as translate } from "../../i18n";
import { appAuth, type AppAuth } from "../../core/config";
import type { App, AppCheck, AppCheckItem, AppType, CheckStatus, PlexPin } from "../../core/types";

/** One `app_check` of a saved connection, bound to that connection as it was then. */
export interface CheckState {
  seq: number;
  snapshot: string;
  running: boolean;
  result?: AppCheck;
  error?: string;
  time?: number;
}

/** A running or failed `plex_link`. */
export interface LinkState {
  seq: number;
  running: boolean;
  /** The code to enter at plex.tv, once the router has it. */
  pin?: PlexPin;
  error?: string;
  /** Stops waiting on the page; the router waits out the code. */
  cancel?: () => void;
}

/** Check items each step reports, in the order of the guide. */
function stepKeys(app: App, auth: AppAuth): Array<{ key: string; checks: string[] }> {
  switch (app.type) {
    case "qbittorrent":
      return [
        { key: "webui", checks: ["reach", "tls"] },
        { key: auth === "api_key" ? "apikey" : auth, checks: ["auth"] },
        { key: "random", checks: ["random_port"] },
        { key: "upnp", checks: ["upnp"] },
        { key: "port", checks: ["permission", "port"] },
      ];
    case "plex":
      return [
        { key: "server", checks: ["reach", "tls"] },
        { key: auth === "plex_tv" ? "link" : auth, checks: ["auth"] },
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
    if (item.status === "skip") return translate(lang, "check.auth.skipped");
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

/** The note for one sign-in method, else for the app, else for every app. */
export function permKey(type: AppType, auth: AppAuth, part: "can" | "who" | "revoke") {
  const own = [`apps.perm.${type}.${auth}.${part}`, `apps.perm.${type}.${part}`].find(hasKey);
  return (own ?? `apps.perm.${part}`) as "apps.perm.who";
}

export function PermissionNote({ type, auth }: { type: AppType; auth: AppAuth }) {
  const { t } = useApp();
  return (
    <Banner
      variant="default"
      title={t("apps.perm.title")}
      description={
        <span className="grid gap-0.5">
          <span>{t(permKey(type, auth, "can"))}</span>
          <span>{t(permKey(type, auth, "who"))}</span>
          <span>{t(permKey(type, auth, "revoke"))}</span>
        </span>
      }
    />
  );
}

export function AppGuide({
  app,
  auth,
  check,
  link,
  linked = false,
  onLink,
  onTrust,
  trusting,
}: {
  app: App;
  /** Sign-in method being edited; defaults to the saved one. */
  auth?: AppAuth;
  check?: CheckState;
  link?: LinkState;
  /** The saved Plex connection has a device key. */
  linked?: boolean;
  /** Starts `plex_link`; without it the guide has no link button. */
  onLink?: (anchor: HTMLElement) => void;
  /** Saves `spki` as the connection's fingerprint. */
  onTrust: (spki: string) => void;
  trusting: boolean;
}) {
  const { data, lang, savedSecrets, t } = useApp();
  const ip = data?.lan_ip || t("apps.routerIp");
  const method = auth ?? appAuth(app, savedSecrets);
  const items = check?.result?.items ?? [];
  const claimed = new Set<string>();

  const steps: GuideStep[] = stepKeys(app, method).map(({ key, checks }) => {
    const mine = items.filter((i) => checks.includes(i.key));
    for (const i of mine) claimed.add(i.key);
    // The last step is the plugin's own, the same for every app.
    const s = step(key === "port" ? "apps.guide.port" : `apps.guide.${app.type}.${key}`, key, mine);
    if (key !== "link" || !onLink) return s;
    const panel = <LinkPanel link={link} linked={linked} onLink={onLink} />;
    return { ...s, detail: s.detail ? <div className="grid gap-2">{panel}{s.detail}</div> : panel };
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
          ? t("check.port.ok", { port: check.result.port })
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

/** The plex.tv link of a Plex connection: start, code, result. */
export function LinkPanel({
  link,
  linked,
  onLink,
}: {
  link?: LinkState;
  linked: boolean;
  onLink: (anchor: HTMLElement) => void;
}) {
  const { t } = useApp();
  if (link?.running && link.pin) {
    return (
      <div className="grid gap-2 rounded-lg border border-kumo-line bg-kumo-recessed p-3">
        <span className="text-xs text-kumo-subtle">{t("apps.link.code")}</span>
        <code data-raw-value="true" className="font-mono text-2xl font-semibold tracking-[0.3em] text-kumo-strong">
          {link.pin.code}
        </code>
        <span className="text-sm text-kumo-subtle">
          {t("apps.link.codeDesc", { n: Math.max(1, Math.round(link.pin.expires_in / 60)) })}
        </span>
        <span className="flex flex-wrap items-center gap-2">
          <LinkButton href={link.pin.url} external variant="primary">
            {t("apps.link.open")}
          </LinkButton>
          <Button size="sm" variant="secondary" onClick={link.cancel}>
            {t("apps.link.stop")}
          </Button>
        </span>
      </div>
    );
  }
  return (
    <div className="grid gap-2">
      {link?.error && <Banner variant="error" size="sm" role="alert" title={link.error} />}
      {linked && !link?.running && <span className="text-sm text-kumo-subtle">{t("apps.link.linked")}</span>}
      <span>
        <Button
          size={linked ? "sm" : "base"}
          variant="secondary"
          loading={link?.running}
          disabled={link?.running}
          onClick={(ev) => onLink(ev.currentTarget)}
        >
          {link?.running ? t("apps.link.requesting") : linked ? t("apps.link.again") : t("apps.guide.plex.link")}
        </Button>
      </span>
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
