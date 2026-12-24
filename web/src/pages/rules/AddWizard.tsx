// The add wizard: a rule starts with what to reach from the internet. An app
// brings its own port sync; anything else is a device and a port. The Lucky
// import and the blank rule are the expert entries.
import { useState } from "react";
import { Button } from "@cloudflare/kumo/components/button";
import { useApp } from "../../app/context";
import { newRule } from "../../core/config";
import type { AppType, Rule } from "../../core/types";
import { AddApp } from "./AddApp";
import { AddDevice } from "./AddDevice";
import { Choice, Screen } from "./AddScreen";
import { LuckyImport } from "./LuckyImport";

export interface AddWizardProps {
  /** Leave the wizard; `created` is the ID of a rule it saved. */
  onClose: (created?: string) => void;
  /** Continue in the full rule editor with this unsaved draft. */
  onOpenEditor: (draft: Rule) => void;
}

/** Listed in the order people ask for them. */
const APPS: AppType[] = ["qbittorrent", "downloadstation", "plex"];

export function AddWizard({ onClose, onOpenEditor }: AddWizardProps) {
  const { config, t } = useApp();
  const [path, setPath] = useState<AppType | "device" | "lucky" | null>(null);
  if (!config) return null;
  const back = () => setPath(null);
  if (path === "lucky") return <LuckyImport onBack={back} onClose={onClose} />;
  if (path === "device") return <AddDevice config={config} onBack={back} onClose={onClose} onOpenEditor={onOpenEditor} />;
  if (path) return <AddApp config={config} type={path} onBack={back} onClose={onClose} />;
  return (
    <Screen title={t("wizard.title")} description={t("wizard.ask")} onCancel={onClose}>
      <div className="grid gap-3 @md:grid-cols-2">
        {APPS.map((type) => (
          <Choice key={type} title={t(`apps.type.${type}`)} description={t(`wizard.${type}`)} onClick={() => setPath(type)} />
        ))}
        <Choice title={t("wizard.device")} description={t("wizard.deviceDesc")} onClick={() => setPath("device")} />
      </div>
      <div className="flex flex-wrap items-center gap-2">
        <Button size="sm" variant="secondary" onClick={() => setPath("lucky")}>
          {t("lucky.open")}
        </Button>
        <Button size="sm" variant="secondary" onClick={() => onOpenEditor(newRule(config))}>
          {t("wizard.blank")}
        </Button>
      </div>
    </Screen>
  );
}
