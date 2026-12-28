import { useEffect, useState } from "react";

import { api, errorMessage, watchModel } from "../api";
import { formatGigabytes, type ModelAction, modelView } from "../languageModel";
import type { LanguageModelStatus, ModelRole, Settings } from "../types";

interface Props {
  /** `notes`: the model that writes the enhanced notes. `search`: the model that reads the texts for the search. */
  role: ModelRole;
  settings: Settings | null;
  onSettingsChange: (next: Settings) => void;
}

const TEXTS: Record<ModelRole, { title: string; need: string; more: string | null }> = {
  notes: { title: "Notes model", need: "to write enhanced notes", more: null },
  search: {
    title: "Search model",
    need: "to find a text by its meaning",
    more:
      "With this model, the search also finds a text that says the same with other words. " +
      "The model reads each meeting after its recording.",
  },
};

/**
 * The language model that writes the enhanced notes: where it is, its download, its licence, and whether a note
 * starts by itself.
 */
export function LanguageModelSettings({ role, settings, onSettingsChange }: Props) {
  const [status, setStatus] = useState<LanguageModelStatus | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [confirmDelete, setConfirmDelete] = useState(false);

  useEffect(() => watchModel(role, setStatus, (e) => setError(errorMessage(e))), [role]);

  if (!status) return error ? <p className="setting-error sidebar-settings">{error}</p> : null;
  const texts = TEXTS[role];
  const view = modelView(status, texts.need);

  const run = (action: ModelAction) => {
    setError(null);
    if (action === "delete" && !confirmDelete) {
      setConfirmDelete(true);
      return;
    }
    setConfirmDelete(false);
    const call =
      action === "download"
        ? api.downloadLanguageModel(role)
        : action === "stop"
          ? api.cancelLanguageModelDownload(role)
          : api.deleteLanguageModel(role);
    // The core reports each change as a `model:status` event. A refused command reports nothing.
    call.then(
      () => api.languageModelStatus(role).then(setStatus),
      (e: unknown) => setError(errorMessage(e)),
    );
  };

  return (
    <details className="sidebar-settings">
      <summary>{texts.title}</summary>
      {texts.more && <p className="setting-note">{texts.more}</p>}
      <p className="model-name">
        {status.name} · {formatGigabytes(status.totalBytes)}
      </p>
      <p className={view.failed ? "setting-error" : "setting-note"} role={view.failed ? "alert" : "status"}>
        {view.line}
      </p>
      {view.progress !== null && (
        <progress className="model-progress" value={view.progress} max={1} aria-label="Download progress" />
      )}
      {status.usableRevision && status.usableRevision !== status.revision && (
        <p className="setting-note">An earlier version stays in use until this download is complete.</p>
      )}
      {error && (
        <p className="setting-error" role="alert">
          {error}
        </p>
      )}
      <div className="model-actions">
        {view.actions.map(({ action, label }) => (
          <button
            key={action}
            className={action === "delete" ? "text-button is-danger" : "text-button"}
            onClick={() => run(action)}
          >
            {action === "delete" && confirmDelete ? "Delete the model?" : label}
          </button>
        ))}
        {confirmDelete && (
          <button className="text-button" onClick={() => setConfirmDelete(false)}>
            Cancel
          </button>
        )}
      </div>
      {role === "notes" && settings && (
        <label className="scope-option auto-enhance">
          <input
            type="checkbox"
            checked={settings.autoEnhance}
            onChange={(e) => onSettingsChange({ ...settings, autoEnhance: e.target.checked })}
          />
          Write the enhanced note when a recording ends
        </label>
      )}
      <p className="setting-note model-licence">
        Licence: {status.licence.name}. Source: {status.source}. The model runs on this Mac only.
      </p>
    </details>
  );
}
