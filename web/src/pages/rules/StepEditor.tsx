// Fields of one step inside the rule editor (config.rs `Step`).
import { Banner } from "@cloudflare/kumo/components/banner";
import { Button } from "@cloudflare/kumo/components/button";
import { useApp } from "../../app/context";
import {
  NumberField,
  SecretField,
  SelectField,
  SwitchRow,
  TemplateHelp,
  TextAreaField,
  TextField,
  useIssueTexts,
} from "../../components/Fields";
import { HeadersEditor } from "../../components/HeadersEditor";
import {
  appDnatMode,
  appStage,
  channelNames,
  fieldIssues,
  secretState,
  withCustomType,
  type SecretRef,
} from "../../core/config";
import { translateOr } from "../../i18n";
import { CUSTOM_TYPES, type CustomType, type Step } from "../../core/types";

export const METHODS = ["GET", "POST", "PUT", "PATCH", "DELETE"] as const;
const METHOD_ITEMS = Object.fromEntries(METHODS.map((m) => [m, m])) as Record<string, string>;
export const SCRIPT_ENV = [
  "PUBLIC_IP", "PUBLIC_PORT", "PUBLIC_ADDR", "OLD_IP", "OLD_PORT", "RULE", "RULE_NAME",
  "PROTO", "LOCAL_PORT", "EVENT", "TARGET",
];

/** Step fields the editor shows issues for (relative to `steps.<i>`). */
export const STEP_FIELDS =
  /^(id|name|retries|timeout|stage|channel|title|body|method|url|expect|gist_id|token|file|content|secret|host|port|user|command|script|app|headers\.\d+\.(name|value))$/;

export function isCustom(step: Step): boolean {
  return (CUSTOM_TYPES as string[]).includes(step.type);
}

export function StepEditor({
  step: action,
  refs,
  clear,
  issues,
  onChange,
  onClear,
  onUndoClear,
}: {
  step: Step;
  refs: SecretRef[];
  clear: ReadonlySet<string>;
  /** Issues relative to this step. */
  issues: Map<string, string[]>;
  onChange: (a: Step) => void;
  onClear: (path: string) => void;
  onUndoClear: (path: string) => void;
}) {
  const { config, data, lang, savedSecrets, setTab, t } = useApp();
  const err = (field: string) => fieldIssues(issues, field);
  const set = (patch: Partial<Step>) => onChange({ ...action, ...patch } as Step);
  const secret = (field: string) => {
    const ref = refs.find((r) => r.field === field);
    return ref ? { ref, state: secretState(ref, savedSecrets, clear) } : null;
  };

  const nameErr = useIssueTexts(err("name"));
  const idErr = useIssueTexts(err("id"));
  const retriesErr = useIssueTexts(err("retries"));
  const timeoutErr = useIssueTexts(err("timeout"));
  const stageErr = useIssueTexts(err("stage"));
  const e1 = useIssueTexts(err(firstField(action.type)));
  const e2 = useIssueTexts(err(secondField(action.type)));
  const e3 = useIssueTexts(err(thirdField(action.type)));
  const e4 = useIssueTexts(err(fourthField(action.type)));
  const e5 = useIssueTexts(err("expect"));
  const secretErr = useIssueTexts(err("secret"));

  return (
    <div className="grid gap-4">
      {action.review && (
        <Banner
          variant="alert"
          title={t("step.review.title")}
          description={t("step.review.desc")}
          action={
            <Button size="sm" variant="secondary" onClick={() => set({ review: false, enabled: true })}>
              {t("step.review.confirm")}
            </Button>
          }
        />
      )}
      <div className="grid gap-4 @md:grid-cols-2">
        <TextField
          label={t("step.name")}
          value={action.name}
          errors={nameErr}
          placeholder={t("step.namePlaceholder")}
          onChange={(name) => set({ name })}
        />
        <TextField
          label={t("step.id")}
          value={action.id}
          errors={idErr}
          mono
          description={t("field.idDesc")}
          onChange={(id) => set({ id })}
        />
        <NumberField
          label={t("step.retries")}
          value={action.retries}
          errors={retriesErr}
          description={t("step.retriesDesc")}
          onChange={(retries) => set({ retries })}
        />
        <NumberField
          label={t("step.timeout")}
          value={action.timeout}
          errors={timeoutErr}
          description={t("step.timeoutDesc")}
          onChange={(timeout) => set({ timeout })}
        />
      </div>
      <div className="grid gap-3 rounded-lg border border-kumo-line p-3">
        <SwitchRow
          label={t("step.enabled")}
          checked={action.enabled}
          disabled={action.review}
          description={action.review ? t("step.review.blocked") : undefined}
          onChange={(enabled) => set({ enabled })}
        />
        {action.type !== "notify" && (
          <SwitchRow
            label={t("step.stopOnFailure")}
            description={t("step.stopOnFailureDesc")}
            checked={action.stop_on_failure}
            onChange={(stop_on_failure) => set({ stop_on_failure })}
          />
        )}
      </div>
      {!isCustom(action) && stageErr.length > 0 && (
        <p role="alert" className="text-xs text-kumo-danger">{stageErr.join(" ")}</p>
      )}

      {isCustom(action) && (
        <div className="grid gap-4 @md:grid-cols-2">
          <SelectField<CustomType>
            label={t("step.customType")}
            value={action.type as CustomType}
            items={Object.fromEntries(CUSTOM_TYPES.map((c) => [c, translateOr(lang, "step.type", c)])) as Record<CustomType, string>}
            description={t("step.customTypeDesc")}
            onChange={(type) => onChange(withCustomType(action, type))}
          />
          <SelectField<"sync" | "publish">
            label={t("step.stage")}
            value={action.stage === "sync" ? "sync" : "publish"}
            items={{ sync: t("stage.sync"), publish: t("stage.publish") }}
            errors={stageErr}
            description={t("step.stageDesc")}
            onChange={(stage) => set({ stage })}
          />
        </div>
      )}

      {action.type === "notify" && (
        <div className="grid gap-4">
          {(config?.channels.length ?? 0) === 0 ? (
            <Banner
              variant="alert"
              size="sm"
              title={t("step.notify.noChannel")}
              action={
                <Button size="sm" variant="secondary" onClick={() => setTab("channels")}>
                  {t("step.notify.goChannels")}
                </Button>
              }
            />
          ) : null}
          <SelectField
            label={t("step.notify.channel")}
            className="@md:w-1/2"
            value={action.channel}
            items={Object.fromEntries([
              ["", t("step.notify.defaultChannels", { names: channelNames(config, config?.notify.channels ?? []) || "—" })],
              ...(config?.channels ?? []).map((c) => [c.id, c.name ? `${c.name} (${c.id})` : c.id]),
              ...(action.channel && !config?.channels.some((c) => c.id === action.channel)
                ? [[action.channel, action.channel]]
                : []),
            ])}
            errors={e1}
            description={t("step.notify.desc")}
            onChange={(channel) => set({ channel })}
          />
          <TextField
            label={t("step.notify.title")}
            value={action.title}
            errors={e2}
            placeholder={t("step.notify.builtin")}
            description={<TemplateHelp ctx="notify" />}
            onChange={(title) => set({ title })}
          />
          <TextAreaField
            label={t("step.notify.body")}
            value={action.body}
            errors={e3}
            rows={3}
            mono={false}
            placeholder={t("step.notify.builtin")}
            description={<TemplateHelp ctx="notify" />}
            onChange={(body) => set({ body })}
          />
        </div>
      )}

      {action.type === "http" && (
        <div className="grid gap-4">
          <div className="grid gap-4 @md:grid-cols-[8rem_minmax(0,1fr)]">
            <SelectField
              label={t("step.http.method")}
              value={action.method}
              items={METHOD_ITEMS}
              errors={e1}
              onChange={(method) => set({ method })}
            />
            <TextField
              label={t("step.http.url")}
              value={action.url}
              errors={e2}
              mono
              inputMode="url"
              placeholder="http://192.168.77.10:8080/api?port={{port}}"
              description={<TemplateHelp ctx="url" />}
              onChange={(url) => set({ url })}
            />
          </div>
          <HeadersEditor
            headers={action.headers}
            refs={refs}
            clear={clear}
            issues={issues}
            onChange={(headers) => set({ headers })}
            onClear={onClear}
            onUndoClear={onUndoClear}
          />
          <TextAreaField
            label={t("step.http.body")}
            value={action.body}
            errors={e3}
            rows={3}
            description={<TemplateHelp ctx="text" />}
            onChange={(body) => set({ body })}
          />
          <TextField
            label={t("step.http.expect")}
            value={action.expect}
            errors={e5}
            description={t("step.http.expectDesc")}
            onChange={(expect) => set({ expect })}
          />
        </div>
      )}

      {action.type === "gist" && (
        <div className="grid gap-4">
          <div className="grid gap-4 @md:grid-cols-2">
            <TextField
              label={t("step.gist.id")}
              value={action.gist_id}
              errors={e1}
              mono
              onChange={(gist_id) => set({ gist_id })}
            />
            <TextField
              label={t("step.gist.file")}
              value={action.file}
              errors={e3}
              mono
              onChange={(file) => set({ file })}
            />
          </div>
          <SecretBox
            label={t("step.gist.token")}
            description={t("step.gist.tokenDesc")}
            value={action.token}
            secret={secret("token")}
            errors={e2}
            onChange={(token) => set({ token })}
            onClear={(path) => {
              set({ token: "" });
              onClear(path);
            }}
            onUndoClear={onUndoClear}
          />
          <TextAreaField
            label={t("step.gist.content")}
            value={action.content}
            errors={e4}
            rows={3}
            placeholder="{{ip}}:{{port}}"
            description={<TemplateHelp ctx="gist" />}
            onChange={(content) => set({ content })}
          />
          <SecretBox
            label={t("step.gist.secret")}
            description={t("step.gist.secretDesc")}
            value={action.secret}
            secret={secret("secret")}
            errors={secretErr}
            onChange={(v) => set({ secret: v })}
            onClear={(path) => {
              set({ secret: "" });
              onClear(path);
            }}
            onUndoClear={onUndoClear}
          />
        </div>
      )}

      {action.type === "ssh" && (
        <div className="grid gap-4">
          {!data?.ssh_pubkey && (
            <Banner
              variant="alert"
              size="sm"
              title={t("step.ssh.noKey")}
              action={
                <Button size="sm" variant="secondary" onClick={() => setTab("settings")}>
                  {t("step.ssh.goSettings")}
                </Button>
              }
            />
          )}
          <div className="grid gap-4 @lg:grid-cols-[minmax(0,1fr)_7rem_minmax(0,10rem)]">
            <TextField
              label={t("step.ssh.host")}
              value={action.host}
              errors={e1}
              mono
              placeholder="192.168.77.10"
              onChange={(host) => set({ host })}
            />
            <NumberField
              label={t("step.ssh.port")}
              value={action.port}
              errors={e2}
              onChange={(port) => set({ port: Math.min(port, 65535) })}
            />
            <TextField
              label={t("step.ssh.user")}
              value={action.user}
              errors={e3}
              mono
              onChange={(user) => set({ user })}
            />
          </div>
          <TextAreaField
            label={t("step.ssh.command")}
            value={action.command}
            errors={e4}
            rows={3}
            description={
              <span className="grid gap-0.5">
                <span>{t("step.ssh.commandDesc")}</span>
                <TemplateHelp ctx="shell" />
              </span>
            }
            onChange={(command) => set({ command })}
          />
          <p className="text-xs text-kumo-subtle">{t("step.ssh.trustHint")}</p>
        </div>
      )}

      {action.type === "app" && (
        <div className="grid gap-4">
          {(config?.apps.length ?? 0) === 0 && (
            <Banner
              variant="alert"
              size="sm"
              title={t("step.app.noApp")}
              action={
                <Button size="sm" variant="secondary" onClick={() => setTab("apps")}>
                  {t("step.app.goApps")}
                </Button>
              }
            />
          )}
          <SelectField
            label={t("step.app.app")}
            className="@md:w-1/2"
            value={action.app}
            items={Object.fromEntries([
              ...(config?.apps ?? []).map((a) => [
                a.id,
                `${a.name || a.id} (${translateOr(lang, "apps.type", a.type)})`,
              ]),
              ...(action.app && !config?.apps.some((a) => a.id === action.app) ? [[action.app, action.app]] : []),
            ])}
            errors={e1}
            onChange={(app) => {
              const conn = config?.apps.find((a) => a.id === app);
              set(conn ? { app, stage: appStage(conn.type) } : { app });
            }}
          />
          {(() => {
            const app = config?.apps.find((a) => a.id === action.app);
            if (!app) return null;
            return (
              <p className="text-xs text-kumo-subtle">
                {t(appDnatMode(app.type) === "follow" ? "step.app.listen" : "step.app.publish")}
              </p>
            );
          })()}
        </div>
      )}

      {action.type === "script" && (
        <TextAreaField
          label={t("step.script.script")}
          value={action.script}
          errors={e1}
          rows={8}
          placeholder={"#!/bin/sh\necho \"$PUBLIC_ADDR\""}
          description={
            <span className="flex flex-wrap items-baseline gap-x-1.5 gap-y-0.5">
              <span>{t("step.script.env")}</span>
              {SCRIPT_ENV.map((v) => (
                <code key={v} data-raw-value="true" className="rounded bg-kumo-recessed px-1 font-mono text-kumo-default">
                  {v}
                </code>
              ))}
            </span>
          }
          onChange={(script) => set({ script })}
        />
      )}
    </div>
  );
}

// Type-specific fields in display order, so issue lookups stay in step with the form.
function firstField(type: Step["type"]): string {
  return { notify: "channel", http: "method", gist: "gist_id", ssh: "host", script: "script", app: "app" }[type];
}
function secondField(type: Step["type"]): string {
  return { notify: "title", http: "url", gist: "token", ssh: "port", script: "-", app: "-" }[type];
}
function thirdField(type: Step["type"]): string {
  return { notify: "body", http: "body", gist: "file", ssh: "user", script: "-", app: "-" }[type];
}
function fourthField(type: Step["type"]): string {
  return { notify: "-", http: "-", gist: "content", ssh: "command", script: "-", app: "-" }[type];
}

function SecretBox({
  label,
  description,
  value,
  secret,
  errors,
  onChange,
  onClear,
  onUndoClear,
}: {
  label: string;
  description?: string;
  value: string;
  secret: { ref: SecretRef; state: ReturnType<typeof secretState> } | null;
  errors: string[];
  onChange: (v: string) => void;
  onClear: (path: string) => void;
  onUndoClear: (path: string) => void;
}) {
  return (
    <SecretField
      label={label}
      description={description}
      value={value}
      state={secret?.state ?? "empty"}
      errors={errors}
      onChange={onChange}
      onClear={() => secret && onClear(secret.ref.path)}
      onUndoClear={() => secret && onUndoClear(secret.ref.path)}
    />
  );
}
