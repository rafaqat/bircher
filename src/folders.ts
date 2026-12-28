import type { Folder, FolderId, MeetingSummary } from "./types";

/** The meetings that the sidebar shows: all, the meetings of one folder, or the meetings in no folder. */
export type FolderFilter = { kind: "all" } | { kind: "none" } | { kind: "folder"; id: FolderId };

export const ALL_MEETINGS: FolderFilter = { kind: "all" };

export function inFilter(meetings: readonly MeetingSummary[], filter: FolderFilter): MeetingSummary[] {
  switch (filter.kind) {
    case "all":
      return [...meetings];
    case "none":
      return meetings.filter((m) => m.folderId === null);
    case "folder":
      return meetings.filter((m) => m.folderId === filter.id);
  }
}

/**
 * The filter that applies with these folders. The filter of a folder that is gone shows all meetings, and so
 * does "no folder" when there are no folders: the list for it has no entry then.
 */
export function liveFilter(filter: FolderFilter, folders: readonly Folder[]): FolderFilter {
  if (filter.kind === "folder" && !folders.some((f) => f.id === filter.id)) return ALL_MEETINGS;
  if (filter.kind === "none" && folders.length === 0) return ALL_MEETINGS;
  return filter;
}

/** The folder that a new meeting gets: the folder that the sidebar shows, if it shows one. */
export function folderForNew(filter: FolderFilter): FolderId | null {
  return filter.kind === "folder" ? filter.id : null;
}

const ALL_KEY = "all";
const NONE_KEY = "none";

/** The filter as the value of an option. A folder ID starts with `fld_`, so it is not one of the two words. */
export function filterKey(filter: FolderFilter): string {
  return filter.kind === "folder" ? filter.id : filter.kind === "none" ? NONE_KEY : ALL_KEY;
}

export function filterOfKey(key: string): FolderFilter {
  if (key === ALL_KEY) return ALL_MEETINGS;
  if (key === NONE_KEY) return { kind: "none" };
  return { kind: "folder", id: key };
}
