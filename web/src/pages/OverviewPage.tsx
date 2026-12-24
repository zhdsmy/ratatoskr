// The home page: whether the plugin works, then the rules. Adding or editing
// a rule takes the place of both until it is done.
import { useCallback, useEffect, useRef, useState } from "react";
import { useApp } from "../app/context";
import type { Issue, Rule } from "../core/types";
import { RuleList, type ListFocus } from "./home/RuleList";
import { StatusCard } from "./home/StatusCard";
import { AddWizard } from "./rules/AddWizard";
import { RuleEditor } from "./rules/RuleEditor";

/** What takes the place of the page: the add wizard, or the editor on a rule. */
type Task = "add" | { rule: Rule; issues?: Issue[] } | null;

export function OverviewPage() {
  const { config, editRequest, runRequest, confirmDiscard } = useApp();
  const [task, setTask] = useState<Task>(null);
  // Open details by rule ID; they survive saves, follow renames and go with deletes.
  const [expanded, setExpanded] = useState<ReadonlySet<string>>(() => new Set());
  const [focus, setFocus] = useState<ListFocus | null>(null);
  const box = useRef<HTMLDivElement>(null);
  // A request from before this page was mounted (a reload mounts it again) is done.
  const seen = useRef({ edit: editRequest?.seq, run: runRequest?.seq });
  const taskKey = task === "add" ? "add" : task?.rule.$key;

  const setOpen = (id: string, open: boolean) =>
    setExpanded((e) => {
      const next = new Set(e);
      if (open) next.add(id);
      else next.delete(id);
      return next;
    });
  /** Back to the list, with the focus on the rule `id` (else on the add button). */
  const close = (id = "") => {
    setTask(null);
    setFocus({ id, record: false });
  };
  const showRecord = (id: string) => {
    setTask(null);
    setOpen(id, true);
    setFocus({ id, record: true });
  };
  /** Leaving unsaved work asks first. */
  const free = () => task === null || confirmDiscard(["rule-editor", "add-wizard"]);

  // Another page or the status card asks for a rule: only a new request counts, not every config reload.
  useEffect(() => {
    if (!editRequest || editRequest.seq === seen.current.edit || !config) return;
    seen.current.edit = editRequest.seq;
    const rule = editRequest.draft ?? config.rules.find((r) => r.id === editRequest.id);
    if (rule && (rule.$key === taskKey || free())) setTask({ rule });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [editRequest?.seq]);
  useEffect(() => {
    if (!runRequest || runRequest.seq === seen.current.run || !config) return;
    seen.current.run = runRequest.seq;
    if (config.rules.some((r) => r.id === runRequest.id) && free()) showRecord(runRequest.id);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [runRequest?.seq]);

  // The button that started a task is gone: its heading takes the focus.
  useEffect(() => {
    const heading = box.current?.querySelector("h2");
    if (!heading || box.current?.contains((heading.getRootNode() as ShadowRoot).activeElement)) return;
    heading.tabIndex = -1;
    heading.focus();
  }, [taskKey]);

  useEffect(() => {
    if (!config) return;
    setExpanded((e) => {
      const next = new Set([...e].filter((id) => config.rules.some((r) => r.id === id)));
      return next.size === e.size ? e : next;
    });
  }, [config]);
  const onFocused = useCallback(() => setFocus(null), []);

  return (
    <div className="grid gap-4">
      {/* Hidden, not gone: a failed switch and the open details stay as they were. */}
      <div hidden={task !== null}>
        <StatusCard />
      </div>
      {task === null ? (
        <RuleList
          expanded={expanded}
          onExpand={setOpen}
          focus={focus}
          onFocused={onFocused}
          onAdd={() => setTask("add")}
          onEdit={(rule, issues) => setTask({ rule, issues })}
        />
      ) : (
        <div ref={box}>
          {task === "add" ? (
            <AddWizard onClose={close} onOpenEditor={(rule) => setTask({ rule })} />
          ) : (
            <RuleEditor
              key={taskKey}
              initial={task.rule}
              initialIssues={task.issues}
              onClose={close}
              onRenamed={(from, to) => {
                if (!expanded.has(from)) return;
                setOpen(from, false);
                setOpen(to, true);
              }}
              onShowRecord={showRecord}
            />
          )}
        </div>
      )}
    </div>
  );
}
