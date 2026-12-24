// The first-run guide, shown in place of the rule list while there are no
// rules: test the network, add a rule, turn the plugin on. The switch itself
// is in the status card.
import { Button } from "@cloudflare/kumo/components/button";
import { useApp } from "../../app/context";
import { Guide } from "../../components/Guide";
import { NetVerdicts, useNetCheck } from "../../components/NetCheck";

/** The wizard takes the guide's place. Left without a rule, the button that opened it has the focus again. */
let left = false;
const refocus = (button: HTMLButtonElement | null) => {
  if (!left || !button) return;
  left = false;
  button.focus();
};

export function Onboarding({
  onAdd,
}: {
  /** Open the add wizard. */
  onAdd: () => void;
}) {
  const { enabled, setTab, t } = useApp();
  const { running, results, run } = useNetCheck();
  return (
    <div className="grid gap-4">
      <p className="text-sm text-kumo-default">{t("onboard.intro")}</p>
      <Guide
        label={t("onboard.title")}
        steps={[
          {
            key: "net",
            title: t("onboard.net"),
            body: t("diag.natDesc"),
            detail: (
              <div className="grid gap-2">
                <NetVerdicts />
                <span className="flex flex-wrap items-center gap-2">
                  <Button variant="secondary" loading={running !== null} disabled={running !== null} onClick={() => void run()}>
                    {t("diag.natRun")}
                  </Button>
                  {results.length > 0 && (
                    <Button size="sm" variant="ghost" onClick={() => setTab("diagnostics")}>
                      {t("jump.diagnostics")}
                    </Button>
                  )}
                </span>
              </div>
            ),
          },
          {
            key: "rule",
            title: t("onboard.rule"),
            body: t("onboard.ruleDesc"),
            detail: (
              <span>
                <Button
                  ref={refocus}
                  variant="primary"
                  onClick={() => {
                    left = true;
                    onAdd();
                  }}
                >
                  {t("wizard.title")}
                </Button>
              </span>
            ),
          },
          {
            key: "enable",
            title: t("onboard.enable"),
            body: t(enabled ? "onboard.enabledDesc" : "wizard.off"),
            badge: { variant: enabled ? "success" : "secondary", label: t(enabled ? "common.enabled" : "onboard.off") },
          },
        ]}
      />
    </div>
  );
}
