// The add wizard: how a new rule starts. This is the contract and its two
// expert entries; the guided paths (an app, a device on the LAN) come next.
// The entries keep `wizard.blank` and `lucky.open` as their names.
import { useState } from "react";
import { Button } from "@cloudflare/kumo/components/button";
import { useApp } from "../../app/context";
import { SectionCard } from "../../components/SectionCard";
import { newRule } from "../../core/config";
import type { Rule } from "../../core/types";
import { LuckyImport } from "./LuckyImport";

export interface AddWizardProps {
  /** Leave the wizard; `created` is the ID of a rule it saved. */
  onClose: (created?: string) => void;
  /** Continue in the full rule editor with this unsaved draft. */
  onOpenEditor: (draft: Rule) => void;
}

export function AddWizard({ onClose, onOpenEditor }: AddWizardProps) {
  const { config, t } = useApp();
  const [lucky, setLucky] = useState(false);
  if (!config) return null;
  if (lucky) return <LuckyImport onClose={() => setLucky(false)} />;
  return (
    <SectionCard
      title={t("wizard.title")}
      action={
        <Button size="sm" variant="secondary" onClick={() => onClose()}>
          {t("common.cancel")}
        </Button>
      }
    >
      <div className="flex flex-wrap items-center gap-2">
        <Button variant="secondary" onClick={() => onOpenEditor(newRule(config))}>
          {t("wizard.blank")}
        </Button>
        <Button variant="secondary" onClick={() => setLucky(true)}>
          {t("lucky.open")}
        </Button>
      </div>
    </SectionCard>
  );
}
