import type { AppRef, CaptureScope, Capturing, RunningApp, ScopeApp } from "./types";

/** Apps that carry meetings, in the order the picker lists them when they run. */
export const MEETING_APPS: readonly string[] = [
  "us.zoom.xos",
  "com.microsoft.teams2",
  "Cisco-Systems.Spark",
  "com.tinyspeck.slackmacgap",
  "com.apple.FaceTime",
  "com.hnc.Discord",
  "com.google.Chrome",
  "com.apple.Safari",
  "company.thebrowser.Browser",
  "com.microsoft.edgemac",
  "org.mozilla.firefox",
  "com.brave.Browser",
];

export const BROWSER_NOTE = "A browser gives the audio of all its tabs, not only the meeting tab.";

/**
 * The picker's rows: the running apps and the selected apps that do not run. Meeting apps come first, in the
 * order of `MEETING_APPS`, then the others by name. An app without a bundle ID can't be picked, so it is left out.
 */
export function pickerApps(running: readonly RunningApp[], selected: readonly AppRef[]): ScopeApp[] {
  const rows = new Map<string, ScopeApp>();
  for (const app of running) {
    if (app.bundleId) rows.set(app.bundleId, { ...app, running: true });
  }
  for (const app of selected) {
    if (!rows.has(app.bundleId)) rows.set(app.bundleId, { ...app, running: false, playing: false });
  }
  const rank = (app: ScopeApp) => {
    const i = MEETING_APPS.indexOf(app.bundleId);
    return i === -1 ? MEETING_APPS.length : i;
  };
  return [...rows.values()].sort((a, b) => rank(a) - rank(b) || a.name.localeCompare(b.name));
}

/** `selected` with `app` added at the end or removed. */
export function toggleApp(selected: readonly AppRef[], app: AppRef, on: boolean): AppRef[] {
  const rest = selected.filter((a) => a.bundleId !== app.bundleId);
  return on ? [...rest, { bundleId: app.bundleId, name: app.name }] : rest;
}

/** For example "all apps" or "Zoom, Google Chrome". A null scope is a meeting recorded before scopes existed. */
export function scopeSources(scope: CaptureScope | null): string {
  return scope?.kind === "apps" ? scope.apps.map((a) => a.name).join(", ") : "all apps";
}

export function scopeLine(scope: CaptureScope | null): string {
  return `Meeting audio from ${scopeSources(scope)}`;
}

export function appState(app: ScopeApp): string {
  return app.playing ? "playing" : app.running ? "not playing" : "not running";
}

/**
 * What the system track holds now, for example "Meeting audio from Zoom (playing), Google Chrome (not running)" or
 * "Meeting audio from all apps · playing now: Google Chrome". The sidecar names an app that does not run by its
 * bundle ID, so the name the user picked from `stored` comes first.
 */
export function capturingLine(capturing: Capturing, stored: CaptureScope | null): string {
  if (capturing.all) {
    const playing = capturing.apps.filter((a) => a.playing).map((a) => a.name);
    return playing.length ? `${scopeLine(null)} · playing now: ${playing.join(", ")}` : scopeLine(null);
  }
  const picked = new Map(stored?.kind === "apps" ? stored.apps.map((a) => [a.bundleId, a.name]) : []);
  const apps = capturing.apps.map((a) => `${picked.get(a.bundleId) ?? a.name} (${appState(a)})`);
  return `Meeting audio from ${apps.join(", ")}`;
}
