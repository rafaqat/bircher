import { describe, expect, it } from "vitest";

import { importAfter, importFailure, importLine } from "./imports";
import type { ImportEvent } from "./types";

const running = (file: string, position: number, of: number): ImportEvent => ({ file, position, of, state: "running" });
const done = (file: string, position: number, of: number): ImportEvent => ({
  file,
  position,
  of,
  state: "done",
  meetingId: "mtg_1",
});
const failed = (file: string, position: number, of: number, meetingId: string | null): ImportEvent => ({
  file,
  position,
  of,
  state: "failed",
  reason: "capture: import failed: audio_unreadable: macOS cannot read this file as audio",
  meetingId,
});

describe("importAfter", () => {
  it("shows each file from its start until the next file starts, and nothing after the last file", () => {
    const events = [
      running("first.wav", 1, 3),
      done("first.wav", 1, 3),
      running("second.wav", 2, 3),
      failed("second.wav", 2, 3, null),
      running("third.m4a", 3, 3),
      done("third.m4a", 3, 3),
    ];
    const shown: (string | null)[] = [];
    let now: ImportEvent | null = null;
    for (const event of events) {
      now = importAfter(now, event);
      shown.push(now && importLine(now));
    }
    expect(shown).toEqual([
      "Importing first.wav (file 1 of 3)…",
      "Importing first.wav (file 1 of 3)…",
      "Importing second.wav (file 2 of 3)…",
      "Importing second.wav (file 2 of 3)…",
      "Importing third.m4a (file 3 of 3)…",
      null,
    ]);
  });

  it("shows nothing after a last file that failed", () => {
    expect(importAfter(running("only.wav", 1, 1), failed("only.wav", 1, 1, null))).toBeNull();
  });
});

describe("importLine", () => {
  it("gives no count for one file", () => {
    expect(importLine(running("Board call.m4a", 1, 1))).toBe("Importing Board call.m4a…");
  });
});

describe("importFailure", () => {
  it("is null for a file that runs or is done", () => {
    expect([importFailure(running("a.wav", 1, 2)), importFailure(done("a.wav", 1, 2))]).toEqual([null, null]);
  });

  it("says that the file is not imported", () => {
    expect(importFailure(failed("notes.wav", 2, 2, null))).toBe(
      "notes.wav is not imported. capture: import failed: audio_unreadable: macOS cannot read this file as audio",
    );
  });

  it("says where the audio is when only the transcript failed", () => {
    expect(importFailure(failed("call.m4a", 1, 1, "mtg_7"))).toBe(
      'call.m4a is a meeting, but it has no transcript. Use "Rebuild transcript" in the meeting. capture: import failed: audio_unreadable: macOS cannot read this file as audio',
    );
  });
});
