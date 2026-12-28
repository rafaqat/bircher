import { expect, test } from "vitest";

import { ALL_MEETINGS, filterKey, filterOfKey, folderForNew, type FolderFilter, inFilter, liveFilter } from "./folders";
import type { Folder, MeetingSummary } from "./types";

const meeting = (id: string, folderId: string | null): MeetingSummary => ({
  id,
  title: id,
  createdAtMs: 0,
  state: "stopped",
  pause: null,
  folderId,
});
const clients: Folder = { id: "fld_clients", name: "Clients", createdAtMs: 1 };
const team: Folder = { id: "fld_team", name: "Team", createdAtMs: 2 };
const meetings = [meeting("a", clients.id), meeting("b", null), meeting("c", team.id), meeting("d", clients.id)];
const ids = (filter: FolderFilter) => inFilter(meetings, filter).map((m) => m.id);

test("the sidebar shows all meetings, the meetings of one folder, or the meetings in no folder, in their order", () => {
  expect(ids(ALL_MEETINGS)).toEqual(["a", "b", "c", "d"]);
  expect(ids({ kind: "folder", id: clients.id })).toEqual(["a", "d"]);
  expect(ids({ kind: "folder", id: team.id })).toEqual(["c"]);
  expect(ids({ kind: "none" })).toEqual(["b"]);
  expect(ids({ kind: "folder", id: "fld_empty" })).toEqual([]);
});

test("the filter of a deleted folder shows all meetings", () => {
  const filter: FolderFilter = { kind: "folder", id: clients.id };
  expect(liveFilter(filter, [clients, team])).toBe(filter);
  expect(liveFilter(filter, [team])).toEqual(ALL_MEETINGS);
});

test("'no folder' shows all meetings when there are no folders", () => {
  expect(liveFilter({ kind: "none" }, [team])).toEqual({ kind: "none" });
  expect(liveFilter({ kind: "none" }, [])).toEqual(ALL_MEETINGS);
});

test("a new meeting gets the folder that the sidebar shows", () => {
  expect(folderForNew({ kind: "folder", id: team.id })).toBe(team.id);
  expect(folderForNew(ALL_MEETINGS)).toBeNull();
  expect(folderForNew({ kind: "none" })).toBeNull();
});

test("a filter is the same after it was the value of an option", () => {
  for (const filter of [ALL_MEETINGS, { kind: "none" }, { kind: "folder", id: clients.id }] as FolderFilter[]) {
    expect(filterOfKey(filterKey(filter))).toEqual(filter);
  }
  expect(filterKey(ALL_MEETINGS)).toBe("all");
  expect(filterKey({ kind: "folder", id: clients.id })).toBe("fld_clients");
});
