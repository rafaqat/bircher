import type { ImportEvent } from "./types";

/**
 * The file that the import reads after `event`. The core starts the next file at once, so the file before it
 * stays until the event of the next file comes. Null after the last file.
 */
export function importAfter(now: ImportEvent | null, event: ImportEvent): ImportEvent | null {
  if (event.state === "running") return event;
  return event.position === event.of ? null : now;
}

/** The line for the file that the import reads now. */
export function importLine(event: ImportEvent): string {
  return event.of === 1
    ? `Importing ${event.file}…`
    : `Importing ${event.file} (file ${event.position} of ${event.of})…`;
}

/** What the user must know about a file that failed. Null for each other event. */
export function importFailure(event: ImportEvent): string | null {
  if (event.state !== "failed") return null;
  return event.meetingId
    ? `${event.file} is a meeting, but it has no transcript. Use "Rebuild transcript" in the meeting. ${event.reason}`
    : `${event.file} is not imported. ${event.reason}`;
}
