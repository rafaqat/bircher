import { expect, test } from "vitest";

import { laterNote, lineAsHit, lineLabel, turnNote } from "./chat";
import type { ChatLine } from "./types";

const line = (over: Partial<ChatLine> = {}): ChatLine => ({
  meetingId: "m1",
  meetingTitle: "Launch follow-up",
  meetingAtMs: 0,
  kind: "segment",
  reference: "s3",
  startS: 75,
  who: "Maya",
  text: "We move the launch to April 23.",
  ...over,
});

test("a cited line has the name of its meeting, the day and its place", () => {
  expect(lineLabel(line(), "17 Mar")).toBe("Launch follow-up, 17 Mar · Maya · 1:15");
  expect(lineLabel(line({ meetingTitle: "", kind: "note", who: null, startS: null }), "17 Mar")).toBe(
    "Untitled meeting, 17 Mar · Your notes",
  );
});

test("a cited line opens as a search hit at its segment", () => {
  expect(lineAsHit(line())).toMatchObject({ meetingId: "m1", kind: "segment", reference: "s3", startS: 75 });
});

test("an answer of meetings that do not agree names the later meeting", () => {
  expect(laterNote({ meetingId: "m2", title: "Launch follow-up", atMs: 0 }, "17 Mar")).toBe(
    "These meetings do not agree. The later one is “Launch follow-up”, 17 Mar.",
  );
});

test("a turn with no statements says why", () => {
  expect(turnNote({ state: "answered", statements: [], later: null })).toBeNull();
  expect(turnNote({ state: "no_answer", read: 0 })).toBe("No line of the meetings has a word of this question.");
  expect(turnNote({ state: "no_answer", read: 1 })).toBe("The model read 1 line. It does not answer this question.");
  expect(turnNote({ state: "no_answer", read: 14 })).toBe(
    "The model read 14 lines. They do not answer this question.",
  );
  expect(turnNote({ state: "recording" })).toBe(
    "The notes model does not run during a recording. Ask again after the recording.",
  );
  expect(turnNote({ state: "busy" })).toBe(
    "The notes model writes an enhanced note now. Ask again when the note is ready.",
  );
  expect(turnNote({ state: "failed", reason: "model: no memory" })).toBe("The question failed: model: no memory");
});
