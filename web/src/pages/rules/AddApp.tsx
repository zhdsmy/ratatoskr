// The add wizard for an app the plugin keeps in step: pick a connection or
// make one, see it checked, then the rule comes from the connection.
import { useState } from "react";
import { Banner } from "@cloudflare/kumo/components/banner";
import { Button } from "@cloudflare/kumo/components/button";
import { useApp } from "../../app/context";
import { useIssueTexts } from "../../components/Fields";
import { HostPicker } from "../../components/HostPicker";
import { Running } from "../../components/Running";
import { appAuth, ruleFromApp } from "../../core/config";
import type { App, AppType, Config } from "../../core/types";
import { AppEditor } from "../apps/AppEditor";
import { AppGuide, LinkPanel } from "../apps/AppGuide";
import { useConnections } from "../apps/useConnections";
import { Actions, Choice, LastRow, Screen, useCreateRule } from "./AddScreen";

/** The check of a saved connection. `fresh`: saved just now; `link`: it signs in through plex.tv. */
type Check = { at: "check"; id: string; fresh?: boolean; link?: boolean };
type Step =
  | { at: "choose" }
  // `from`: the check that led back to the form of its connection.
  | { at: "connect"; draft: App; from?: Check }
  | Check;

export function AddApp({
  config,
  type,
  onBack,
  onClose,
}: {
  config: Config;
  type: AppType;
  onBack: () => void;
  onClose: (created?: string) => void;
}) {
  const { t } = useApp();
  const connections = useConnections();
  const known = config.apps.filter((a) => a.type === type);
  const [step, setStep] = useState<Step>(() =>
    known.length > 0 ? { at: "choose" } : { at: "connect", draft: connections.draft(type) });
  const back = () => (known.length > 0 ? setStep({ at: "choose" }) : onBack());
  const app = t(`apps.type.${type}`);

  if (step.at === "connect") {
    const { draft, from } = step;
    const index = config.apps.findIndex((a) => a.id === from?.id);
    return (
      <Screen
        key="connect"
        title={t("wizard.connect", { app })}
        description={t("wizard.connectDesc")}
        onCancel={onClose}
      >
        <AppEditor
          key={draft.$key}
          initial={config.apps[index] ?? draft}
          index={index < 0 ? config.apps.length : index}
          guided
          onDone={(saved) => saved || (from ? setStep(from) : back())}
          {...connections.bind(draft.id)}
          onCheck={(id, data) => {
            setStep({ at: "check", id, fresh: true });
            void connections.runCheck(id, data);
          }}
          onLink={(id) => {
            setStep({ at: "check", id, fresh: true, link: true });
            void connections.runLink(id);
          }}
        />
      </Screen>
    );
  }

  const chosen = step.at === "check" ? config.apps.find((a) => a.id === step.id) : undefined;
  if (step.at === "check" && chosen) {
    return (
      <Ready
        key="check"
        config={config}
        app={chosen}
        step={step}
        connections={connections}
        onEdit={() => setStep({ at: "connect", draft: chosen, from: step })}
        onBack={back}
        onClose={onClose}
      />
    );
  }

  return (
    <Screen key="choose" title={app} description={t("wizard.chooseDesc")} onCancel={onClose}>
      <div className="grid gap-3 @md:grid-cols-2">
        {known.filter((a) => !connections.usedBy(a.id)).map((a) => (
          <Choice
            key={a.id}
            title={t("wizard.use", { name: a.name || a.id })}
            description={<span data-raw-value="true" className="font-mono break-all">{a.url}</span>}
            onClick={() => {
              setStep({ at: "check", id: a.id });
              void connections.runCheck(a.id);
            }}
          />
        ))}
        <Choice
          title={t("wizard.new")}
          description={t("wizard.newDesc", { app })}
          onClick={() => setStep({ at: "connect", draft: connections.draft(type) })}
        />
      </div>
      {known.map((a) => {
        const rule = connections.usedBy(a.id);
        return rule && (
          <p key={a.id} className="text-xs text-kumo-subtle">{t("wizard.inUse", { name: a.name || a.id, rule })}</p>
        );
      })}
      <LastRow onBack={onBack} />
    </Screen>
  );
}

/** A saved connection: what its check found, and the rule. A failed check does not stop the rule. */
function Ready({
  config,
  app,
  step: { fresh, link: linking },
  connections: { bind, runCheck, runLink },
  onEdit,
  onBack,
  onClose,
}: {
  config: Config;
  app: App;
  step: Check;
  connections: ReturnType<typeof useConnections>;
  onEdit: () => void;
  onBack: () => void;
  onClose: (created?: string) => void;
}) {
  const { savedSecrets, t } = useApp();
  const form = useCreateRule(onClose);
  const [host, setHost] = useState("");
  const state = bind(app.id);
  const { check, link } = state;
  const linked = savedSecrets.has(`apps/${app.id}/device_key`);
  const draft = ruleFromApp(config, app);
  // The rule forwards to the app's device: without its LAN address in the connection, ask.
  const known = draft.dnat.host !== "";
  const passed = check?.result?.items.every((i) => i.status !== "fail");
  const hostErr = useIssueTexts(form.issuesOf("dnat.host"));
  return (
    <Screen
      title={app.name || app.id}
      description={fresh ? t("wizard.kept") : undefined}
      onCancel={onClose}
    >
      <div ref={form.box} className="grid gap-4">
        {linking && !linked && <LinkPanel link={link} linked={false} onLink={() => void runLink(app.id)} />}
        {/* While a link waits for its code there is only that to do: a change of the connection would break it. */}
        {!link?.running && (
          <>
            {check?.running ? (
              <Running label={t("diag.running")} />
            ) : (
              <Banner
                variant={passed ? "default" : "alert"}
                role="status"
                title={t(passed ? "wizard.passed" : "wizard.failed")}
                description={passed ? undefined : t("wizard.failedDesc")}
              />
            )}
            {!known && (
              <HostPicker
                label={t("rule.dnatHost")}
                value={host}
                errors={hostErr}
                description={t("wizard.hostDesc")}
                onChange={setHost}
              />
            )}
            <Actions
              form={form}
              rule={{ ...draft, enabled: true, dnat: known ? draft.dnat : { ...draft.dnat, host } }}
              fields={known ? [] : ["dnat.host"]}
              onBack={onBack}
            >
              <Button variant="secondary" disabled={form.saving} onClick={onEdit}>
                {t("common.edit")}
              </Button>
              <Button
                variant="secondary"
                loading={check?.running}
                disabled={check?.running || form.saving}
                onClick={() => void runCheck(app.id)}
              >
                {t("apps.check")}
              </Button>
            </Actions>
          </>
        )}
      </div>
      <div className="border-t border-kumo-line pt-4">
        <AppGuide app={app} auth={linking ? "plex_tv" : appAuth(app, savedSecrets)} {...state} />
      </div>
    </Screen>
  );
}
