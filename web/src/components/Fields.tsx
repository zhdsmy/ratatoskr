// Form building blocks shared by the editors: label + control + help + issues.
import { useEffect, useId, useState, type ReactNode } from "react";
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
  return list.map(([index, code]) =>
    index === null
      ? translateIssue(lang, code)
      : t("issue.atLine", { line: index + 1, text: translateIssue(lang, code) }),
  );
}

export function Field({
  label,
  htmlFor,
  description,
  errors,
  children,
  className,
}: {
  label: ReactNode;
  htmlFor?: string;
  description?: ReactNode;
  errors?: string[];
  children: ReactNode;
  className?: string;
}) {
  return (
    <div className={`grid min-w-0 content-start gap-1.5 ${className ?? ""}`}>
      <label htmlFor={htmlFor} className="text-sm font-medium text-kumo-strong">
        {label}
      </label>
      {children}
      {description && <div className="text-xs text-kumo-subtle">{description}</div>}
      {errors && errors.length > 0 && (
        <ul role="alert" className="grid gap-0.5 text-xs text-kumo-danger">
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
        onChange={(e) => onChange(e.target.value)}
      />
    </Field>
  );
}

/** An integer input; keeps what the user types until it parses. */
export function NumberField({
  label,
  value,
  onChange,
  description,
  errors,
  placeholder,
  disabled,
  className,
}: {
  label: string;
  value: number;
  onChange: (value: number) => void;
  description?: ReactNode;
  errors?: string[];
  placeholder?: string;
  disabled?: boolean;
  className?: string;
}) {
  const id = useId();
  const [text, setText] = useState(String(value));
  useEffect(() => {
    setText((prev) => (Number(prev) === value && prev.trim() !== "" ? prev : String(value)));
  }, [value]);
  return (
    <Field label={label} htmlFor={id} description={description} errors={errors} className={className}>
      <Input
        id={id}
        className="w-full tabular-nums"
        value={text}
        placeholder={placeholder}
        disabled={disabled}
        inputMode="numeric"
        variant={errors && errors.length > 0 ? "error" : "default"}
        autoComplete="off"
        onChange={(e) => {
          const next = e.target.value.replace(/[^0-9]/g, "");
          setText(next);
          onChange(next === "" ? 0 : Math.min(Number(next), 4_294_967_295));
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
        className={`w-full ${mono ? "font-mono text-sm" : ""}`}
        value={value}
        rows={rows}
        placeholder={placeholder}
        disabled={disabled}
        variant={errors && errors.length > 0 ? "error" : "default"}
        spellCheck={false}
        autoComplete="off"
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
    <Field
      label={
        <span className="flex flex-wrap items-center justify-between gap-2">
          <span>{label}</span>
          {action}
        </span>
      }
      htmlFor={id}
      description={description}
      errors={errors}
    >
      <InputArea
        id={id}
        className="w-full font-mono text-sm"
        value={text}
        rows={rows}
        placeholder={placeholder}
        disabled={disabled}
        variant={errors && errors.length > 0 ? "error" : "default"}
        spellCheck={false}
        autoComplete="off"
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
        className="w-full"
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
  return (
    <div className="flex flex-wrap items-center justify-between gap-3">
      <div className="grid min-w-0 flex-1 gap-0.5">
        <span className="text-sm font-medium text-kumo-strong">{label}</span>
        {description && <span className="text-xs text-kumo-subtle">{description}</span>}
      </div>
      <Switch aria-label={label} checked={checked} disabled={disabled} onCheckedChange={onChange} />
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
    <span className="flex flex-wrap items-baseline gap-x-1.5 gap-y-0.5">
      <span>{t(`tpl.ctx.${ctx}`)}</span>
      {vars.map((v) => (
        <code key={v} data-raw-value="true" className="rounded bg-kumo-recessed px-1 font-mono text-kumo-default">
          {`{{${v}}}`}
        </code>
      ))}
    </span>
  );
}

/** Issues that no field shows: listed by the save button with their path. */
export function IssueList({ issues }: { issues: Array<{ path: string; code: string }> }) {
  const { lang } = useApp();
  if (issues.length === 0) return null;
  return (
    <ul role="alert" className="grid gap-0.5 text-xs text-kumo-danger">
      {issues.map((i) => (
        <li key={i.path + i.code}>
          <code data-raw-value="true" className="font-mono">{i.path}</code>
          {" · "}
          {translateIssue(lang, i.code)}
        </li>
      ))}
    </ul>
  );
}
