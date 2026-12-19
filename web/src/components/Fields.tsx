// Form building blocks shared by the editors: label + control + help + issues.
import { useEffect, useId, useRef, useState, type ReactNode } from "react";
import { Button } from "@cloudflare/kumo/components/button";
import { Input, InputArea } from "@cloudflare/kumo/components/input";
import { Select } from "@cloudflare/kumo/components/select";
import { Switch } from "@cloudflare/kumo/components/switch";
import { useApp } from "../app/context";
import { translateIssue } from "../i18n";
import { lines, type SecretState } from "../core/config";
import type { TemplateVars } from "../core/types";

/** Issues for one field as `[itemIndex|null, code]`, translated. */
export function useIssueTexts(list: Array<[number | null, string]>): string[] {
  const { lang, t } = useApp();
  return list.map(([index, entry]) => {
    // Template issues carry their line as `code#line` (see issuesUnder).
    const [code, line] = entry.split("#");
    const n = line ? Number(line) : index === null ? null : index + 1;
    return n === null ? translateIssue(lang, code) : t("issue.atLine", { line: n, text: translateIssue(lang, code) });
  });
}

/**
 * Focus for a failed save: call the returned function after the issues are
 * set and their sections opened. Once that render is done, the first invalid
 * control inside the ref'd element gets focus, else its first error summary.
 */
export function useErrorFocus() {
  const ref = useRef<HTMLDivElement>(null);
  const [tick, setTick] = useState(0);
  useEffect(() => {
    const root = tick > 0 ? ref.current : null;
    const el = root?.querySelector<HTMLElement>('[aria-invalid="true"]') ?? root?.querySelector<HTMLElement>('[role="alert"]');
    if (!el) return;
    if (!el.matches("input, textarea, button, [tabindex]")) el.tabIndex = -1;
    el.focus();
  }, [tick]);
  return [ref, () => setTick((n) => n + 1)] as const;
}

/**
 * The IDs a field's help and errors get, and the props that tie them to the
 * control: screen readers read both when the control gains focus.
 */
export function describedBy(id: string, description: unknown, errors?: string[]) {
  const ids = [description ? `${id}-desc` : "", errors && errors.length > 0 ? `${id}-err` : ""].filter(Boolean);
  return {
    "aria-describedby": ids.length > 0 ? ids.join(" ") : undefined,
    "aria-invalid": errors && errors.length > 0 ? true : undefined,
  } as const;
}

export function Field({
  label,
  htmlFor,
  description,
  errors,
  action,
  children,
  className,
}: {
  label: ReactNode;
  htmlFor?: string;
  description?: ReactNode;
  errors?: string[];
  /** A control next to the label (e.g. "Restore defaults"), outside the label element. */
  action?: ReactNode;
  children: ReactNode;
  className?: string;
}) {
  const labelEl = (
    <label htmlFor={htmlFor} className="text-sm font-medium text-kumo-strong">
      {label}
    </label>
  );
  return (
    <div className={`grid min-w-0 content-start gap-1.5 ${className ?? ""}`}>
      {action ? (
        <div className="flex flex-wrap items-center justify-between gap-2">
          {labelEl}
          {action}
        </div>
      ) : (
        labelEl
      )}
      {children}
      {description && (
        <div id={htmlFor ? `${htmlFor}-desc` : undefined} className="text-xs text-kumo-subtle">
          {description}
        </div>
      )}
      {errors && errors.length > 0 && (
        <ul id={htmlFor ? `${htmlFor}-err` : undefined} role="alert" className="grid gap-0.5 text-xs text-kumo-danger">
          {errors.map((e, i) => (
            <li key={i}>{e}</li>
          ))}
        </ul>
      )}
    </div>
  );
}

export function TextField({
  label,
  value,
  onChange,
  description,
  errors,
  placeholder,
  mono = false,
  disabled,
  className,
  inputMode,
}: {
  label: string;
  value: string;
  onChange: (value: string) => void;
  description?: ReactNode;
  errors?: string[];
  placeholder?: string;
  mono?: boolean;
  disabled?: boolean;
  className?: string;
  inputMode?: "text" | "numeric" | "url";
}) {
  const id = useId();
  return (
    <Field label={label} htmlFor={id} description={description} errors={errors} className={className}>
      <Input
        id={id}
        className={`w-full ${mono ? "font-mono" : ""}`}
        value={value}
        placeholder={placeholder}
        disabled={disabled}
        inputMode={inputMode}
        variant={errors && errors.length > 0 ? "error" : "default"}
        autoComplete="off"
        spellCheck={false}
        {...describedBy(id, description, errors)}
        onChange={(e) => onChange(e.target.value)}
      />
    </Field>
  );
}

/** Is `text` a whole decimal number within `[min, max]`? */
export function parseWhole(text: string, min: number, max: number): number | null {
  if (!/^\d{1,10}$/.test(text.trim())) return null;
  const n = Number(text.trim());
  return n >= min && n <= max ? n : null;
}

/**
 * An integer input. It keeps exactly what the user types: a value that is not
 * a whole number in range shows an error and reaches the draft as NaN, which
 * the save refuses, instead of becoming another valid number.
 */
export function NumberField({
  label,
  value,
  onChange,
  description,
  errors,
  placeholder,
  disabled,
  className,
  min = 0,
  max = 4_294_967_295,
}: {
  label: string;
  value: number;
  onChange: (value: number) => void;
  description?: ReactNode;
  errors?: string[];
  placeholder?: string;
  disabled?: boolean;
  className?: string;
  min?: number;
  max?: number;
}) {
  const { t } = useApp();
  const id = useId();
  const [text, setText] = useState(Number.isFinite(value) ? String(value) : "");
  useEffect(() => {
    setText((prev) => (Number.isNaN(value) || (prev.trim() !== "" && Number(prev) === value) ? prev : String(value)));
  }, [value]);
  const bad = parseWhole(text, min, max) === null;
  const all = [...(bad ? [t("field.wholeRange", { min, max })] : []), ...(errors ?? [])];
  return (
    <Field label={label} htmlFor={id} description={description} errors={all} className={className}>
      <Input
        id={id}
        className="w-full tabular-nums"
        value={text}
        placeholder={placeholder}
        disabled={disabled}
        inputMode="numeric"
        variant={all.length > 0 ? "error" : "default"}
        autoComplete="off"
        {...describedBy(id, description, all)}
        onChange={(e) => {
          setText(e.target.value);
          const n = parseWhole(e.target.value, min, max);
          onChange(n === null ? Number.NaN : n);
        }}
      />
    </Field>
  );
}

export function TextAreaField({
  label,
  value,
  onChange,
  description,
  errors,
  placeholder,
  rows = 4,
  mono = true,
  disabled,
  className,
}: {
  label: string;
  value: string;
  onChange: (value: string) => void;
  description?: ReactNode;
  errors?: string[];
  placeholder?: string;
  rows?: number;
  mono?: boolean;
  disabled?: boolean;
  className?: string;
}) {
  const id = useId();
  return (
    <Field label={label} htmlFor={id} description={description} errors={errors} className={className}>
      <InputArea
        id={id}
        className={`w-full leading-relaxed ${mono ? "font-mono text-sm" : ""}`}
        value={value}
        rows={rows}
        placeholder={placeholder}
        disabled={disabled}
        variant={errors && errors.length > 0 ? "error" : "default"}
        spellCheck={false}
        autoComplete="off"
        {...describedBy(id, description, errors)}
        onChange={(e) => onChange(e.target.value)}
      />
    </Field>
  );
}

/** One entry per line; empty lines are dropped. */
export function ListField({
  label,
  value,
  onChange,
  description,
  errors,
  placeholder,
  rows = 4,
  action,
  disabled,
}: {
  label: string;
  value: string[];
  onChange: (value: string[]) => void;
  description?: ReactNode;
  errors?: string[];
  placeholder?: string;
  rows?: number;
  action?: ReactNode;
  disabled?: boolean;
}) {
  const id = useId();
  const [text, setText] = useState(value.join("\n"));
  useEffect(() => {
    setText((prev) => (lines(prev).join("\n") === value.join("\n") ? prev : value.join("\n")));
  }, [value]);
  return (
    <Field label={label} action={action} htmlFor={id} description={description} errors={errors}>
      <InputArea
        id={id}
        className="w-full font-mono text-sm leading-relaxed"
        value={text}
        rows={rows}
        placeholder={placeholder}
        disabled={disabled}
        variant={errors && errors.length > 0 ? "error" : "default"}
        spellCheck={false}
        autoComplete="off"
        {...describedBy(id, description, errors)}
        onChange={(e) => {
          setText(e.target.value);
          onChange(lines(e.target.value));
        }}
      />
    </Field>
  );
}

export function SelectField<T extends string>({
  label,
  value,
  items,
  onChange,
  description,
  errors,
  disabled,
  className,
}: {
  label: string;
  value: T;
  items: Record<T, string>;
  onChange: (value: T) => void;
  description?: ReactNode;
  errors?: string[];
  disabled?: boolean;
  className?: string;
}) {
  const { overlays } = useApp();
  const id = useId();
  return (
    <Field label={label} htmlFor={id} description={description} errors={errors} className={className}>
      <Select<T>
        id={id}
        aria-label={label}
        items={items}
        value={value}
        modal={false}
        container={overlays}
        disabled={disabled}
        // The trigger shrinks with its column and cuts a long value with
        // an ellipsis, as a native select does, instead of leaving the page.
        className="w-full min-w-0"
        {...describedBy(id, description, errors)}
        onValueChange={(next) => {
          if (next !== null && next !== undefined) onChange(next as T);
        }}
      />
    </Field>
  );
}

export function SwitchRow({
  label,
  description,
  checked,
  disabled,
  onChange,
}: {
  label: string;
  description?: ReactNode;
  checked: boolean;
  disabled?: boolean;
  onChange: (checked: boolean) => void;
}) {
  const id = useId();
  return (
    <div className="flex flex-wrap items-center justify-between gap-3">
      <div className="grid min-w-0 flex-1 gap-0.5">
        <span className="text-sm font-medium text-kumo-strong">{label}</span>
        {description && <span id={`${id}-desc`} className="text-xs text-kumo-subtle">{description}</span>}
      </div>
      <Switch
        aria-label={label}
        aria-describedby={description ? `${id}-desc` : undefined}
        checked={checked}
        disabled={disabled}
        onCheckedChange={onChange}
      />
    </div>
  );
}

/**
 * A secret (ui-rpc.md §4): never shown, an empty box with a placeholder when
 * a value is stored, Clear marks it for removal.
 */
export function SecretField({
  label,
  value,
  state,
  onChange,
  onClear,
  onUndoClear,
  description,
  errors,
  className,
}: {
  label: string;
  value: string;
  state: SecretState;
  onChange: (value: string) => void;
  onClear: () => void;
  onUndoClear: () => void;
  description?: ReactNode;
  errors?: string[];
  className?: string;
}) {
  const { t } = useApp();
  const id = useId();
  const placeholder =
    state === "saved" ? t("secret.savedPlaceholder") : state === "cleared" ? t("secret.clearedPlaceholder") : undefined;
  const note =
    state === "moved" ? t("secret.moved") : state === "cleared" ? t("secret.clearedNote") : null;
  return (
    <Field
      label={label}
      htmlFor={id}
      description={
        note || description ? (
          <span className="grid gap-0.5">
            {note && <span className={state === "moved" ? "text-kumo-warning" : undefined}>{note}</span>}
            {description}
          </span>
        ) : undefined
      }
      errors={errors}
      className={className}
    >
      <div className="flex min-w-0 items-center gap-2">
        <Input
          id={id}
          type="password"
          passwordManagerIgnore
          className="w-full min-w-0 flex-1 font-mono"
          value={value}
          placeholder={placeholder}
          disabled={state === "cleared"}
          variant={errors && errors.length > 0 ? "error" : "default"}
          autoComplete="off"
          spellCheck={false}
          {...describedBy(id, note || description, errors)}
          onChange={(e) => onChange(e.target.value)}
        />
        {state === "saved" && (
          <Button variant="secondary" onClick={onClear} aria-label={`${t("secret.clear")} ${label}`}>
            {t("secret.clear")}
          </Button>
        )}
        {state === "cleared" && (
          <Button variant="secondary" onClick={onUndoClear} aria-label={`${t("secret.undo")} ${label}`}>
            {t("secret.undo")}
          </Button>
        )}
      </div>
    </Field>
  );
}

export function TemplateHelp({ ctx }: { ctx: keyof TemplateVars }) {
  const { data, t } = useApp();
  const vars = data?.template_vars[ctx] ?? [];
  if (vars.length === 0) return null;
  return (
    <span className="mt-1 flex flex-wrap items-baseline gap-x-1.5 gap-y-1.5">
      <span>{t(`tpl.ctx.${ctx}`)}</span>
      {vars.map((v) => (
        <code key={v} data-raw-value="true" className="rounded bg-kumo-recessed px-1 py-0.5 font-mono text-kumo-default">
          {`{{${v}}}`}
        </code>
      ))}
    </span>
  );
}

/** Issues that no field shows: listed by the save button with their path. */
export function IssueList({ issues }: { issues: Array<{ path: string; code: string; line?: number }> }) {
  const { lang, t } = useApp();
  if (issues.length === 0) return null;
  return (
    <ul role="alert" className="grid gap-0.5 text-xs text-kumo-danger">
      {issues.map((i) => (
        <li key={i.path + i.code + (i.line ?? "")}>
          <code data-raw-value="true" className="font-mono break-all">{i.path}</code>
          {" · "}
          {i.line ? t("issue.atLine", { line: i.line, text: translateIssue(lang, i.code) }) : translateIssue(lang, i.code)}
        </li>
      ))}
    </ul>
  );
}
