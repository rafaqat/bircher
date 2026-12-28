import { formatClock } from "./time";
import type { Gap, MeetingState, Pause, PauseReason, Segment, Sleep } from "./types";

/** What a running capture does now. */
export type RecordingStatus = "recording" | PauseReason;

export const PAUSE_REASONS: readonly PauseReason[] = ["paused", "private"];

export const STATUS_LABEL: Record<RecordingStatus, string> = {
  recording: "Recording",
  paused: "Paused",
  private: "Off the record",
};

/** The button that starts a span with this reason. */
export const PAUSE_ACTION: Record<PauseReason, string> = {
  paused: "Pause",
  private: "Off the record",
};

/** What is true during a span, whatever its reason. */
export const SPAN_NOTE = "Nothing is recorded or transcribed until you resume.";

/** Null when the meeting does not record. */
export function recordingStatus(state: MeetingState, pause: Pause | null): RecordingStatus | null {
  return state === "recording" ? (pause?.reason ?? "recording") : null;
}

/** The time next to the status: the meeting clock while recording, the span's own length during a span. */
export function statusClockS(pause: Pause | null, elapsedS: number): number {
  return pause ? Math.max(0, elapsedS - pause.sinceS) : elapsedS;
}

/** For example "Paused since 0:05", for the open span at the end of the transcript. */
export function openSpanText(pause: Pause): string {
  return `${STATUS_LABEL[pause.reason]} since ${formatClock(pause.sinceS)}`;
}

export type TranscriptRow =
  | { kind: "segment"; at: number; segment: Segment }
  | { kind: "gap"; at: number; key: string; gap: Gap }
  | { kind: "span"; at: number; key: string; reason: PauseReason; text: string }
  | { kind: "sleep"; at: number; key: string; text: string };

/** For example "Mac asleep for 1:35". A sleep of more than 5 minutes ends the recording. */
export function sleepText(sleep: Sleep): string {
  return sleep.ended
    ? "Mac asleep for more than 5 minutes. The sleep ended the recording."
    : `Mac asleep for ${formatClock(sleep.sleptS)}`;
}

function isPauseReason(reason: Gap["reason"]): reason is PauseReason {
  return reason === "paused" || reason === "private";
}

/**
 * Segments, sleeps, device gaps and spans in time order. A span leaves one gap per track, so they merge into one row.
 * The mic gap ends 0.5 s after the resume (docs/capture-protocol.md), so the row ends with the earliest gap. A sleep
 * sorts before the restart gaps that start at the same time, because it caused them.
 */
export function transcriptRows(segments: Segment[], gaps: Gap[], sleeps: Sleep[]): TranscriptRow[] {
  const rows: TranscriptRow[] = segments.map((segment) => ({ kind: "segment", at: segment.startS, segment }));
  sleeps.forEach((sleep, i) => rows.push({ kind: "sleep", at: sleep.atS, key: `sleep-${i}`, text: sleepText(sleep) }));
  const spans = new Map<string, { reason: PauseReason; startS: number; endS: number }>();
  gaps.forEach((gap, i) => {
    const { reason } = gap;
    if (!isPauseReason(reason)) {
      rows.push({ kind: "gap", at: gap.startS, key: `gap-${i}`, gap });
      return;
    }
    const key = `span-${reason}-${gap.startS}`;
    const endS = Math.min(gap.endS, spans.get(key)?.endS ?? Infinity);
    spans.set(key, { reason, startS: gap.startS, endS });
  });
  for (const [key, { reason, startS, endS }] of spans) {
    const text = `${STATUS_LABEL[reason]} · ${formatClock(startS)} to ${formatClock(endS)}`;
    rows.push({ kind: "span", at: startS, key, reason, text });
  }
  return rows.sort((a, b) => a.at - b.at);
}
