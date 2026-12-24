// The first-run guide, shown in place of the rule list while there are no
// rules. This is the contract and a plain empty state; the guide comes next.
import { Button } from "@cloudflare/kumo/components/button";
import { useApp } from "../../app/context";
import { EmptyState } from "../../components/Bits";

export function Onboarding({
  onAdd,
}: {
  /** Open the add wizard. */
  onAdd: () => void;
}) {
  const { t } = useApp();
  return (
    <div className="grid justify-items-center gap-3">
      <EmptyState title={t("rules.empty")} description={t("rules.emptyDesc")} />
      <Button variant="primary" onClick={onAdd}>
        {t("wizard.title")}
      </Button>
    </div>
  );
}
