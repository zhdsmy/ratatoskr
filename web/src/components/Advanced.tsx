// A folded group of rarely changed settings or details: a title, one line
// that says what is inside, and Expand/Collapse. Every page folds its
// advanced parts with this, so they look and behave the same.
import { useId, useState, type ReactNode } from "react";
import { Button } from "@cloudflare/kumo/components/button";
import { useApp } from "../app/context";

export function Advanced({
  title,
  summary,
  open: controlled,
  onOpenChange,
  defaultOpen = false,
  forceOpen = false,
  children,
}: {
  title: string;
  /** One line under the title, e.g. the values in use; shown open or closed. */
  summary?: ReactNode;
  /** Set to control it from outside; leave out and it keeps its own state. */
  open?: boolean;
  onOpenChange?: (open: boolean) => void;
  defaultOpen?: boolean;
  /** Something inside must be fixed before going on (a refused field): it stays open until that is gone. */
  forceOpen?: boolean;
  children: ReactNode;
}) {
  const { t } = useApp();
  const [own, setOwn] = useState(defaultOpen);
  const id = useId();
  const shown = (controlled ?? own) || forceOpen;
  const label = shown ? t("common.collapse") : t("common.expand");
  return (
    <div className="grid min-w-0 gap-3 rounded-lg border border-kumo-line p-3">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <span className="grid min-w-0 gap-0.5">
          <span className="text-sm font-medium text-kumo-strong">{title}</span>
          {summary && <span className="text-xs text-kumo-subtle">{summary}</span>}
        </span>
        <Button
          size="sm"
          variant="secondary"
          // Named with its title: a page may hold several of these.
          aria-label={`${label} ${title}`}
          aria-expanded={shown}
          aria-controls={shown ? id : undefined}
          // Closing would hide what must be fixed.
          disabled={forceOpen}
          onClick={() => {
            setOwn(!shown);
            onOpenChange?.(!shown);
          }}
        >
          {label}
        </Button>
      </div>
      {shown && (
        <div id={id} className="grid min-w-0 gap-4">
          {children}
        </div>
      )}
    </div>
  );
}
