import { formatDay } from "./time";
import type { MeetingAudio, RecordingMode, Retention } from "./types";

export const RECORDING_MODES: readonly RecordingMode[] = ["recoverable", "memory_only"];

/** A mode as a choice, before the recording. */
export const MODE_LABEL: Record<RecordingMode, string> = {
  recoverable: "Keep audio for recovery",
  memory_only: "Keep no audio",
};

/** A mode as a status, during the recording. */
export const RECORDING_STATUS: Record<RecordingMode, string> = {
  recoverable: "Audio kept for recovery",
  memory_only: "No audio kept",
};

/** What choosing `mode` costs the user, in a few words that follow `MODE_LABEL`. */
export function modeHint(mode: RecordingMode, retention: Retention): string {
  switch (mode) {
    case "recoverable":
      return retention.kind === "forever" ? "kept until you delete it" : `deleted after ${days(retention.days)}`;
    case "memory_only":
      return "you can’t rebuild the transcript, and a crash loses the last words";
  }
}

export function audioLabel(audio: MeetingAudio, nowMs: number): string {
  switch (audio.state) {
    case "none":
      return "No audio yet";
    case "kept":
      if (audio.deleteAfterMs === null) return "Audio kept";
      // The sweep runs at least once an hour, so a passed time means the audio goes soon.
      if (audio.deleteAfterMs <= nowMs) return "Audio will be deleted soon";
      return `Audio kept until ${formatDay(audio.deleteAfterMs, nowMs)}`;
    case "deleted":
      return `Audio deleted ${formatDay(audio.atMs, nowMs)}`;
    case "not_kept":
      return "No audio kept";
  }
}

export function interruptedHint(audio: MeetingAudio): string {
  const ended = "The recording ended unexpectedly.";
  switch (audio.state) {
    case "kept":
      return `${ended} The audio is kept, so you can rebuild the transcript to recover the last words.`;
    case "deleted":
      return `${ended} Its audio is deleted, so the transcript can’t be rebuilt.`;
    case "not_kept":
      return `${ended} No audio was kept, so words that were not yet transcribed are lost.`;
    case "none":
      return ended;
  }
}

export function retentionLabel(retention: Retention): string {
  return retention.kind === "forever" ? "Keep until I delete it" : days(retention.days);
}

export function retentionKey(retention: Retention): string {
  return retention.kind === "forever" ? "forever" : String(retention.days);
}

/** The retention choices, plus `current` when it is none of them, so that the select never shows a wrong value. */
export function retentionChoices(current: Retention): Retention[] {
  const counts = new Set([1, 7, 30]);
  if (current.kind === "days") counts.add(current.days);
  const byDays = [...counts].sort((a, b) => a - b).map((n): Retention => ({ kind: "days", days: n }));
  return [...byDays, { kind: "forever" }];
}

function days(n: number): string {
  return n === 1 ? "1 day" : `${n} days`;
}
