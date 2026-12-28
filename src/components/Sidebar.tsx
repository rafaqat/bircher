import { Fragment, useEffect, useRef, useState } from "react";

import { api, errorMessage } from "../api";
import { MODE_LABEL, RECORDING_MODES, retentionChoices, retentionKey, retentionLabel } from "../audio";
import { type RecordingStatus, recordingStatus, STATUS_LABEL } from "../recording";
import { type FolderFilter, inFilter } from "../folders";
import { importLine } from "../imports";
import { BROWSER_NOTE, pickerApps, scopeSources, toggleApp } from "../scope";
import { type Found, hitHeading, hitLabel, hitPlace, runSearch } from "../search";
import { formatDate } from "../time";
import type {
  AppRef,
  CaptureScope,
  Folder,
  ImportEvent,
  MeetingId,
  MeetingSummary,
  RunningApp,
  SearchHit,
  Settings,
} from "../types";
import { type FolderActions, Folders } from "./Folders";
import { LanguageModelSettings } from "./LanguageModelSettings";
import { CalendarSettings } from "./CalendarSettings";
import { CallPromptSettings } from "./CallPromptSettings";
import { ProgramAccessSettings } from "./ProgramAccessSettings";
import { StateMark } from "./StateMark";

interface Props {
  meetings: MeetingSummary[];
  folders: Folder[];
  /** The meetings that the list shows. The search reads all meetings. */
  filter: FolderFilter;
  onFilter: (filter: FolderFilter) => void;
  folderActions: FolderActions;
  selected: MeetingId | null;
  settings: Settings | null;
  onSelect: (id: MeetingId) => void;
  /** Opens the meeting of a search hit at the text that was found. */
  onOpenHit: (hit: SearchHit) => void;
  onCreate: () => void;
  /** The file that an import of audio files reads now. Null while no import runs. */
  importing: ImportEvent | null;
  /** Asks for audio files and makes one meeting from each. */
  onImport: () => void;
  /** Resolves when the core stored the settings or refused them. */
  onSettingsChange: (settings: Settings) => Promise<void>;
}

/** The wait after the last key before the search runs. */
const SEARCH_DELAY_MS = 150;

export function Sidebar({
  meetings,
  folders,
  filter,
  onFilter,
  folderActions,
  selected,
  settings,
  onSelect,
  onOpenHit,
  onCreate,
  importing,
  onImport,
  onSettingsChange,
}: Props) {
  const live = liveMeeting(meetings);
  const listed = inFilter(meetings, filter);
  const [query, setQuery] = useState("");
  const [found, setFound] = useState<Found | { error: string } | null>(null);
  const searching = query.trim() !== "";
  useEffect(() => {
    if (!searching) {
      setFound(null);
      return;
    }
    // An answer that arrives after the user typed more is dropped: the core can answer two queries in another
    // order than they were asked.
    let newest = true;
    const timer = setTimeout(() => {
      runSearch(query, api, (result) => newest && setFound(result)).catch(
        (e: unknown) => newest && setFound({ error: errorMessage(e) }),
      );
    }, SEARCH_DELAY_MS);
    return () => {
      newest = false;
      clearTimeout(timer);
    };
  }, [query, searching]);
  return (
    <aside className="sidebar">
      <div className="sidebar-head">
        <span className="brand">Bircher</span>
        <span className="sidebar-actions">
          <button
            className="new-meeting"
            title="Make a meeting from each audio file that you choose"
            aria-label="Import audio files"
            disabled={importing !== null}
            onClick={onImport}
          >
            Import
          </button>
          <button className="new-meeting" onClick={onCreate}>
            New meeting
          </button>
        </span>
      </div>
      {importing && (
        <p className="import-status" role="status">
          {importLine(importing)}
        </p>
      )}
      <input
        className="search-box"
        type="search"
        placeholder="Search all meetings"
        aria-label="Search all meetings"
        value={query}
        onChange={(e) => setQuery(e.target.value)}
        onKeyDown={(e) => e.key === "Escape" && setQuery("")}
      />
      {searching && (
        <nav className="meeting-list" aria-label="Search results">
          {found && "error" in found && (
            <p className="setting-error" role="alert">
              {found.error}
            </p>
          )}
          {found && "hits" in found && found.hits.length === 0 && <p className="search-empty">No text has these words.</p>}
          {found &&
            "hits" in found &&
            found.hits.map((hit, i) => (
              <Fragment key={`${hit.meetingId}-${hit.kind}-${hit.reference ?? ""}`}>
                {hitHeading(found.hits, i) && <p className="search-empty">{hitHeading(found.hits, i)}</p>}
                <button
                  className={hit.meetingId === selected ? "meeting-item search-hit is-selected" : "meeting-item search-hit"}
                  aria-label={hitLabel(hit, formatDate(hit.meetingAtMs))}
                  onClick={() => onOpenHit(hit)}
                >
                  <span className="meeting-item-title">{hit.meetingTitle || "Untitled meeting"}</span>
                  <span className="meeting-item-date">
                    {formatDate(hit.meetingAtMs)} · {hitPlace(hit)}
                  </span>
                  <span className="search-snippet">
                    {hit.snippet.map((part, n) => (part.hit ? <mark key={n}>{part.text}</mark> : part.text))}
                  </span>
                </button>
              </Fragment>
            ))}
          {found && "hits" in found && found.note && (
            <p className="search-empty" role="status">
              {found.note}
            </p>
          )}
        </nav>
      )}
      {!searching && (
        <Folders folders={folders} meetings={meetings} filter={filter} onFilter={onFilter} actions={folderActions} />
      )}
      <nav className="meeting-list" hidden={searching}>
        {listed.length === 0 && meetings.length > 0 && <p className="search-empty">No meetings in this folder.</p>}
        {listed.map((m) => {
          const status = recordingStatus(m.state, m.pause);
          return (
            <button
              key={m.id}
              className={m.id === selected ? "meeting-item is-selected" : "meeting-item"}
              onClick={() => onSelect(m.id)}
            >
              <span className="meeting-item-title">
                {status && <StateMark status={status} />}
                {m.title}
              </span>
              <span className="meeting-item-date">
                {formatDate(m.createdAtMs)}
                {stateNote(m, status)}
              </span>
            </button>
          );
        })}
      </nav>
      {/* At the foot, so that it comes and goes without moving the list under the pointer. */}
      <div className="sidebar-foot">
        {live && live.meeting.id !== selected && (
          <button className="now-recording" onClick={() => onSelect(live.meeting.id)}>
            <span className={`now-recording-state is-${live.status}`}>
              <StateMark status={live.status} /> {STATUS_LABEL[live.status]}
            </span>
            <span className="now-recording-title">{live.meeting.title || "Untitled meeting"}</span>
            <span className="now-recording-open">Open</span>
          </button>
        )}
        {settings && <AudioSettings settings={settings} onChange={onSettingsChange} />}
        <LanguageModelSettings role="notes" settings={settings} onSettingsChange={onSettingsChange} />
        <LanguageModelSettings role="search" settings={settings} onSettingsChange={onSettingsChange} />
        {settings && <CalendarSettings settings={settings} onChange={onSettingsChange} />}
        {settings && <CallPromptSettings settings={settings} onChange={onSettingsChange} />}
        {settings && <ProgramAccessSettings settings={settings} onChange={onSettingsChange} />}
      </div>
    </aside>
  );
}

/** The meeting that records, if any. The core runs one capture at a time. */
function liveMeeting(meetings: MeetingSummary[]): { meeting: MeetingSummary; status: RecordingStatus } | null {
  for (const meeting of meetings) {
    const status = recordingStatus(meeting.state, meeting.pause);
    if (status) return { meeting, status };
  }
  return null;
}

/** The words after the date, so that the state is never only the colour or shape of a mark. */
function stateNote(meeting: MeetingSummary, status: RecordingStatus | null): string {
  if (status) return ` · ${STATUS_LABEL[status].toLowerCase()}`;
  return meeting.state === "interrupted" ? " · interrupted" : "";
}

function AudioSettings({ settings, onChange }: { settings: Settings; onChange: Props["onSettingsChange"] }) {
  const choices = retentionChoices(settings.audioRetention);
  const [open, setOpen] = useState(false);
  return (
    <details className="sidebar-settings" onToggle={(e) => setOpen(e.currentTarget.open)}>
      <summary>Audio settings</summary>
      <label className="setting">
        <span className="setting-label">New recordings</span>
        <select
          value={settings.recordingMode}
          onChange={(e) => {
            const recordingMode = RECORDING_MODES.find((m) => m === e.target.value);
            if (recordingMode) onChange({ ...settings, recordingMode });
          }}
        >
          {RECORDING_MODES.map((m) => (
            <option key={m} value={m}>
              {MODE_LABEL[m]}
            </option>
          ))}
        </select>
      </label>
      {/* Mounted while the panel is open, so that it lists the apps that run when the user looks. */}
      {open && <ScopeSetting settings={settings} onChange={onChange} />}
      <label className="setting">
        <span className="setting-label">Delete audio after</span>
        <select
          value={retentionKey(settings.audioRetention)}
          onChange={(e) => {
            const audioRetention = choices.find((r) => retentionKey(r) === e.target.value);
            if (audioRetention) onChange({ ...settings, audioRetention });
          }}
        >
          {choices.map((r) => (
            <option key={retentionKey(r)} value={retentionKey(r)}>
              {retentionLabel(r)}
            </option>
          ))}
        </select>
      </label>
      <p className="setting-note">This also applies to meetings you already recorded.</p>
    </details>
  );
}

function ScopeSetting({ settings, onChange }: { settings: Settings; onChange: Props["onSettingsChange"] }) {
  // A choice that the core has not stored yet. An `apps` scope with no app is never sent, because the core refuses it.
  const [draft, setDraft] = useState<CaptureScope | null>(null);
  const scope = draft ?? settings.captureScope;
  const selected = scope.kind === "apps" ? scope.apps : [];
  // "All apps" forgets the list in the settings, so that "Only these apps" can bring it back.
  const lastApps = useRef<AppRef[]>(selected);
  // Null until a list loads: without it, the picker can't tell which apps do not run.
  const [running, setRunning] = useState<RunningApp[] | null>(null);
  // The selection when the list loaded, so that an app that does not run stays in the list after it is unticked.
  const [listed, setListed] = useState<readonly AppRef[]>(selected);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const load = (keep: readonly AppRef[]) => {
    setLoading(true);
    setError(null);
    setListed(keep);
    api
      .listApps()
      .then(setRunning, (e: unknown) => setError(errorMessage(e)))
      .finally(() => setLoading(false));
  };
  useEffect(() => load(selected), []);

  const save = (next: CaptureScope) => {
    setDraft(next);
    if (next.kind === "apps") {
      if (next.apps.length === 0) return;
      lastApps.current = next.apps;
    }
    void onChange({ ...settings, captureScope: next }).finally(() => setDraft((d) => (d === next ? null : d)));
  };

  const ticked = new Set(selected.map((a) => a.bundleId));
  const rows = pickerApps(running ?? [], [...listed, ...selected]);
  return (
    <fieldset className="setting scope-setting">
      <legend className="setting-label">Meeting audio from</legend>
      <label className="scope-option">
        <input type="radio" checked={scope.kind === "all"} onChange={() => save({ kind: "all" })} />
        All apps
      </label>
      <label className="scope-option">
        <input
          type="radio"
          checked={scope.kind === "apps"}
          onChange={() => save({ kind: "apps", apps: lastApps.current })}
        />
        Only these apps
      </label>
      {scope.kind === "apps" && (
        <div className="app-picker">
          <ul className="app-list">
            {rows.map((app) => (
              <li key={app.bundleId}>
                <label className="scope-option" title={app.bundleId}>
                  <input
                    type="checkbox"
                    checked={ticked.has(app.bundleId)}
                    onChange={(e) => save({ kind: "apps", apps: toggleApp(selected, app, e.target.checked) })}
                  />
                  <span className="app-name">{app.name}</span>
                  {running && !app.running && <span className="app-state">not running</span>}
                  {app.playing && <span className="app-state">playing</span>}
                </label>
              </li>
            ))}
          </ul>
          <div className="app-picker-foot">
            <span>{loading ? "Looking for apps…" : rows.length === 0 ? "No apps found." : ""}</span>
            <button className="text-button" onClick={() => load(selected)} disabled={loading}>
              Refresh
            </button>
          </div>
          {error && <p className="setting-error">Can’t list the running apps. {error}</p>}
          {selected.length === 0 && (
            <p className="setting-error">
              Tick at least one app. Until you do, new recordings take the meeting audio from{" "}
              {scopeSources(settings.captureScope)}.
            </p>
          )}
          <p className="setting-note">{BROWSER_NOTE}</p>
        </div>
      )}
    </fieldset>
  );
}
