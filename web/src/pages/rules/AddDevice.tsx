// The add wizard for any device or service: which device, which port. The
// router port is picked here, the rule starts enabled and forwards to a fixed port.
import { useEffect, useState } from "react";
import { Button } from "@cloudflare/kumo/components/button";
import { Checkbox } from "@cloudflare/kumo/components/checkbox";
import { useApp } from "../../app/context";
import { CHECKBOX_RING } from "../../components/checkbox";
import { parseWhole, SelectField, TextField, useIssueTexts } from "../../components/Fields";
import { HostPicker, useDeviceName } from "../../components/HostPicker";
import { newRule, newStep, slugify, uniqueId } from "../../core/config";
import type { Config, Proto, Rule } from "../../core/types";
import { Actions, Screen, useCreateRule } from "./AddScreen";

const FIELDS = ["name", "dnat.host", "dnat.port"];

export function AddDevice({
  config,
  onBack,
  onClose,
  onOpenEditor,
}: {
  config: Config;
  onBack: () => void;
  onClose: (created?: string) => void;
  onOpenEditor: (draft: Rule) => void;
}) {
  const { setDirty, t } = useApp();
  const form = useCreateRule(onClose);
  const [host, setHost] = useState("");
  const [port, setPort] = useState("");
  const [router, setRouter] = useState(false);
  // Unset until typed: the rule is called like its device, or "Router".
  const [name, setName] = useState<string>();
  const [proto, setProto] = useState<Proto>("tcp");
  const channels = config.notify.channels.length > 0;
  const [notify, setNotify] = useState(true);
  // Without the characters a rule name must not have (config.rs `valid_name`).
  const device = useDeviceName(host).replace(/["\\{}<>`$]/g, "");

  const dirty = host !== "" || port !== "" || name !== undefined;
  useEffect(() => {
    setDirty("add-wizard", dirty);
    return () => setDirty("add-wizard", false);
  }, [dirty, setDirty]);

  const auto = router ? t("wizard.routerName") : device || host;
  const label = name?.trim() || auto;
  const rule: Rule = {
    ...newRule(config, proto),
    id: uniqueId(slugify(label), config.rules.map((r) => r.id), "rule"),
    name: label,
    enabled: true,
    // Port 0 is refused by the save, like any port out of range.
    dnat: router ? { mode: "none", host: "", port: 0 } : { mode: "fixed", host, port: parseWhole(port, 1, 65535) ?? 0 },
    steps: channels && notify ? [newStep("notify", "notify", [])] : [],
  };

  const hostErr = useIssueTexts(form.issuesOf("dnat.host"));
  const portErr = useIssueTexts(form.issuesOf("dnat.port"));
  const nameErr = useIssueTexts(form.issuesOf("name"));
  return (
    <Screen title={t("wizard.device")} description={t("wizard.deviceAuto")} onCancel={() => onClose()}>
      <div ref={form.box} className="grid gap-4">
        <fieldset disabled={form.saving} className="m-0 grid min-w-0 gap-4 border-0 p-0">
        <fieldset disabled={router} className="m-0 grid min-w-0 gap-4 border-0 p-0 disabled:opacity-50 @md:grid-cols-2">
          <HostPicker label={t("wizard.host")} value={host} errors={hostErr} onChange={setHost} />
          <TextField
            label={t("wizard.port")}
            value={port}
            errors={portErr}
            inputMode="numeric"
            description={t("wizard.portDesc")}
            onChange={setPort}
          />
        </fieldset>
        <div className="grid gap-1">
          <Checkbox
            className={CHECKBOX_RING}
            label={t("wizard.router")}
            checked={router}
            onCheckedChange={(on) => setRouter(on === true)}
          />
          {router && <p className="text-xs text-kumo-warning">{t("wizard.routerDesc", { port: rule.local_port })}</p>}
        </div>
        <div className="grid gap-4 @md:grid-cols-2">
          <TextField
            label={t("rule.name")}
            value={name ?? auto}
            errors={nameErr}
            placeholder={auto}
            description={t("field.nameDesc")}
            onChange={setName}
          />
          <SelectField<Proto>
            label={t("rule.proto")}
            value={proto}
            items={{ tcp: t("net.tcp"), udp: t("net.udp") }}
            description={t("wizard.protoDesc")}
            onChange={setProto}
          />
        </div>
        {channels ? (
          <Checkbox
            className={CHECKBOX_RING}
            label={t("wizard.notify")}
            checked={notify}
            onCheckedChange={(on) => setNotify(on === true)}
          />
        ) : (
          <p className="text-xs text-kumo-subtle">{t("wizard.noChannel")}</p>
        )}
        </fieldset>
        <Actions form={form} fields={FIELDS} onBack={onBack}>
          <Button variant="secondary" disabled={form.saving} onClick={() => onOpenEditor(rule)}>
            {t("wizard.more")}
          </Button>
          <Button variant="primary" loading={form.saving} disabled={form.saving} onClick={() => void form.create(rule)}>
            {t("apps.createRule")}
          </Button>
        </Actions>
      </div>
    </Screen>
  );
}
