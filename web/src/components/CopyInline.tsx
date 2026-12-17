// Adapted from bifrost (MIT): web/src/components/CopyInline.tsx.
// Clipboard components backed by copyText(), so copying also works over plain HTTP
// router origins without navigator.clipboard and tooltips stay inside the Shadow DOM.
import { useEffect, useRef, useState } from "react";
import { CheckIcon } from "@phosphor-icons/react/dist/csr/Check";
import { CopyIcon } from "@phosphor-icons/react/dist/csr/Copy";
import { CopySimpleIcon } from "@phosphor-icons/react/dist/csr/CopySimple";
import { Button } from "@cloudflare/kumo/components/button";
import { Tooltip } from "@cloudflare/kumo/components/tooltip";
import { copyText } from "../core/clipboard";
import { useApp } from "../app/context";

export function useCopy(text: string) {
  const { notify, t } = useApp();
  const [copied, setCopied] = useState(false);
  const timerRef = useRef<ReturnType<typeof setTimeout> | null>(null);

  const mountedRef = useRef(false);
  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      if (timerRef.current !== null) clearTimeout(timerRef.current);
    };
  }, []);

  async function handleCopy() {
    const ok = await copyText(text);
    if (!mountedRef.current) return;
    if (!ok) {
      notify({ title: t("common.copyFailed"), variant: "error" });
      return;
    }
    if (timerRef.current !== null) clearTimeout(timerRef.current);
    setCopied(true);
    timerRef.current = setTimeout(() => {
      setCopied(false);
      timerRef.current = null;
    }, 1500);
  }
  return { copied, handleCopy };
}

/**
 * A value shown in full (it wraps, never truncates) with an always-visible
 * copy button. The button's name says which item and value it copies.
 */
export function CopyInline({
  value,
  label,
  small = false,
}: {
  value: string;
  /** What the value is, e.g. the rule name and "public address". */
  label?: string;
  // 12 px text for dense tables.
  small?: boolean;
}) {
  const { t } = useApp();
  const { copied, handleCopy } = useCopy(value);
  const name = label ? t("common.copyLabelled", { label, value }) : t("common.copyValue", { value });

  return (
    <span className="inline-flex max-w-full min-w-0 items-center gap-1 align-middle">
      <span
        data-raw-value="true"
        className={`min-w-0 font-mono break-all ${small ? "text-xs" : "text-sm"} text-kumo-default`}
      >
        {value}
      </span>
      <Button
        size="sm"
        variant="ghost"
        shape="square"
        aria-label={name}
        // A 36 px touch target without changing the line height.
        className="relative shrink-0 after:absolute after:-inset-[5px] after:content-['']"
        onClick={() => {
          void handleCopy();
        }}
      >
        {copied ? (
          <CheckIcon size={14} aria-hidden className="text-kumo-success" />
        ) : (
          <CopySimpleIcon size={14} aria-hidden className="text-kumo-subtle" />
        )}
      </Button>
      <span className="sr-only" aria-live="polite">
        {copied ? t("common.copied") : ""}
      </span>
    </span>
  );
}

export function CopyField({ text }: { text: string }) {
  const { overlays, t } = useApp();
  const { copied, handleCopy } = useCopy(text);

  return (
    <div className="flex items-center overflow-hidden rounded-lg border border-kumo-line bg-kumo-base font-mono text-xs">
      <span data-raw-value="true" className="min-w-0 flex-1 truncate ps-3 pe-2 text-kumo-default">
        {text}
      </span>
      <Tooltip asChild container={overlays} content={copied ? t("common.copied") : t("common.copy")}>
        <Button
          size="sm"
          variant="ghost"
          className="shrink-0 rounded-none border-l border-kumo-line px-2.5"
          aria-label={t("common.copyAction")}
          onClick={() => {
            void handleCopy();
          }}
        >
          {copied ? (
            <CheckIcon size={14} aria-hidden className="text-kumo-success" />
          ) : (
            <CopyIcon size={14} aria-hidden />
          )}
        </Button>
      </Tooltip>
      <span className="sr-only" aria-live="polite">
        {copied ? t("common.copied") : ""}
      </span>
    </div>
  );
}
