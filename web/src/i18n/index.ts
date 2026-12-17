// Adapted from bifrost (MIT): web/src/i18n/index.ts.
import type { KumoTranslationsPartial } from "@cloudflare/kumo/utils";
import type { UiLang } from "../core/types.ts";
import { en } from "./en.ts";
import { zhCN, type MessageKey } from "./zh-CN.ts";

export type { MessageKey };

const catalogs: Record<UiLang, Record<MessageKey, string>> = {
  "zh-CN": zhCN,
  en,
};

export function t(lang: UiLang, key: MessageKey, vars?: Record<string, string | number>): string {
  const template = catalogs[lang][key];
  if (!vars) return template;
  return template.replace(/\{([A-Za-z0-9_]+)\}/g, (match, name: string) =>
    Object.prototype.hasOwnProperty.call(vars, name) ? String(vars[name]) : match,
  );
}

export function hasKey(key: string): key is MessageKey {
  return Object.prototype.hasOwnProperty.call(zhCN, key);
}

/** A page-side error code (`err.*`); unknown codes show the code itself. */
export function translateError(lang: UiLang, code: string, detail?: string): string {
  if (code === "http_error" && detail) return t(lang, "err.http_error", { detail });
  const key = `err.${code}`;
  if (hasKey(key)) return t(lang, key);
  // A backend code without its own text carries a Chinese explanation.
  if (detail) return detail;
  return t(lang, "err.unknown", { code });
}

/** A validation issue code (ui-rpc.md §5). */
export function translateIssue(lang: UiLang, code: string): string {
  const key = `issue.${code}`;
  if (hasKey(key)) return t(lang, key);
  return t(lang, "issue.unknown", { code });
}

/** A key with a known prefix, or the raw value when the catalog lacks it. */
export function translateOr(lang: UiLang, prefix: string, value: string): string {
  const key = `${prefix}.${value}`;
  return hasKey(key) ? t(lang, key) : value;
}

export function getKumoTranslations(lang: UiLang): KumoTranslationsPartial {
  return {
    label: {
      optional: t(lang, "common.optional"),
      tooltip: t(lang, "common.moreInfo"),
    },
    layerDialog: {
      close: t(lang, "common.close"),
      cancel: t(lang, "common.cancel"),
    },
    breadcrumbs: {
      label: t(lang, "common.breadcrumbs"),
      copy: t(lang, "common.copy"),
      copyTooltip: t(lang, "common.copy"),
    },
  };
}
