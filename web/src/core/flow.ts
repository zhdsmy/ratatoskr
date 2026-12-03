// Replay timing of the flow diagram (PLAN §4.8 "流程图"). Pure, so the unit
// tests can check it without a browser.
import type { EventRecord, StepResult } from "./types";

/** Lead-in on the STUN → address segment before the first step. */
export const REPLAY_LEAD_MS = 600;
/** The shortest time a step is shown. */
export const REPLAY_STEP_MS = 500;
/** Recorded times above this total are scaled down to it. */
export const REPLAY_FIT_MS = 6000;
/** How long the finished replay stays before the diagram returns to now. */
export const REPLAY_HOLD_MS = 1500;

/** Events from before 0.4.0 have no stages and cannot be replayed. */
export function canReplay(event: EventRecord | null): event is EventRecord {
  return event !== null && event.steps.every((s) => !!s.stage);
}

/** How long the replay shows each step: its recorded time, scaled to fit, at least REPLAY_STEP_MS. */
export function replayDurations(steps: StepResult[]): number[] {
  const ms = steps.map((s) => Math.max(0, s.ms || 0));
  const total = ms.reduce((a, b) => a + b, 0);
  const scale = total > REPLAY_FIT_MS ? REPLAY_FIT_MS / total : 1;
  return ms.map((m) => Math.max(REPLAY_STEP_MS, Math.round(m * scale)));
}

/**
 * The replay position `elapsed` ms after the start: -1 during the lead-in,
 * then the index of the step running, then `durations.length` while the
 * finished replay holds; null once it is over.
 */
export function replayCursor(durations: number[], elapsed: number): number | null {
  let t = elapsed - REPLAY_LEAD_MS;
  if (t < 0) return -1;
  for (let i = 0; i < durations.length; i++) {
    if (t < durations[i]) return i;
    t -= durations[i];
  }
  return t < REPLAY_HOLD_MS ? durations.length : null;
}
