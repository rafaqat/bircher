import { expect, test } from "vitest";

import { enhanceStatus, shownSegments, sourceChips, sourcesOf } from "./enhanced";
import type { Citation, Job, LanguageModelStatus, Segment } from "./types";

const segment = (id: string, track: Segment["track"], startS: number, endS: number): Segment => ({
  id,
  track,
  startS,
  endS,
  text: id,
  words: [],
  speaker: null,
  closed: true,
});

const cited = (blockId: string, segmentId: string, track: Segment["track"], startS: number, endS: number): Citation => ({
  blockId,
  kind: "segment",
  segmentId,
  track,
  startS,
  endS,
  text: "said",
});

const fromNote = (blockId: string, noteBlockId: string): Citation => ({
  blockId,
  kind: "note",
  noteRevisionId: 1,
  noteBlockId,
  text: "typed",
});

test("a block shows the cited segments, and after a rebuild the segments at the same time on the same track", () => {
  const citations = [
    cited("e_1", "old_b", "system", 11, 14.7),
    cited("e_1", "seg_a", "system", 1, 5),
    cited("e_2", "old_c", "mic", 16.5, 19.4),
    cited("e_3", "old_d", "system", 90, 95),
    fromNote("e_4", "b1"),
  ];
  const onScreen = [
    segment("seg_a", "system", 1, 5),
    segment("mic_same_time", "mic", 11, 14),
    segment("new_b1", "system", 10.5, 11.5),
    segment("new_b2", "system", 11.5, 15),
    segment("new_c", "mic", 16.4, 19.5),
  ];
  expect([...shownSegments(citations, onScreen)]).toEqual([
    ["e_1", ["seg_a", "new_b2"]],
    ["e_2", ["new_c"]],
  ]);
});

test("a chip gives the time of the first passage, or says that the source is a typed note", () => {
  const citations = [
    cited("e_1", "s2", "system", 75, 80),
    cited("e_1", "s1", "system", 21, 25),
    fromNote("e_1", "b1"),
    fromNote("e_2", "b1"),
    cited("e_3", "s3", "mic", 3, 4),
  ];
  expect([...sourceChips(citations)]).toEqual([
    ["e_1", "0:21 +2"],
    ["e_2", "note"],
    ["e_3", "0:03"],
  ]);
  expect(sourcesOf(citations, "e_1")).toEqual([{ segment: "s2" }, { segment: "s1" }, { note: "b1" }]);
  expect(sourcesOf(citations, "e_9")).toEqual([]);
});

const job = (state: Job["state"], attempts = 1, error: string | null = null): Job => ({
  id: 4,
  meetingId: "m1",
  kind: "enhance",
  state,
  attempts,
  error,
  createdAtMs: 1,
  startedAtMs: 2,
  finishedAtMs: null,
  progress: null,
  version: 1,
});

const model = (over: Partial<LanguageModelStatus>): LanguageModelStatus =>
  ({ supported: true, usableRevision: "rev", ...over }) as LanguageModelStatus;

test("the status says what runs, or why a note cannot start", () => {
  const ready = { job: null, meetingState: "stopped" as const, hasText: true, model: model({}), recordingRuns: false };
  expect(enhanceStatus(ready)).toEqual({ kind: "idle", blocked: null, failed: null });
  expect(enhanceStatus({ ...ready, job: job("queued", 0) })).toEqual({
    kind: "working",
    text: "Waiting to start…",
    progress: null,
  });
  // Another meeting records: the core holds the job until that recording ends.
  expect(enhanceStatus({ ...ready, job: job("queued", 0), recordingRuns: true })).toEqual({
    kind: "working",
    text: "The note waits for the end of the recording. The speech models work first.",
    progress: null,
  });
  expect(enhanceStatus({ ...ready, job: job("running") })).toEqual({
    kind: "working",
    text: "The model reads the transcript and writes the note. This takes a few minutes.",
    progress: null,
  });
  // A meeting with one part shows no count.
  expect(enhanceStatus({ ...ready, job: { ...job("running"), progress: { done: 0, of: 1 } } })).toMatchObject({
    progress: null,
  });
  expect(enhanceStatus({ ...ready, job: { ...job("running"), progress: { done: 2, of: 7 } } })).toEqual({
    kind: "working",
    text: "The model reads part 3 of 7 of the transcript. Each part takes one to five minutes.",
    progress: { done: 2, of: 7 },
  });
  // The last part has its answer, and the core writes the note.
  expect(enhanceStatus({ ...ready, job: { ...job("running"), progress: { done: 7, of: 7 } } })).toMatchObject({
    text: "The model reads part 7 of 7 of the transcript. Each part takes one to five minutes.",
  });
  expect(enhanceStatus({ ...ready, job: job("running", 2) })).toEqual({
    kind: "working",
    text: "The model reads the transcript and writes the note. This takes a few minutes. Bircher stopped during the first attempt, so this is the second.",
    progress: null,
  });
  expect(enhanceStatus({ ...ready, job: job("done") })).toEqual({ kind: "idle", blocked: null, failed: null });
  expect(enhanceStatus({ ...ready, job: job("failed", 1, "language model: the model program stopped") })).toEqual({
    kind: "idle",
    blocked: null,
    failed: "language model: the model program stopped",
  });
  expect(enhanceStatus({ ...ready, meetingState: "recording" }).kind === "idle").toBe(true);
  expect(enhanceStatus({ ...ready, meetingState: "recording" })).toMatchObject({ blocked: "Stop the recording first." });
  expect(enhanceStatus({ ...ready, hasText: false })).toMatchObject({
    blocked: "The meeting has no transcript and no notes yet.",
  });
  expect(enhanceStatus({ ...ready, model: model({ usableRevision: null }) })).toMatchObject({
    blocked: "Download the notes model first: open “Notes model” in the sidebar.",
  });
  expect(enhanceStatus({ ...ready, model: model({ supported: false, usableRevision: null }) })).toMatchObject({
    blocked: "The notes model does not run on this Mac.",
  });
  // The status of the model is not known yet: the core gives the reason if the job cannot run.
  expect(enhanceStatus({ ...ready, model: null })).toEqual({ kind: "idle", blocked: null, failed: null });
});
