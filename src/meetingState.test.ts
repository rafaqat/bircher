import { expect, test } from "vitest";

import recorded from "../fixtures/meeting-detail.json";
import { fromDetail, reduce } from "./meetingState";
import type { Job, MeetingDetail } from "./types";

const detail = recorded as unknown as MeetingDetail;

const job = (id: number, state: Job["state"], version: number): Job => ({
  id,
  meetingId: detail.meeting.id,
  kind: "enhance",
  state,
  attempts: 1,
  error: null,
  createdAtMs: 1,
  startedAtMs: null,
  finishedAtMs: null,
  progress: null,
  version,
});

test("a late report of a job does not replace a newer one, and a job can go back to the queue", () => {
  let view = fromDetail(detail);
  expect(view.enhanceJob).toBeNull();
  const report = (reported: Job) => {
    view = reduce(view, { type: "job", job: reported });
    return view.enhanceJob;
  };
  expect(report(job(4, "queued", 0))).toEqual(job(4, "queued", 0));
  expect(report(job(4, "running", 1))).toEqual(job(4, "running", 1));
  // The answer of `enhance_notes` comes after the first events.
  expect(report(job(4, "queued", 0))).toEqual(job(4, "running", 1));
  // `get_meeting` read the job before the last event.
  view = reduce(view, { type: "loaded", detail: { ...detail, enhanceJob: job(4, "queued", 0) }, overtaken: false });
  expect(view.enhanceJob).toEqual(job(4, "running", 1));
  // The parts of a running job: a late report of an earlier part does not show.
  const part = (done: number): Job => ({ ...job(4, "running", 2 + done), progress: { done, of: 3 } });
  expect(report(part(0))).toEqual(part(0));
  expect(report(part(2))).toEqual(part(2));
  expect(report(part(1))).toEqual(part(2));
  expect(report(job(4, "running", 1))).toEqual(part(2));
  // A recording started: the job is in the queue again, and then it runs again from part 0.
  expect(report(job(4, "queued", 5))).toEqual(job(4, "queued", 5));
  expect(report(part(2))).toEqual(job(4, "queued", 5));
  expect(report(job(4, "running", 6))).toEqual(job(4, "running", 6));
  const again: Job = { ...job(4, "running", 7), progress: { done: 0, of: 3 } };
  expect(report(again)).toEqual(again);
  expect(report(job(4, "done", 11))).toEqual(job(4, "done", 11));
  expect(report(again)).toEqual(job(4, "done", 11));
  // A report of an older job, and the next job.
  expect(report(job(3, "failed", 9))).toEqual(job(4, "done", 11));
  expect(report(job(5, "queued", 0))).toEqual(job(5, "queued", 0));
});

test("the sources of the enhanced note change with an edit, and only when there is a note", () => {
  const citation = { blockId: "e_1", kind: "note" as const, noteRevisionId: 1, noteBlockId: "b1", text: "typed" };
  const none = reduce(fromDetail(detail), { type: "citations", citations: [citation] });
  expect(none.enhanced).toBeNull();
  const revision = { id: 2, number: 2, docJson: { type: "doc" }, blocks: [], createdAtMs: 1 };
  const withNote = fromDetail({ ...detail, enhanced: { revision, template: "talk", citations: [] } });
  expect(reduce(withNote, { type: "citations", citations: [citation] }).enhanced).toEqual({
    revision,
    template: "talk",
    citations: [citation],
  });
});
