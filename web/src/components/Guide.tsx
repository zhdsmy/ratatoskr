// Numbered setup steps with a status badge per step (softcenter-design
// references/guide.md). A step's badge appears once a check has reported it.
import type { ReactNode } from "react";
import { Badge } from "@cloudflare/kumo/components/badge";
import type { BadgeVariant } from "../core/format";

export interface GuideStep {
  key: string;
  title: ReactNode;
  body?: ReactNode;
  /** Status badge next to the title; omitted before a check. */
  badge?: { variant: BadgeVariant; label: string };
  /** Check details under the body. */
  detail?: ReactNode;
}

export function Guide({ steps, label }: { steps: GuideStep[]; label: string }) {
  return (
    <ol aria-label={label} className="grid gap-4">
      {steps.map((step, i) => (
        <li key={step.key} className="grid grid-cols-[1.5rem_minmax(0,1fr)] items-start gap-x-3">
          <span
            aria-hidden
            className="flex size-6 items-center justify-center rounded-full border border-kumo-line bg-kumo-recessed text-xs font-medium text-kumo-subtle tabular-nums"
          >
            {i + 1}
          </span>
          <div className="grid min-w-0 gap-1">
            <div className="flex min-h-6 flex-wrap items-center gap-2">
              <span className="text-sm font-medium text-kumo-strong">{step.title}</span>
              {step.badge && <Badge variant={step.badge.variant}>{step.badge.label}</Badge>}
            </div>
            {step.body && <div className="text-sm text-kumo-subtle">{step.body}</div>}
            {step.detail}
          </div>
        </li>
      ))}
    </ol>
  );
}
