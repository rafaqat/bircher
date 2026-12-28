import type { AppRef } from "./types";

/**
 * The app that the call prompt names: the first app that uses a microphone and that the user did not answer for
 * yet. Null with no such app, and while a meeting records: the recording already holds the call.
 */
export function callPrompt(apps: readonly AppRef[], answered: ReadonlySet<string>, recordingRuns: boolean): AppRef | null {
  if (recordingRuns) return null;
  return apps.find((app) => !answered.has(app.bundleId)) ?? null;
}

/**
 * The answered apps after a new list of the apps that use a microphone. An app that stopped is not answered
 * for any more: its next call gets a new prompt.
 */
export function stillAnswered(answered: ReadonlySet<string>, apps: readonly AppRef[]): ReadonlySet<string> {
  const kept = new Set(apps.map((app) => app.bundleId).filter((id) => answered.has(id)));
  return kept.size === answered.size ? answered : kept;
}
