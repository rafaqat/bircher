import { expect, test } from "vitest";

import { type Found, hitHeading, hitLabel, hitPlace, runSearch } from "./search";
import type { MeaningSearch, SearchHit } from "./types";

const hit = (change: Partial<SearchHit>): SearchHit => ({
  meetingId: "m1",
  meetingTitle: "Platform standup",
  meetingAtMs: 1,
  kind: "segment",
  reference: "s1",
  startS: 64,
  who: "Lena",
  snippet: [],
  matched: "all_words",
  ...change,
});

test("a hit says where it is", () => {
  expect(hitPlace(hit({}))).toBe("Lena · 1:04");
  expect(hitPlace(hit({ who: null }))).toBe("1:04");
  expect(hitPlace(hit({ kind: "title", reference: null, startS: null, who: null }))).toBe("Title");
  expect(hitPlace(hit({ kind: "note", startS: null, who: null }))).toBe("Your notes");
  expect(hitPlace(hit({ kind: "enhanced", startS: null, who: null }))).toBe("Enhanced note");
});

test("the label of a hit keeps the spaces around a marked word", () => {
  const snippet = [
    { text: "we should ship the ", hit: false },
    { text: "capture", hit: true },
    { text: " work first.", hit: false },
  ];
  expect(hitLabel(hit({ snippet }), "25 Dec, 0:20")).toBe(
    "Platform standup, 25 Dec, 0:20, Lena · 1:04: we should ship the capture work first.",
  );
  expect(hitLabel(hit({ meetingTitle: "", kind: "title", who: null, startS: null }), "25 Dec")).toBe(
    "Untitled meeting, 25 Dec, Title: ",
  );
});

const core = (hits: SearchHit[], withMeaning: () => Promise<MeaningSearch>) => ({
  search: async () => hits,
  searchWithMeaning: withMeaning,
});

test("a search shows the hits by words first and then the hits with meaning", async () => {
  const byWords = [hit({ reference: "s1" }), hit({ reference: "s2", matched: "some_words" })];
  const withMeaning = [hit({ reference: "s1" }), hit({ reference: "s9", matched: "meaning" })];
  const shown: Found[] = [];
  await runSearch("pricing owner", core(byWords, async () => ({ state: "ready", hits: withMeaning, unread: 0 })), (f) =>
    shown.push(f),
  );
  expect(shown).toEqual([
    { hits: byWords, note: null },
    { hits: withMeaning, note: null },
  ]);
});

test("a search says how many texts the search model has not read", async () => {
  const shown: Found[] = [];
  await runSearch("a", core([], async () => ({ state: "ready", hits: [], unread: 12 })), (f) => shown.push(f));
  expect(shown[1]?.note).toBe("The search model has 12 texts to read. This result does not have their meaning yet.");
  await runSearch("a", core([], async () => ({ state: "ready", hits: [], unread: 1 })), (f) => shown.push(f));
  expect(shown[3]?.note).toBe("The search model has 1 text to read. This result does not have their meaning yet.");
});

test("the hits by words stay when the search by meaning cannot run", async () => {
  const byWords = [hit({ reference: "s1" })];
  const last = async (withMeaning: () => Promise<MeaningSearch>) => {
    const shown: Found[] = [];
    await runSearch("pricing", core(byWords, withMeaning), (f) => shown.push(f));
    return shown;
  };
  // No search model: one result, no line.
  expect(await last(async () => ({ state: "no_model" }))).toEqual([{ hits: byWords, note: null }]);
  expect((await last(async () => ({ state: "recording" })))[1]).toEqual({
    hits: byWords,
    note: "The search by meaning starts again when the recording ends.",
  });
  expect((await last(() => Promise.reject("model: no memory")))[1]).toEqual({
    hits: byWords,
    note: "The search by meaning failed: model: no memory",
  });
});

test("a group of hits that do not have all the words has a heading", () => {
  const hits = [hit({}), hit({}), hit({ matched: "meaning" }), hit({ matched: "meaning" })];
  expect(hits.map((_, i) => hitHeading(hits, i))).toEqual([null, null, "Related by meaning:", null]);
  expect(hitHeading([hit({ matched: "meaning" })], 0)).toBe(
    "No text has all these words. These are the nearest by meaning:",
  );
  const some = [hit({}), hit({ matched: "some_words" })];
  expect(hitHeading(some, 1)).toBe("These have some of the words:");
  expect(hitHeading(some.slice(1), 0)).toBe("No text has all these words. These have some of them:");
});
