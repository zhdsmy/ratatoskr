import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { ArrowsClockwiseIcon } from "@phosphor-icons/react/dist/csr/ArrowsClockwise";
import { CheckIcon } from "@phosphor-icons/react/dist/csr/Check";
import { CopyIcon } from "@phosphor-icons/react/dist/csr/Copy";
import { Badge } from "@cloudflare/kumo/components/badge";
import { Banner } from "@cloudflare/kumo/components/banner";
import { Button } from "@cloudflare/kumo/components/button";
import { Loader } from "@cloudflare/kumo/components/loader";
import { useApp } from "../app/context";
import { LevelBadge } from "../components/Bits";
import { useCopy } from "../components/CopyInline";
import { NumberField, SelectField } from "../components/Fields";
import { DetailItem, DetailList, SectionCard } from "../components/SectionCard";
import { translateOr } from "../i18n";
import { timezoneLabel } from "../core/format";
import type { Check, NatReport, Proto } from "../core/types";

function Running({ label }: { label: string }) {
  const { t } = useApp();
  return (
    <div className="flex items-center gap-2 rounded-lg border border-kumo-line bg-kumo-recessed px-3 py-2 text-sm text-kumo-default">
      <Loader size="sm" aria-label={t("common.loadingAction")} />
      <span>{label}</span>
    </div>
  );
}

function DoctorCard() {
  const { lang, call, t, tError } = useApp();
  const [checks, setChecks] = useState<Check[] | null>(null);
  const [running, setRunning] = useState(false);
  const [error, setError] = useState<string | null>(null);

  async function run() {
    setRunning(true);
    setError(null);
    // A new run replaces the last one; a failed run never shows old results as current.
    setChecks(null);
    try {
      setChecks(await call<Check[]>("doctor", undefined, { async: true, timeoutMs: 120_000 }));
    } catch (e) {
      setError(tError(e));
    } finally {
      setRunning(false);
    }
  }

  return (
    <SectionCard
      title={t("diag.doctor")}
      description={t("diag.doctorDesc")}
      action={
        <Button variant="primary" loading={running} disabled={running} onClick={() => void run()}>
          {t("diag.doctorRun")}
        </Button>
      }
    >
      {running && <Running label={t("diag.running")} />}
      {error && <Banner variant="error" role="alert" size="sm" title={error} />}
      {checks ? (
        <ul className="grid divide-y divide-kumo-line rounded-lg border border-kumo-line">
          {checks.map((c, i) => (
            <li key={c.name + i} className="flex flex-wrap items-center justify-between gap-x-4 gap-y-1 px-3 py-2.5">
              <div className="grid min-w-0 flex-1 gap-0.5">
                <span className="text-sm font-medium text-kumo-strong">{translateOr(lang, "check", c.name)}</span>
                {c.detail && (
                  <span data-raw-value="true" className="text-xs break-all text-kumo-subtle">
                    {c.detail}
                  </span>
                )}
              </div>
              <LevelBadge level={c.level} />
            </li>
          ))}
        </ul>
      ) : (
        !running && !error && <p className="text-sm text-kumo-subtle">{t("diag.doctorEmpty")}</p>
      )}
    </SectionCard>
  );
}

function NatCard() {
  const { lang, call, t, tError } = useApp();
  const [proto, setProto] = useState<Proto>("udp");
  const [port, setPort] = useState(0);
  const [report, setReport] = useState<NatReport | null>(null);
  const [running, setRunning] = useState(false);
  const [error, setError] = useState<string | null>(null);

  async function run() {
    setRunning(true);
    setError(null);
    setReport(null);
    try {
      setReport(await call<NatReport>("nat_check", { proto, port }, { async: true, timeoutMs: 180_000 }));
    } catch (e) {
      setError(tError(e));
    } finally {
      setRunning(false);
    }
  }

  return (
    <SectionCard title={t("diag.nat")} description={t("diag.natDesc")}>
      {/* The button lines up with the controls; the port note sits under the port field. */}
      <div className="grid items-end gap-x-4 gap-y-4 @lg:grid-cols-[10rem_10rem_auto] @lg:gap-y-1.5">
        <SelectField<Proto>
          label={t("rule.proto")}
          value={proto}
          items={{ udp: "UDP", tcp: "TCP" }}
          onChange={setProto}
        />
        <NumberField label={t("diag.natPort")} min={0} max={65535} value={port} onChange={setPort} />
        <p className="-mt-2.5 text-xs text-kumo-subtle @lg:col-start-2 @lg:row-start-2 @lg:mt-0">{t("diag.natPortDesc")}</p>
        <span className="@lg:col-start-3 @lg:row-start-1">
          <Button
            variant="primary"
            loading={running}
            disabled={running || !Number.isInteger(port)}
            onClick={() => void run()}
          >
            {t("diag.natRun")}
          </Button>
        </span>
      </div>
      {running && <Running label={t("diag.natRunning")} />}
      {error && <Banner variant="error" role="alert" size="sm" title={error} />}
      {report && (
        <div className="grid gap-4">
          <DetailList>
            <DetailItem label={t("diag.natType")}>
              <Badge variant={report.nat_type === 0 ? "secondary" : report.nat_type === 4 ? "warning" : "success"}>
                {translateOr(lang, "nat.type", String(report.nat_type))}
              </Badge>
            </DetailItem>
            <DetailItem label={t("diag.natMapped")}>
              <span data-raw-value="true" className="font-mono">{report.mapped ?? "—"}</span>
            </DetailItem>
            <DetailItem label={t("diag.natMapping")}>{translateOr(lang, "nat.mapping", report.mapping)}</DetailItem>
            <DetailItem label={t("diag.natFiltering")}>
              {report.proto === "udp" ? translateOr(lang, "nat.filtering", report.filtering) : t("diag.natTcpNoFilter")}
              {report.filtering_detail && (
                <span data-raw-value="true" lang="zh-CN" className="block text-xs text-kumo-subtle">
                  {report.filtering_detail}
                </span>
              )}
            </DetailItem>
            <DetailItem label={t("diag.natLocal")}>
              <span className="tabular-nums">
                {report.proto.toUpperCase()} · {report.local_port || t("diag.natRandom")}
              </span>
            </DetailItem>
          </DetailList>
          {report.summary && (
            <Banner variant="secondary" size="sm" description={<span data-raw-value="true">{report.summary}</span>} />
          )}
          {report.answers.length > 0 && (
            <div className="grid gap-2">
              <h3 className="text-xs font-medium text-kumo-subtle">{t("diag.natAnswers")}</h3>
              <ul className="grid divide-y divide-kumo-line rounded-lg border border-kumo-line text-xs">
                {report.answers.map(([server, answer], i) => (
                  <li key={server + i} className="grid gap-0.5 px-3 py-2 @md:grid-cols-[minmax(0,1fr)_minmax(0,1fr)] @md:gap-4">
                    <span data-raw-value="true" className="truncate font-mono text-kumo-default" title={server}>
                      {server}
                    </span>
                    <span data-raw-value="true" className="font-mono break-all text-kumo-subtle">
                      {answer}
                    </span>
                  </li>
                ))}
              </ul>
            </div>
          )}
        </div>
      )}
    </SectionCard>
  );
}

/** Within this many pixels of the end counts as reading the newest lines. */
const NEAR_END = 24;

function LogsCard() {
  const { call, t, tError } = useApp();
  const [lines, setLines] = useState<string[]>([]);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [atEnd, setAtEnd] = useState(true);
  const box = useRef<HTMLPreElement>(null);
  // The first load opens at the newest line; a refresh follows only a reader already there.
  const follow = useRef(true);
  const text = lines.join("\n");
  const { copied, handleCopy } = useCopy(text);

  const load = useCallback(async () => {
    setLoading(true);
    setError(null);
    try {
      const reply = await call<{ lines: string[] }>("logs", { lines: 500 });
      setLines(reply.lines);
    } catch (e) {
      setError(tError(e));
    } finally {
      setLoading(false);
    }
  }, [call, tError]);

  useEffect(() => {
    void load();
  }, [load]);

  const toEnd = () => {
    const el = box.current;
    if (el) el.scrollTop = el.scrollHeight;
  };
  useLayoutEffect(() => {
    if (follow.current) toEnd();
  }, [lines]);

  return (
    <SectionCard
      title={t("diag.logs")}
      description={t("diag.logsDesc")}
      action={
        <>
          <Button size="sm" variant="secondary" loading={loading} disabled={loading} onClick={() => void load()}>
            <ArrowsClockwiseIcon size={14} aria-hidden />
            {t("common.refresh")}
          </Button>
          <Button size="sm" variant="secondary" disabled={!text} onClick={() => void handleCopy()}>
            {copied ? <CheckIcon size={14} aria-hidden /> : <CopyIcon size={14} aria-hidden />}
            {copied ? t("common.copied") : t("diag.logsCopy")}
          </Button>
        </>
      }
    >
      {error && <Banner variant="error" role="alert" size="sm" title={error} />}
      <div className="grid gap-1.5">
        <span className="flex flex-wrap items-center justify-between gap-2 text-xs text-kumo-subtle">
          <span>{t("diag.logsUtc", { tz: timezoneLabel() })}</span>
          {!atEnd && text && (
            <Button
              size="sm"
              variant="ghost"
              onClick={() => {
                follow.current = true;
                setAtEnd(true);
                toEnd();
              }}
            >
              {t("diag.logsLatest")}
            </Button>
          )}
        </span>
        <pre
          ref={box}
          role="log"
          tabIndex={0}
          data-raw-value="true"
          onScroll={(e) => {
            const el = e.currentTarget;
            const end = el.scrollHeight - el.scrollTop - el.clientHeight <= NEAR_END;
            follow.current = end;
            setAtEnd(end);
          }}
          className="max-h-72 overflow-auto rounded-lg border border-kumo-line bg-kumo-recessed p-3 font-mono text-xs leading-relaxed break-all whitespace-pre-wrap text-kumo-default"
        >
          {text || t("diag.logsEmpty")}
        </pre>
      </div>
    </SectionCard>
  );
}

export function DiagnosticsPage() {
  return (
    <div className="grid gap-4">
      <DoctorCard />
      <NatCard />
      <LogsCard />
    </div>
  );
}
