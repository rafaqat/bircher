import { type FormEvent, type MouseEvent, useState } from "react";

import { errorMessage } from "../api";
import { type FolderFilter, filterKey, filterOfKey, inFilter } from "../folders";
import type { Folder, FolderId, MeetingSummary } from "../types";

/** As in the core (`MAX_FOLDER_NAME_CHARS`). */
const MAX_NAME_CHARS = 60;

/** The changes of the folders. Each resolves when the core stored the change, and rejects with its error. */
export interface FolderActions {
  create: (name: string) => Promise<void>;
  rename: (id: FolderId, name: string) => Promise<void>;
  remove: (id: FolderId) => Promise<void>;
}

interface Props {
  folders: Folder[];
  meetings: MeetingSummary[];
  filter: FolderFilter;
  onFilter: (filter: FolderFilter) => void;
  actions: FolderActions;
}

type Step = { kind: "new" } | { kind: "rename"; folder: Folder } | { kind: "delete"; folder: Folder } | null;

/** The choice of the meetings that the sidebar shows, and the controls that make, rename and delete a folder. */
export function Folders({ folders, meetings, filter, onFilter, actions }: Props) {
  const [step, setStep] = useState<Step>(null);
  const [name, setName] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const shown = filter.kind === "folder" ? (folders.find((f) => f.id === filter.id) ?? null) : null;
  const count = (of: FolderFilter) => inFilter(meetings, of).length;

  const begin = (next: Step) => {
    setError(null);
    setName(next?.kind === "rename" ? next.folder.name : "");
    setStep(next);
  };
  const run = (change: Promise<void>) => {
    setBusy(true);
    setError(null);
    change
      .then(
        () => setStep(null),
        (e: unknown) => setError(errorMessage(e)),
      )
      .finally(() => setBusy(false));
  };
  const submit = (e: FormEvent) => {
    e.preventDefault();
    if (step?.kind === "new") run(actions.create(name));
    if (step?.kind === "rename") run(actions.rename(step.folder.id, name));
  };
  const remove = (e: MouseEvent, folder: Folder) => {
    // The second click of a double-click on "Delete" lands here. Only a separate click confirms.
    if (e.detail > 1) return;
    run(actions.remove(folder.id));
  };

  return (
    <div className="folders">
      <div className="folder-row">
        <select
          className="folder-filter"
          aria-label="Folder"
          value={filterKey(filter)}
          onChange={(e) => {
            begin(null);
            onFilter(filterOfKey(e.target.value));
          }}
        >
          <option value={filterKey({ kind: "all" })}>All meetings ({meetings.length})</option>
          {folders.map((f) => (
            <option key={f.id} value={f.id}>
              {f.name} ({count({ kind: "folder", id: f.id })})
            </option>
          ))}
          {folders.length > 0 && <option value={filterKey({ kind: "none" })}>No folder ({count({ kind: "none" })})</option>}
        </select>
        <button className="text-button" onClick={() => begin({ kind: "new" })} disabled={busy}>
          New folder
        </button>
      </div>
      {shown && step === null && (
        <div className="folder-row">
          <button className="text-button" onClick={() => begin({ kind: "rename", folder: shown })}>
            Rename folder
          </button>
          <button className="text-button is-danger" onClick={() => begin({ kind: "delete", folder: shown })}>
            Delete folder
          </button>
        </div>
      )}
      {(step?.kind === "new" || step?.kind === "rename") && (
        <form className="folder-row" onSubmit={submit}>
          <input
            className="folder-name"
            aria-label="Folder name"
            placeholder="Folder name"
            value={name}
            maxLength={MAX_NAME_CHARS}
            autoFocus
            onChange={(e) => setName(e.target.value)}
            onKeyDown={(e) => e.key === "Escape" && begin(null)}
          />
          <button className="text-button" type="submit" disabled={busy || name.trim() === ""}>
            {step.kind === "new" ? "Add" : "Save"}
          </button>
          <button className="text-button is-quiet" type="button" onClick={() => begin(null)} disabled={busy}>
            Cancel
          </button>
        </form>
      )}
      {step?.kind === "delete" && (
        <>
          <p className="setting-note">The meetings of “{step.folder.name}” stay. They go to “No folder”.</p>
          <div className="folder-row">
            <button className="text-button is-danger is-confirm" onClick={(e) => remove(e, step.folder)} disabled={busy}>
              Delete folder?
            </button>
            <button className="text-button is-quiet" onClick={() => begin(null)} disabled={busy}>
              Cancel
            </button>
          </div>
        </>
      )}
      {error && (
        <p className="setting-error" role="alert">
          {error}
        </p>
      )}
    </div>
  );
}
