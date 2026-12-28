import { useEffect, useRef, useState } from "react";

import { api, errorMessage, onCoreEvent, subscribe } from "./api";
import { callPrompt, stillAnswered } from "./calls";
import type { ChatTurn } from "./chat";
import { CallPrompt } from "./components/CallPrompt";
import { MeetingView } from "./components/MeetingView";
import { ALL_MEETINGS, type FolderFilter, folderForNew, liveFilter } from "./folders";
import { importAfter, importFailure } from "./imports";
import { Sidebar } from "./components/Sidebar";
import type {
  AppRef,
  ChatScope,
  Folder,
  FolderId,
  ImportEvent,
  MeetingId,
  MeetingSummary,
  SearchHit,
  Settings,
} from "./types";

export function App() {
  const [meetings, setMeetings] = useState<MeetingSummary[]>([]);
  const [selected, setSelected] = useState<MeetingId | null>(null);
  const [settings, setSettings] = useState<Settings | null>(null);
  const [folders, setFolders] = useState<Folder[]>([]);
  /** The meetings that the sidebar shows, as the user chose them. */
  const [chosenFilter, setFilter] = useState<FolderFilter>(ALL_MEETINGS);
  const filter = liveFilter(chosenFilter, folders);
  /** The search hit that the user opened. A second click on the same hit shows its text again. */
  const [found, setFound] = useState<{ hit: SearchHit; nonce: number } | null>(null);
  /** The questions of the chat and their answers. They stay while the user goes from meeting to meeting. */
  const [turns, setTurns] = useState<ChatTurn[]>([]);
  /** The user came to the meeting from a line that an answer cites: the meeting opens with the chat. */
  const [fromChat, setFromChat] = useState(false);
  const nextTurn = useRef(1);
  const [error, setError] = useState<string | null>(null);
  /** The file that an import of audio files reads now. Null while no import runs. */
  const [importing, setImporting] = useState<ImportEvent | null>(null);
  /** The folder for the meetings of the import that runs. */
  const folderOfImport = useRef<FolderId | null>(null);
  /** The files of imports that did not become a meeting with a transcript. */
  const [importFailures, setImportFailures] = useState<string[]>([]);
  /** The apps that use a microphone now. Empty while the call prompt is off. */
  const [micApps, setMicApps] = useState<AppRef[]>([]);
  /** The bundle IDs of the apps whose prompt the user answered. */
  const [answered, setAnswered] = useState<ReadonlySet<string>>(new Set());

  useEffect(() => {
    api.listMeetings().then(
      (list) => {
        setMeetings(list);
        setSelected((current) => current ?? list[0]?.id ?? null);
      },
      (e: unknown) => setError(errorMessage(e)),
    );
    api.getSettings().then(setSettings, (e: unknown) => setError(errorMessage(e)));
    api.listFolders().then(setFolders, (e: unknown) => setError(errorMessage(e)));
  }, []);

  useEffect(
    () =>
      subscribe([
        onCoreEvent("capture:state", (e) =>
          setMeetings((list) =>
            list.map((m) => (m.id === e.meetingId ? { ...m, state: e.state, pause: e.pause } : m)),
          ),
        ),
      ]),
    [],
  );

  useEffect(
    () =>
      subscribe([
        onCoreEvent("import:state", (e) => {
          setImporting((now) => importAfter(now, e));
          const failure = importFailure(e);
          if (failure) setImportFailures((list) => [...list, failure]);
          if (e.state === "running") return;
          // The file is a meeting now, also when only its transcript failed. Without its folder it shows in none.
          const folder = folderOfImport.current;
          const placed = e.meetingId && folder ? api.setMeetingFolder(e.meetingId, folder).catch(() => {}) : null;
          void Promise.resolve(placed)
            .then(api.listMeetings)
            .then(setMeetings, (error: unknown) => setError(errorMessage(error)));
          // One file opens as its meeting. More files do not take the user away from the meeting they read.
          if (e.state === "done") setSelected((current) => (e.of === 1 ? e.meetingId : (current ?? e.meetingId)));
        }),
      ]),
    [],
  );

  const importAudio = () => {
    setImportFailures([]);
    // As a new meeting, each meeting of the import gets the folder that the sidebar shows now.
    folderOfImport.current = folderForNew(filter);
    api.importAudioFiles().catch((e: unknown) => setError(errorMessage(e)));
  };

  // The core sends each change of the apps that use a microphone. The first list comes from `mic_apps`: the
  // watch can report it before the window listens.
  useEffect(() => {
    const heard = (apps: AppRef[]) => {
      setMicApps(apps);
      setAnswered((before) => stillAnswered(before, apps));
    };
    let live = true;
    const unsubscribe = subscribe([onCoreEvent("mic:apps", (e) => heard(e.apps))]);
    // A list that the event gave is newer than this answer.
    api.micApps().then(
      (apps) => live && setMicApps((now) => (now.length === 0 ? apps : now)),
      () => {},
    );
    return () => {
      live = false;
      unsubscribe();
    };
  }, []);

  const recordingRuns = meetings.some((m) => m.state === "recording");
  const prompt = settings?.callPrompt ? callPrompt(micApps, answered, recordingRuns) : null;
  const promptFor = prompt?.bundleId ?? null;
  useEffect(() => {
    // The window can be behind another app when the call starts.
    if (promptFor) api.callAttention().catch(() => {});
  }, [promptFor]);
  const answer = (app: AppRef) => setAnswered((before) => new Set(before).add(app.bundleId));

  /** Makes a meeting in the folder that the sidebar shows, and puts it at the top of the list. */
  const newMeeting = async () => {
    const m = await api.createMeeting("");
    let folderId = folderForNew(filter);
    if (folderId) {
      // The meeting exists also when it does not get its folder: it shows in no folder then.
      await api.setMeetingFolder(m.id, folderId).catch((e: unknown) => {
        folderId = null;
        setError(errorMessage(e));
      });
    }
    const summary = { id: m.id, title: m.title, createdAtMs: m.createdAtMs, state: m.state, pause: null, folderId };
    setMeetings((list) => [summary, ...list]);
    return m;
  };

  const recordCall = async (app: AppRef) => {
    answer(app);
    setError(null);
    try {
      const m = await newMeeting();
      // The meeting opens after the start, so that it opens as a meeting that records.
      await api.startCapture(m.id).finally(() => {
        setFromChat(false);
        setSelected(m.id);
      });
    } catch (e) {
      setError(errorMessage(e));
    }
  };

  const create = () =>
    newMeeting().then(
      (m) => setSelected(m.id),
      (e: unknown) => setError(errorMessage(e)),
    );

  // The list of folders comes from the core after each change, so that it has the order of the core.
  const loadFolders = () => api.listFolders().then(setFolders);
  const folderActions = {
    create: async (name: string) => {
      const folder = await api.createFolder(name);
      await loadFolders();
      setFilter({ kind: "folder", id: folder.id });
    },
    rename: async (id: FolderId, name: string) => {
      await api.renameFolder(id, name);
      await loadFolders();
    },
    remove: async (id: FolderId) => {
      await api.deleteFolder(id);
      setMeetings((list) => list.map((m) => (m.folderId === id ? { ...m, folderId: null } : m)));
      await loadFolders();
    },
  };
  // The meeting shows its new folder only after the core stored it.
  const moveMeeting = (id: MeetingId, folderId: FolderId | null) =>
    api.setMeetingFolder(id, folderId).then(
      () => setMeetings((list) => list.map((m) => (m.id === id ? { ...m, folderId } : m))),
      (e: unknown) => setError(errorMessage(e)),
    );

  const ask = (scope: ChatScope, question: string) => {
    const id = nextTurn.current++;
    const meetingTitle = scope.kind === "meeting" ? (meetings.find((m) => m.id === scope.id)?.title ?? "") : null;
    const answered = (answer: ChatTurn["answer"]) =>
      setTurns((list) => list.map((turn) => (turn.id === id ? { ...turn, answer } : turn)));
    setTurns((list) => [...list, { id, scope, meetingTitle, question, answer: { state: "pending" } }]);
    api.askMeetings(scope, question).then(answered, (e: unknown) =>
      answered({ state: "failed", reason: errorMessage(e) }),
    );
  };

  // The settings change only after the core stored them, so the UI never shows settings the core refused.
  const changeSettings = (next: Settings) =>
    api.setSettings(next).then(
      () => setSettings(next),
      (e: unknown) => setError(errorMessage(e)),
    );

  return (
    <div className="app">
      <Sidebar
        meetings={meetings}
        folders={folders}
        filter={filter}
        onFilter={setFilter}
        folderActions={folderActions}
        selected={selected}
        settings={settings}
        onSelect={(id) => {
          setFromChat(false);
          setSelected(id);
        }}
        onOpenHit={(hit) => {
          setFromChat(false);
          setSelected(hit.meetingId);
          setFound((f) => ({ hit, nonce: (f?.nonce ?? 0) + 1 }));
        }}
        onCreate={create}
        importing={importing}
        onImport={importAudio}
        onSettingsChange={changeSettings}
      />
      <main className="main">
        {error && (
          <div className="banner is-error" onClick={() => setError(null)}>
            {error}
          </div>
        )}
        {importFailures.length > 0 && (
          <div className="banner is-error" role="alert" onClick={() => setImportFailures([])}>
            {importFailures.map((failure, n) => (
              <p key={n}>{failure}</p>
            ))}
          </div>
        )}
        {prompt && (
          <CallPrompt app={prompt} onRecord={() => void recordCall(prompt)} onDismiss={() => answer(prompt)} />
        )}
        {selected ? (
          <MeetingView
            key={selected}
            meetingId={selected}
            settings={settings}
            recordingRuns={recordingRuns}
            folders={folders}
            folderId={meetings.find((m) => m.id === selected)?.folderId ?? null}
            onFolderChange={(folderId) => void moveMeeting(selected, folderId)}
            found={found?.hit.meetingId === selected ? found : null}
            turns={turns}
            startWithChat={fromChat}
            onAsk={ask}
            onOpenLine={(hit) => {
              setFromChat(true);
              setSelected(hit.meetingId);
              setFound((f) => ({ hit, nonce: (f?.nonce ?? 0) + 1 }));
            }}
            onRenamed={(id, title) => setMeetings((list) => list.map((m) => (m.id === id ? { ...m, title } : m)))}
            onDeleted={(id) => {
              const rest = meetings.filter((m) => m.id !== id);
              setMeetings(rest);
              setSelected(rest[0]?.id ?? null);
            }}
          />
        ) : (
          <div className="empty">
            <p>No meetings yet.</p>
            <button className="record-button" onClick={create}>
              New meeting
            </button>
          </div>
        )}
      </main>
    </div>
  );
}
