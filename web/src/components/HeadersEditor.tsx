// Header list for HTTP actions and webhook channels. Headers marked secret
// follow the secret rules of ui-rpc.md §4.
import { XIcon } from "@phosphor-icons/react/dist/csr/X";
import { Button } from "@cloudflare/kumo/components/button";
import { Checkbox } from "@cloudflare/kumo/components/checkbox";
import { Input } from "@cloudflare/kumo/components/input";
import { useApp } from "../app/context";
import { CHECKBOX_RING } from "./checkbox";
import { TemplateHelp, useIssueTexts } from "./Fields";
import { fieldIssues, newHeader, secretState, type SecretRef } from "../core/config";
import type { Header } from "../core/types";

function HeaderRow({
  header,
  index,
  secret,
  issues,
  onChange,
  onRemove,
  onClear,
  onUndoClear,
}: {
  header: Header;
  index: number;
  secret: { ref: SecretRef; state: ReturnType<typeof secretState> } | null;
  issues: Map<string, string[]>;
  onChange: (h: Header) => void;
  onRemove: () => void;
  onClear: (path: string) => void;
  onUndoClear: (path: string) => void;
}) {
  const { t } = useApp();
  const nameErrors = useIssueTexts(fieldIssues(issues, `headers.${index}.name`));
  const valueErrors = useIssueTexts(fieldIssues(issues, `headers.${index}.value`));
  const state = secret?.state ?? "empty";
  const n = index + 1;
  return (
    <li className="grid gap-1.5 rounded-lg border border-kumo-line p-3">
      <div className="grid grid-cols-[minmax(0,1fr)_auto] items-center gap-2 @md:grid-cols-[minmax(0,10rem)_minmax(0,1fr)_auto]">
        <Input
          aria-label={t("headers.nameN", { n })}
          placeholder={t("headers.name")}
          className="w-full font-mono"
          value={header.name}
          variant={nameErrors.length ? "error" : "default"}
          aria-invalid={nameErrors.length > 0 || undefined}
          autoComplete="off"
          spellCheck={false}
          onChange={(e) => onChange({ ...header, name: e.target.value })}
        />
        <Button
          shape="square"
          variant="ghost"
          aria-label={t("headers.removeN", { n })}
          className="@md:order-last"
          onClick={onRemove}
        >
          <XIcon size={16} aria-hidden />
        </Button>
        <Input
          aria-label={t("headers.valueN", { n })}
          type={header.secret ? "password" : "text"}
          passwordManagerIgnore={header.secret}
          placeholder={
            state === "saved"
              ? t("secret.savedPlaceholder")
              : state === "cleared"
                ? t("secret.clearedPlaceholder")
                : t("headers.value")
          }
          disabled={state === "cleared"}
          className="col-span-2 w-full font-mono @md:col-span-1"
          value={header.value}
          variant={valueErrors.length ? "error" : "default"}
          aria-invalid={valueErrors.length > 0 || undefined}
          autoComplete="off"
          spellCheck={false}
          onChange={(e) => onChange({ ...header, value: e.target.value })}
        />
      </div>
      <div className="flex flex-wrap items-center gap-x-4 gap-y-1">
        <Checkbox
          className={CHECKBOX_RING}
          label={t("headers.secret")}
          checked={header.secret}
          onCheckedChange={(checked) => onChange({ ...header, secret: checked === true })}
        />
        {secret && state === "saved" && (
          <Button size="sm" variant="secondary" onClick={() => onClear(secret.ref.path)}>
            {t("secret.clear")}
          </Button>
        )}
        {secret && state === "cleared" && (
          <Button size="sm" variant="secondary" onClick={() => onUndoClear(secret.ref.path)}>
            {t("secret.undo")}
          </Button>
        )}
        {state === "moved" && <span className="text-xs text-kumo-warning">{t("secret.movedHeader")}</span>}
      </div>
      {[...nameErrors, ...valueErrors].length > 0 && (
        <ul role="alert" className="grid gap-0.5 text-xs text-kumo-danger">
          {[...nameErrors, ...valueErrors].map((e, i) => (
            <li key={i}>{e}</li>
          ))}
        </ul>
      )}
    </li>
  );
}

export function HeadersEditor({
  headers,
  refs,
  clear,
  issues,
  onChange,
  onClear,
  onUndoClear,
}: {
  headers: Header[];
  /** Secret refs of the owning item; header ones have field `headers.<i>.value`. */
  refs: SecretRef[];
  clear: ReadonlySet<string>;
  issues: Map<string, string[]>;
  onChange: (headers: Header[]) => void;
  onClear: (path: string) => void;
  onUndoClear: (path: string) => void;
}) {
  const { savedSecrets, t } = useApp();
  return (
    <div className="grid gap-2">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <span className="text-sm font-medium text-kumo-strong">{t("headers.title")}</span>
        <Button size="sm" variant="secondary" onClick={() => onChange([...headers, newHeader()])}>
          {t("headers.add")}
        </Button>
      </div>
      {headers.length === 0 ? (
        <p className="text-xs text-kumo-subtle">{t("headers.none")}</p>
      ) : (
        <ul className="grid gap-2">
          {headers.map((h, i) => {
            const ref = refs.find((r) => r.field === `headers.${i}.value`);
            return (
              <HeaderRow
                key={h.$key ?? i}
                header={h}
                index={i}
                secret={ref ? { ref, state: secretState(ref, savedSecrets, clear) } : null}
                issues={issues}
                onChange={(next) => {
                  const copy = [...headers];
                  copy[i] = next;
                  onChange(copy);
                }}
                onRemove={() => onChange(headers.filter((_, j) => j !== i))}
                onClear={(path) => {
                  const copy = [...headers];
                  copy[i] = { ...h, value: "" };
                  onChange(copy);
                  onClear(path);
                }}
                onUndoClear={onUndoClear}
              />
            );
          })}
        </ul>
      )}
      <p className="text-xs text-kumo-subtle">
        {t("headers.desc")} <TemplateHelp ctx="text" />
      </p>
    </div>
  );
}
