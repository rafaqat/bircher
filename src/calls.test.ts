import { expect, test } from "vitest";

import { callPrompt, stillAnswered } from "./calls";

const zoom = { bundleId: "us.zoom.xos", name: "zoom.us" };
const chrome = { bundleId: "com.google.Chrome", name: "Google Chrome" };

test("the prompt names the first app that uses a microphone and has no answer yet", () => {
  expect(callPrompt([], new Set(), false)).toBeNull();
  expect(callPrompt([chrome, zoom], new Set(), false)).toEqual(chrome);
  expect(callPrompt([chrome, zoom], new Set([chrome.bundleId]), false)).toEqual(zoom);
  expect(callPrompt([chrome, zoom], new Set([chrome.bundleId, zoom.bundleId]), false)).toBeNull();
});

test("there is no prompt while a meeting records", () => {
  expect(callPrompt([zoom], new Set(), true)).toBeNull();
});

test("an app that stopped to use the microphone gets a new prompt at its next call", () => {
  const answered = new Set([zoom.bundleId, chrome.bundleId]);
  // Zoom still uses the microphone: its answer stays.
  const during = stillAnswered(answered, [zoom]);
  expect([...during]).toEqual([zoom.bundleId]);
  expect(callPrompt([zoom], during, false)).toBeNull();
  // The call ended, and a new call starts.
  const after = stillAnswered(during, []);
  expect(callPrompt([zoom], after, false)).toEqual(zoom);
});

test("the answered set is the same object when nothing changed, so React does not render again", () => {
  const answered = new Set([zoom.bundleId]);
  expect(stillAnswered(answered, [zoom, chrome])).toBe(answered);
});
