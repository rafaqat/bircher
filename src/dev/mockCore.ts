import { emit } from "@tauri-apps/api/event";
import { mockIPC } from "@tauri-apps/api/mocks";

import recorded from "../../fixtures/meeting-detail.json";
import type {
  ChatAnswer,
  ChatLine,
  ChatScope,
  AppRef,
  CaptureGapEvent,
  CaptureLevelEvent,
  CaptureScope,
  CaptureScopeEvent,
  CaptureStateEvent,
  Capturing,
  Citation,
  CitedBlockInput,
  EnhancedNote,
  Gap,
  Job,
  Meeting,
  MeetingAudio,
  MeetingDetail,
  MeetingId,
  LanguageModelDownload,
  LanguageModelStatus,
  MeaningSearch,
  Folder,
  FolderId,
  MeetingSummary,
  ImportEvent,
  MicAppsEvent,
  NoteTemplate,
  Participant,
  Pause,
  PauseReason,
  RecordingMode,
  RunningApp,
  SearchHit,
  Settings,
  Sleep,
  Track,
} from "../types";

const DAY_MS = 24 * 60 * 60 * 1000;
/** How long the mock sidecar takes to confirm a pause or a resume, so that the UI's wait can be seen. */
const CONFIRM_MS = 700;
/** Commands that change the first meeting. The second meeting of `meetings=2` is read-only. */
const CHANGES = new Set(["delete_audio", "start_capture", "stop_capture", "pause_capture", "resume_capture"]);

/** A paused span, a private span and a device dropout, as the core stores them: a span has one gap per track. */
const SPAN_GAPS: Gap[] = [
  { track: "mic", startS: 5.0, endS: 6.0, reason: "paused" },
  { track: "system", startS: 5.0, endS: 6.0, reason: "paused" },
  { track: "mic", startS: 9.6, endS: 10.6, reason: "private" },
  { track: "system", startS: 9.6, endS: 10.6, reason: "private" },
  { track: "system", startS: 11.0, endS: 12.5, reason: "dropout" },
];

/** A sleep of 1:35 at 0:08, and the restart gap that each track gets after the wake. */
const WAKE_GAPS: Gap[] = [
  { track: "mic", startS: 8.9, endS: 9.2, reason: "device_change" },
  { track: "system", startS: 8.9, endS: 9.2, reason: "device_change" },
];
const SLEEPS: Record<string, Sleep[]> = {
  "1": [{ atS: 8.9, sleptS: 95, ended: false }],
  ended: [{ atS: 14.0, sleptS: 8 * 60 * 60, ended: true }],
};

/** The templates of the core (`src-tauri/src/templates.rs`). */
const NOTE_TEMPLATES: NoteTemplate[] = [
  {
    id: "meeting",
    name: "Meeting",
    about: "decisions, action items, open questions, blockers, suggestions and dates",
  },
  { id: "talk", name: "Talk or video", about: "main points, predictions, advice and open questions" },
  {
    id: "standup",
    name: "Stand-up",
    about: "what each person finished, what they do next, blockers, decisions and open questions",
  },
  { id: "one_to_one", name: "One-to-one", about: "updates, feedback, decisions, action items and open questions" },
];

/** The apps that `scope=apps` picks: Zoom runs, Google Chrome plays, Microsoft Teams does not run. */
const PICKED: AppRef[] = [
  { bundleId: "us.zoom.xos", name: "zoom.us" },
  { bundleId: "com.google.Chrome", name: "Google Chrome" },
  { bundleId: "com.microsoft.teams2", name: "Microsoft Teams" },
];
/** How often Zoom starts or stops playing while the mock records, so that `capture:scope` can be seen. */
const SCOPE_CHANGE_MS = 3000;

/**
 * Serves `fixtures/meeting-detail.json`, a meeting recorded through the real core, sidecar and Parakeet by
 * `src-tauri/tests/real_sidecar.rs`, so the UI can be developed and checked in a browser at `/?mock`.
 *
 * Query parameters change the meeting: `state=draft` or `state=interrupted`, `audio=deleted` or
 * `audio=not_kept`, `pause=paused` or `pause=private` (the meeting records, in a span that started at 0:30),
 * `gaps=spans` (a paused span, a private span and a dropout), `sleep=1` (the Mac slept for 1:35 at 0:08, and each
 * track has the restart gap after the wake), `sleep=ended` (a sleep at the end that ended the recording), and `meetings=2` (a second, older meeting to open
 * while the first one records, with the stored scope Zoom). `scope=apps` sets the `captureScope` setting and the
 * meeting's stored scope to Zoom, Google Chrome and Microsoft Teams, and `listapps=fail` makes `list_apps` fail.
 * Without `scope=apps` the meeting's stored scope is null, as for a meeting recorded before scopes existed.
 * `speakers=1` gives the system segments speaker slots, and `rename_speaker` names them. The
 * settings, `delete_audio`, `delete_meeting`, `start_capture`, `stop_capture`, `pause_capture`
 * and `resume_capture` change the mock's state, and `get_meeting` derives `meeting.audio` from that state, as the
 * core does. While the meeting records, the mock emits `capture:level` five times a second, and `capture:scope` when
 * the capture starts and each time Zoom starts or stops playing.
 *
 * `stop_capture` starts the same job when the model is ready (`model=ready`), but not with `auto=off`.
 * `enhance_notes` runs a job for 2.5 s and then the meeting has an enhanced note. `enhanced=1` gives the meeting
 * that note from the start, `enhance=running` a job that does not end, and `enhance=fail` a job that fails.
 * `parts=3` makes the meeting a long one: the job reports each of its 3 parts.
 * `save_enhanced_notes` stores the sources that it gets.
 *
 * `callprompt=on` turns the call prompt on. `mic=zoom`: Zoom uses the microphone from the start. `mic=later`: it
 * starts 1.5 s after the page loads. `meetings=0`: there is no meeting until `create_meeting`, which gives the mock
 * meeting as a draft.
 *
 * `folders=2` gives the folders "Clients" and "Team", with the first meeting in "Clients". The folder commands
 * change the mock's state. `folder=fail` makes `set_meeting_folder` fail.
 */
export function installMockCore(): void {
  const params = new URLSearchParams(location.search);
  // A fixture recorded before sleeps and speakers existed has none. `speakers=1` gives each system segment its
  // own speaker slot, so the transcript shows "Speaker A" and "Speaker B".
  const stored = recorded as unknown as Omit<MeetingDetail, "sleeps" | "participants"> &
    Partial<Pick<MeetingDetail, "sleeps" | "participants">>;
  let slot = 0;
  const fixture: MeetingDetail = {
    ...stored,
    sleeps: stored.sleeps ?? [],
    participants: stored.participants ?? [],
    // The fixture was recorded before the calendar and the templates existed.
    invitees: [],
    template: "meeting",
    revision: stored.revision && { ...stored.revision, corrects: stored.revision.corrects ?? null },
    segments: stored.segments.map((s) => ({
      ...s,
      speaker: s.speaker ?? (params.get("speakers") === "1" && s.track === "system" ? slot++ : null),
    })),
  };
  const detail = params.get("state") === "draft" ? draftOf(fixture) : fixture;
  const pauseParam = params.get("pause");
  const pickedScope: CaptureScope | null = params.get("scope") === "apps" ? { kind: "apps", apps: PICKED } : null;
  const startReason: PauseReason | null = pauseParam === "paused" || pauseParam === "private" ? pauseParam : null;
  let meeting: Meeting = {
    ...detail.meeting,
    state: params.get("state") === "interrupted" ? "interrupted" : detail.meeting.state,
    recordingMode: params.get("audio") === "not_kept" ? "memory_only" : detail.meeting.recordingMode,
    captureScope: detail.meeting.recordingMode === null ? null : pickedScope,
    // `access=open` stands in for a meeting that the user opened to other programs.
    programAccess: params.get("access") === "open",
    ...(startReason && {
      state: "recording",
      startedAtMs: Date.now() - 75_000,
      endedAtMs: null,
      captureScope: pickedScope ?? { kind: "all" },
    }),
  };
  let pause: Pause | null = startReason && { reason: startReason, sinceS: 30 };
  const sleeps = SLEEPS[params.get("sleep") ?? ""] ?? detail.sleeps;
  let gaps = [
    ...(params.get("gaps") === "spans" ? SPAN_GAPS : detail.gaps),
    ...(params.get("sleep") === "1" ? WAKE_GAPS : []),
  ];
  let audioDeletedAtMs = params.get("audio") === "deleted" ? Date.now() : null;
  let settings: Settings = {
    recordingMode: "recoverable",
    audioRetention: { kind: "days", days: 7 },
    captureScope: pickedScope ?? { kind: "all" },
    autoEnhance: params.get("auto") !== "off",
    // `access=on` and `access=open` stand in for the access of other programs.
    programAccess: params.has("access"),
    // `calendar=on` stands in for the calendar switch. `calendar=denied` and `calendar=revoked` stand in for a
    // "no" of macOS: at the question, or after the user turned the switch on.
    calendar: params.get("calendar") === "on" || params.get("calendar") === "revoked",
    // `callprompt=on` stands in for the call prompt switch.
    callPrompt: params.get("callprompt") === "on",
  };
  // `mic=zoom`: Zoom uses the microphone from the start. `mic=later`: it starts 1.5 s after the page loads.
  const ZOOM: AppRef = { bundleId: "us.zoom.xos", name: "zoom.us" };
  let micApps: AppRef[] = params.get("mic") === "zoom" ? [ZOOM] : [];
  if (params.get("mic") === "later") {
    setTimeout(() => {
      micApps = [ZOOM];
      if (settings.callPrompt) void emit("mic:apps", { apps: micApps } satisfies MicAppsEvent);
    }, 1500);
  }
  // `folders=2`: the folders "Clients" and "Team". The first meeting is in "Clients".
  let folders: Folder[] =
    params.get("folders") === "2"
      ? [
          { id: "fld_clients", name: "Clients", createdAtMs: 1 },
          { id: "fld_team", name: "Team", createdAtMs: 2 },
        ]
      : [];
  const folderOf = new Map<MeetingId, FolderId>(folders.length > 0 ? [[detail.meeting.id, "fld_clients"]] : []);
  const summary = (m: Meeting, span: Pause | null): MeetingSummary => ({
    ...summaryOf(m, span),
    folderId: folderOf.get(m.id) ?? null,
  });
  // As the core: a name of 1 to 60 characters that no other folder has, in any letter case.
  const folderName = (given: string, except: FolderId | null): string => {
    const name = given.trim();
    if (name === "") throw new Error("invalid input: a folder needs a name");
    if ([...name].length > 60) throw new Error("invalid input: a folder name has at most 60 characters");
    if (folders.some((f) => f.id !== except && f.name.toLowerCase() === name.toLowerCase())) {
      throw new Error(`invalid input: a folder with the name “${name}” exists`);
    }
    return name;
  };
  const sortFolders = () => {
    folders = [...folders].sort((a, b) => a.name.toLowerCase().localeCompare(b.name.toLowerCase()));
  };
  let nextFolder = 1;
  // `meetings=0`: no meeting yet. `create_meeting` then gives the mock meeting as a draft.
  let created = params.get("meetings") !== "0";
  let zoomPlaying = false;
  const runningApps = (): RunningApp[] => [
    { bundleId: "com.apple.finder", name: "Finder", playing: false },
    { bundleId: "com.google.Chrome", name: "Google Chrome", playing: true },
    { bundleId: "com.apple.Music", name: "Music", playing: true },
    { bundleId: "com.apple.Notes", name: "Notes", playing: false },
    { bundleId: "com.tinyspeck.slackmacgap", name: "Slack", playing: false },
    { bundleId: "us.zoom.xos", name: "zoom.us", playing: zoomPlaying },
  ];
  // As the sidecar reports it: an app that does not run has its bundle ID as its name.
  const capturing = (): Capturing | null => {
    if (meeting.state !== "recording") return null;
    const apps = runningApps();
    const scope = meeting.captureScope;
    if (scope?.kind !== "apps") {
      return { all: true, apps: apps.filter((a) => a.playing).map((a) => ({ ...a, running: true })) };
    }
    return {
      all: false,
      apps: scope.apps.map(({ bundleId }) => {
        const app = apps.find((a) => a.bundleId === bundleId);
        return app ? { ...app, running: true } : { bundleId, name: bundleId, running: false, playing: false };
      }),
    };
  };
  const reportScope = () => {
    const now = capturing();
    if (now) void emit("capture:scope", { meetingId: meeting.id, ...now } satisfies CaptureScopeEvent);
  };
  const older = params.get("meetings") === "2" ? olderOf(fixture) : null;

  const audio = (): MeetingAudio => {
    if (meeting.recordingMode === null) return { state: "none" };
    if (meeting.recordingMode === "memory_only") return { state: "not_kept" };
    if (audioDeletedAtMs !== null) return { state: "deleted", atMs: audioDeletedAtMs };
    const retention = settings.audioRetention;
    if (meeting.endedAtMs === null || retention.kind === "forever") return { state: "kept", deleteAfterMs: null };
    return { state: "kept", deleteAfterMs: meeting.endedAtMs + retention.days * DAY_MS };
  };
  const sweep = () => {
    const current = audio();
    if (current.state === "kept" && current.deleteAfterMs !== null && current.deleteAfterMs <= Date.now()) {
      audioDeletedAtMs = Date.now();
    }
  };
  const meetingTimeS = () => (meeting.startedAtMs === null ? 0 : (Date.now() - meeting.startedAtMs) / 1000);
  const announce = () => {
    const event: CaptureStateEvent = { meetingId: meeting.id, state: meeting.state, pause, model: { state: "ready" } };
    void emit("capture:state", event);
  };
  const changeState = (change: Partial<Meeting> & Pick<Meeting, "state">) => {
    meeting = { ...meeting, ...change };
    announce();
  };
  // As the sidecar does: one gap for each track, with the span's start and end.
  const endSpan = () => {
    if (!pause) return;
    const endS = meetingTimeS();
    for (const track of ["mic", "system"] as const) {
      const gap: Gap = { track, startS: pause.sinceS, endS, reason: pause.reason };
      gaps = [...gaps, gap];
      void emit("capture:gap", { meetingId: meeting.id, gap } satisfies CaptureGapEvent);
    }
    pause = null;
  };
  const confirmLater = (confirm: () => void) =>
    setTimeout(() => meeting.state === "recording" && confirm(), CONFIRM_MS);

  setInterval(() => {
    if (meeting.state !== "recording") return;
    const levels = pause ? { mic: 0, system: 0 } : { mic: 0.01 + Math.random() * 0.05, system: Math.random() * 0.1 };
    void emit("capture:level", { meetingId: meeting.id, t: meetingTimeS(), levels } satisfies CaptureLevelEvent);
  }, 200);
  setInterval(() => {
    zoomPlaying = !zoomPlaying;
    reportScope();
  }, SCOPE_CHANGE_MS);

  // `model=ready|partial|failed|small_mac` sets where the notes model is, and `searchModel=…` where the search
  // model is. Without it the model is missing.
  const GIB = 2 ** 30;
  const mockModel = (
    param: string | null,
    about: Pick<LanguageModelStatus, "id" | "name" | "quantisation" | "source" | "revision" | "totalBytes" | "minMemoryBytes">,
  ) => {
    let download: LanguageModelDownload =
      param === "ready"
        ? { state: "ready" }
        : param === "partial"
          ? { state: "partial", doneBytes: Math.round(about.totalBytes * 0.16) }
          : param === "failed"
            ? { state: "failed", doneBytes: 0, reason: "invalid input: the download of the model stopped: curl: (6) Could not resolve host: huggingface.co (exit status: 6)" }
            : { state: "missing" };
    let timer: ReturnType<typeof setInterval> | undefined;
    const memoryBytes = (param === "small_mac" ? 4 : 32) * GIB;
    const status = (): LanguageModelStatus => ({
      ...about,
      licence: { name: "Apache License 2.0", url: "https://www.apache.org/licenses/LICENSE-2.0" },
      usableRevision: download.state === "ready" ? about.revision : null,
      memoryBytes,
      supported: memoryBytes >= about.minMemoryBytes,
      ...download,
    });
    const set = (next: LanguageModelDownload) => {
      download = next;
      void emit("model:status", status());
    };
    return {
      status,
      download() {
        if (!status().supported) {
          throw new Error(`invalid input: ${about.name} needs a Mac with ${about.minMemoryBytes / GIB} GB of memory. This Mac has ${memoryBytes / GIB} GB.`);
        }
        if (download.state === "ready" || download.state === "downloading") return;
        let done = "doneBytes" in download ? download.doneBytes : 0;
        set({ state: "downloading", doneBytes: done });
        // The mock download takes about 5 s.
        timer = setInterval(() => {
          done = Math.min(about.totalBytes, done + about.totalBytes / 16);
          if (done < about.totalBytes) return set({ state: "downloading", doneBytes: done });
          clearInterval(timer);
          set({ state: "verifying" });
          setTimeout(() => set({ state: "ready" }), 600);
        }, 300);
      },
      cancel() {
        clearInterval(timer);
        if (download.state === "downloading") set({ state: "partial", doneBytes: download.doneBytes });
      },
      remove() {
        if (download.state === "downloading") throw new Error("invalid input: stop the download first");
        set({ state: "missing" });
      },
    };
  };
  const models = {
    notes: mockModel(params.get("model"), {
      id: "gemma-4-12b-it",
      name: "Gemma 4 12B",
      quantisation: "Q4_K_M",
      source: "bartowski/gemma-4-12B-it-GGUF on Hugging Face",
      revision: "2ae7d41be21ca62de00a2d320ee9cec50daa3aa6",
      totalBytes: 7_662_533_088,
      minMemoryBytes: 16 * GIB,
    }),
    search: mockModel(params.get("searchModel"), {
      id: "qwen3-embedding-0.6b",
      name: "Qwen3-Embedding 0.6B",
      quantisation: "Q8_0",
      source: "Qwen/Qwen3-Embedding-0.6B-GGUF on Hugging Face",
      revision: "370f27d7550e0def9b39c1f16d3fbaa13aa67728",
      totalBytes: 639_150_592,
      minMemoryBytes: 8 * GIB,
    }),
  };
  const modelOf = (args: unknown) => models[(args as { model?: "notes" | "search" }).model ?? "notes"];

  // The enhanced note, as the core writes it for this meeting: headings and list items with block ids.
  const cite = (blockId: string, said: string): Citation[] => {
    const s = detail.segments.find((s) => s.text.includes(said) && !(s.id in detail.echoes));
    if (!s) return [];
    return [
      { blockId, kind: "segment", segmentId: s.id, track: s.track, startS: s.startS, endS: s.endS, text: s.text },
    ];
  };
  const typed = detail.notes?.blocks.find((b) => b.text.includes("Friday"));
  const SECTIONS = [
    { id: "e_h_action", title: "Action items", line: { id: "e_1", text: "Send the revised proposal. (You, due Friday)" } },
    { id: "e_h_open_question", title: "Open questions", line: { id: "e_2", text: "Who owns pricing?" } },
    { id: "e_h_proposal", title: "Suggested, not agreed", line: { id: "e_3", text: "Move the beta to March 15." } },
  ];
  const writtenNote = (revisionId: number): EnhancedNote => ({
    template,
    revision: {
      id: revisionId,
      number: revisionId,
      createdAtMs: Date.now(),
      docJson: {
        type: "doc",
        content: SECTIONS.flatMap((s) => [
          { type: "heading", attrs: { blockId: s.id, level: 2, typedAt: null }, content: [{ type: "text", text: s.title }] },
          {
            type: "bulletList",
            content: [
              {
                type: "listItem",
                attrs: { blockId: s.line.id, typedAt: null },
                content: [{ type: "paragraph", content: [{ type: "text", text: s.line.text }] }],
              },
            ],
          },
        ]),
      },
      blocks: SECTIONS.flatMap((s) => [
        { blockId: s.id, typedAtS: null, text: s.title },
        { blockId: s.line.id, typedAtS: null, text: s.line.text },
      ]),
    },
    citations: [
      ...cite("e_1", "by Friday"),
      ...(typed
        ? [{ blockId: "e_1", kind: "note" as const, noteRevisionId: 1, noteBlockId: typed.blockId, text: typed.text }]
        : []),
      ...cite("e_2", "who owns pricing"),
      ...cite("e_3", "March 15"),
    ],
  });
  const enhanceParam = params.get("enhance");
  let template = "meeting";
  let enhanced: EnhancedNote | null = params.get("enhanced") === "1" ? writtenNote(2) : null;
  let enhanceJob: Job | null =
    enhanceParam === "running"
      ? {
          id: 1,
          meetingId: detail.meeting.id,
          kind: "enhance",
          state: "running",
          attempts: 1,
          error: null,
          createdAtMs: Date.now(),
          startedAtMs: Date.now(),
          finishedAtMs: null,
          progress: params.get("parts") ? { done: 2, of: Number(params.get("parts")) } : null,
          version: 4,
        }
      : null;
  const reportJob = (change: Partial<Job>) => {
    if (!enhanceJob) return;
    enhanceJob = { ...enhanceJob, ...change, version: enhanceJob.version + 1 };
    void emit("job:state", enhanceJob);
  };
  // The job of the mock: 2.5 s of work, then the note.
  const startEnhanceJob = (): Job => {
    const now = Date.now();
    enhanceJob = {
      id: (enhanceJob?.id ?? 0) + 1,
      meetingId: meeting.id,
      kind: "enhance",
      state: "queued",
      attempts: 0,
      error: null,
      createdAtMs: now,
      startedAtMs: null,
      finishedAtMs: null,
      progress: null,
      version: 0,
    };
    const queued = enhanceJob;
    void emit("job:state", queued);
    setTimeout(() => reportJob({ state: "running", attempts: 1, startedAtMs: Date.now() }), 300);
    // `parts=3` gives a long meeting: the job reports each part.
    const parts = Number(params.get("parts") ?? 1);
    for (let done = 0; done <= parts; done++) {
      setTimeout(() => reportJob({ progress: { done, of: parts } }), 400 + (2300 * done) / parts);
    }
    setTimeout(() => {
      if (enhanceParam === "fail") {
        reportJob({
          state: "failed",
          finishedAtMs: Date.now(),
          error: "language model: the model program stopped before it answered: out of memory",
        });
        return;
      }
      enhanced = writtenNote((enhanced?.revision.id ?? 1) + 1);
      reportJob({ state: "done", finishedAtMs: Date.now() });
    }, 2800);
    return queued;
  };

  const deleted = new Set<MeetingId>();
  let participants: Participant[] = detail.participants;
  mockIPC(
    (cmd, args) => {
      if (cmd === "delete_meeting") {
        const { id } = args as { id: MeetingId };
        if (id === meeting.id && meeting.state === "recording") {
          throw new Error("invalid input: cannot delete a meeting that is recording. Stop the recording first");
        }
        deleted.add(id);
        return null;
      }
      if (CHANGES.has(cmd) && (args as { id: MeetingId }).id !== meeting.id) {
        throw new Error("The mock changes only the first meeting.");
      }
      switch (cmd) {
        case "list_meetings":
          if (!created) return [];
          return [summary(meeting, pause), ...(older ? [summary(older.meeting, null)] : [])].filter(
            (m) => !deleted.has(m.id),
          );
        case "create_meeting":
          if (created) throw new Error("The mock makes one meeting, and only with meetings=0.");
          created = true;
          meeting = { ...meeting, state: "draft", startedAtMs: null, endedAtMs: null };
          return meeting;
        // The mock imports two files: the first is the mock meeting after 1.5 s, the second is not audio.
        case "import_audio_files": {
          const first = { file: "Board call 12 March.m4a", position: 1, of: 2 };
          const second = { file: "notes.wav", position: 2, of: 2 };
          void emit("import:state", { ...first, state: "running" } satisfies ImportEvent);
          setTimeout(() => {
            void emit("import:state", { ...first, state: "done", meetingId: meeting.id } satisfies ImportEvent);
            void emit("import:state", { ...second, state: "running" } satisfies ImportEvent);
          }, 1500);
          setTimeout(
            () =>
              void emit("import:state", {
                ...second,
                state: "failed",
                reason: "capture: import failed: audio_unreadable: macOS cannot read this file as audio",
                meetingId: null,
              } satisfies ImportEvent),
            2500,
          );
          return 2;
        }
        case "list_folders":
          return folders;
        case "create_folder": {
          const name = folderName((args as { name: string }).name, null);
          const folder: Folder = { id: `fld_new${nextFolder++}`, name, createdAtMs: Date.now() };
          folders = [...folders, folder];
          sortFolders();
          return folder;
        }
        case "rename_folder": {
          const { id, name } = args as { id: FolderId; name: string };
          const next = folderName(name, id);
          folders = folders.map((f) => (f.id === id ? { ...f, name: next } : f));
          sortFolders();
          return null;
        }
        case "delete_folder": {
          const { id } = args as { id: FolderId };
          folders = folders.filter((f) => f.id !== id);
          for (const [meetingId, folderId] of folderOf) if (folderId === id) folderOf.delete(meetingId);
          return null;
        }
        case "set_meeting_folder": {
          const { id, folder } = args as { id: MeetingId; folder: FolderId | null };
          // `folder=fail` stands in for an error of the core.
          if (params.get("folder") === "fail") throw new Error("not found: folder");
          if (folder) folderOf.set(id, folder);
          else folderOf.delete(id);
          return null;
        }
        case "mic_apps":
          return settings.callPrompt ? micApps : [];
        case "call_attention":
          return null;
        case "get_meeting":
          if (deleted.has((args as { id: MeetingId }).id)) throw new Error("not found: meeting");
          if ((args as { id: MeetingId }).id === older?.meeting.id) return older;
          return {
            ...detail,
            enhanced,
            enhanceJob,
            participants,
            gaps,
            sleeps,
            pause,
            capturing: capturing(),
            meeting: { ...meeting, audio: audio() },
            // `people=1` stands in for a meeting with a calendar event.
            invitees: params.get("people") === "1" ? ["Priya Shah", "Omar Haddad"] : [],
            template,
          };
        case "rename_speaker": {
          const { track, speaker, name } = args as { track: Track; speaker: number; name: string };
          participants = participants.filter((p) => p.track !== track || p.speaker !== speaker);
          if (name.trim()) participants = [...participants, { track, speaker, name: name.trim() }];
          return null;
        }
        case "language_model_status":
          return modelOf(args).status();
        case "download_language_model":
          modelOf(args).download();
          return null;
        case "cancel_language_model_download":
          modelOf(args).cancel();
          return null;
        case "delete_language_model":
          modelOf(args).remove();
          return null;
        case "speaker_names":
          return [...new Set(["Priya Raman", "George", ...participants.map((p) => p.name)])].sort();
        case "save_notes":
          return detail.evidence;
        case "enhance_notes": {
          if (meeting.state === "recording") {
            throw new Error("invalid input: the meeting records. Stop the recording first.");
          }
          return startEnhanceJob();
        }
        case "save_enhanced_notes": {
          const { revisionId, docJson, blocks } = args as {
            revisionId: number;
            docJson: EnhancedNote["revision"]["docJson"];
            blocks: CitedBlockInput[];
          };
          if (!enhanced || enhanced.revision.id !== revisionId) {
            throw new Error(`not found: enhanced note ${revisionId} of meeting ${meeting.id}`);
          }
          const before = enhanced.citations;
          const citations: Citation[] = blocks.flatMap((b) =>
            b.sources.flatMap((source): Citation[] => {
              if ("note" in source) {
                const note = before.find((c) => c.kind === "note" && c.noteBlockId === source.note);
                return note ? [{ ...note, blockId: b.blockId }] : [];
              }
              const s = detail.segments.find((s) => s.id === source.segment);
              if (!s) throw new Error(`invalid input: the source ${source.segment} is not text of this meeting`);
              return [
                {
                  blockId: b.blockId,
                  kind: "segment",
                  segmentId: s.id,
                  track: s.track,
                  startS: s.startS,
                  endS: s.endS,
                  text: s.text,
                },
              ];
            }),
          );
          enhanced = {
            template: enhanced.template,
            revision: {
              ...enhanced.revision,
              docJson,
              blocks: blocks.map((b) => ({ blockId: b.blockId, typedAtS: null, text: b.text })),
            },
            citations,
          };
          return citations;
        }
        case "search":
          return [detail, ...(older ? [older] : [])]
            .filter((d) => !deleted.has(d.meeting.id))
            .flatMap((d) => searchOf(d, d === detail ? meeting.title : d.meeting.title, (args as { query: string }).query));
        case "search_with_meaning": {
          if (models.search.status().state !== "ready") return { state: "no_model" } satisfies MeaningSearch;
          if (meeting.state === "recording") return { state: "recording" } satisfies MeaningSearch;
          const title = (d: MeetingDetail) => (d === detail ? meeting.title : d.meeting.title);
          const all = [detail, ...(older ? [older] : [])].filter((d) => !deleted.has(d.meeting.id));
          const query = (args as { query: string }).query;
          const hits = all.flatMap((d) => searchOf(d, title(d), query));
          if (!/[\p{L}\p{N}]/u.test(query)) return { state: "ready", hits: [], unread: 0 } satisfies MeaningSearch;
          // The stand-in for the meaning: the first lines of each meeting that are not hits by their words.
          const have = new Set(hits.map((h) => h.reference));
          const near: SearchHit[] = all.flatMap((d) =>
            d.segments
              .filter((s) => !(s.id in d.echoes) && !have.has(s.id))
              .slice(0, 2)
              .map((s) => ({
                meetingId: d.meeting.id,
                meetingTitle: title(d),
                meetingAtMs: d.meeting.startedAtMs ?? d.meeting.createdAtMs,
                kind: "segment",
                reference: s.id,
                startS: s.startS,
                who: s.track === "mic" ? "You" : "Them",
                snippet: [{ text: s.text, hit: false }],
                matched: "meaning",
              })),
          );
          return { state: "ready", hits: [...hits, ...near], unread: Number(params.get("unread") ?? 0) } satisfies MeaningSearch;
        }
        case "note_templates":
          return NOTE_TEMPLATES;
        case "set_meeting_template":
          // `template=fail` stands in for a core that cannot store the choice.
          if (params.get("template") === "fail") throw new Error("the template is not stored");
          template = (args as { template: string }).template;
          return undefined;
        case "set_meeting_program_access":
          meeting = { ...meeting, programAccess: (args as { open: boolean }).open };
          return undefined;
        case "calendar_access":
          return params.get("calendar") === "denied" || params.get("calendar") === "revoked" ? "denied" : "granted";
        case "program_access_command":
          return { command: "/Applications/Bircher.app/Contents/MacOS/bircher", args: ["--mcp"] };
        case "save_meeting_file":
          // `save=cancel` stands in for a closed save panel.
          return params.get("save") === "cancel" ? null : "/Users/you/Documents/Echo check 2026-11-27.md";
        case "ask_meetings": {
          // `chat=busy` stands in for an enhanced note in work. A question with "kubernetes" has no answer.
          const { scope, question } = args as { scope: ChatScope; question: string };
          const answer = (): ChatAnswer => {
            if (models.notes.status().state !== "ready") return { state: "no_model" };
            if (meeting.state === "recording") return { state: "recording" };
            if (params.get("chat") === "busy") return { state: "busy" };
            const all = [detail, ...(older && scope.kind === "all" ? [older] : [])].filter((d) => !deleted.has(d.meeting.id));
            const lines: ChatLine[] = all.flatMap((d) =>
              d.segments
                .filter((s) => !(s.id in d.echoes))
                .map((s) => ({
                  meetingId: d.meeting.id,
                  meetingTitle: d === detail ? meeting.title : d.meeting.title,
                  meetingAtMs: d.meeting.startedAtMs ?? d.meeting.createdAtMs,
                  kind: "segment" as const,
                  reference: s.id,
                  startS: s.startS,
                  who: s.track === "mic" ? "You" : "Them",
                  text: s.text,
                })),
            );
            if (/kubernetes/i.test(question) || lines.length === 0) return { state: "no_answer", read: lines.length };
            const cited = lines.slice(0, 2);
            // "differ" in the question: the mock answer says that the meetings do not agree.
            const last = cited[cited.length - 1];
            return {
              state: "answered",
              statements: cited.map((line) => ({ text: line.text, lines: [line] })),
              later:
                /differ/i.test(question) && last
                  ? { meetingId: last.meetingId, title: last.meetingTitle, atMs: last.meetingAtMs }
                  : null,
            };
          };
          // The mock model answers after 1.5 s.
          return new Promise((resolve) => setTimeout(() => resolve(answer()), 1500));
        }
        case "get_settings":
          return settings;
        case "set_settings": {
          const next = (args as { settings: Settings }).settings;
          const scope = next.captureScope;
          if (scope.kind === "apps" && (scope.apps.length === 0 || scope.apps.length > 32)) {
            throw new Error("The capture scope needs 1 to 32 apps.");
          }
          // As the core: the watch reports its list when it starts, and an empty list when it ends.
          if (next.callPrompt !== settings.callPrompt) {
            setTimeout(() => void emit("mic:apps", { apps: next.callPrompt ? micApps : [] } satisfies MicAppsEvent), 200);
          }
          settings = next;
          sweep();
          return null;
        }
        case "list_apps":
          if (params.get("listapps") === "fail") throw new Error("bircher-capture apps exited with status 1.");
          return runningApps();
        case "delete_audio":
          audioDeletedAtMs = Date.now();
          return null;
        case "start_capture": {
          const mode = (args as { mode?: RecordingMode }).mode ?? settings.recordingMode;
          pause = null;
          const { captureScope } = settings;
          changeState({ state: "recording", startedAtMs: Date.now(), endedAtMs: null, recordingMode: mode, captureScope });
          // The sidecar reports the scope after `started`.
          setTimeout(reportScope, 300);
          return null;
        }
        case "stop_capture":
          endSpan();
          changeState({ state: "stopped", endedAtMs: Date.now() });
          sweep();
          // The core starts the note when the recording ends, the setting is on and the model is on this Mac.
          if (settings.autoEnhance && models.notes.status().state === "ready") startEnhanceJob();
          return null;
        case "pause_capture": {
          if (meeting.state !== "recording") throw new Error("The meeting is not recording.");
          const { reason } = args as { reason: PauseReason };
          confirmLater(() => {
            // The sidecar ignores a pause with the reason of the open span. Another reason ends the span and starts one.
            if (pause?.reason === reason) return;
            endSpan();
            pause = { reason, sinceS: meetingTimeS() };
            announce();
          });
          return null;
        }
        case "resume_capture":
          if (meeting.state !== "recording") throw new Error("The meeting is not recording.");
          confirmLater(() => {
            if (!pause) return;
            endSpan();
            announce();
          });
          return null;
        default:
          return null;
      }
    },
    { shouldMockEvents: true },
  );
}

function draftOf(detail: MeetingDetail): MeetingDetail {
  return {
    ...detail,
    meeting: {
      ...detail.meeting,
      state: "draft",
      startedAtMs: null,
      endedAtMs: null,
      recordingMode: null,
      captureScope: null,
    },
    revision: null,
    segments: [],
    gaps: [],
    sleeps: [],
    notes: null,
    evidence: [],
    echoes: {},
  };
}

function olderOf(detail: MeetingDetail): MeetingDetail {
  const meeting: Meeting = {
    ...detail.meeting,
    id: `${detail.meeting.id}-older`,
    title: "Earlier meeting",
    createdAtMs: detail.meeting.createdAtMs - DAY_MS,
    captureScope: { kind: "apps", apps: [{ bundleId: "us.zoom.xos", name: "zoom.us" }] },
  };
  return { ...detail, pause: null, capturing: null, meeting };
}

/**
 * A simple stand-in for the search of the core: a text is a hit when it has each word of the query, in any case.
 * The core also finds other forms of a word and puts the best text first.
 */
function searchOf(detail: MeetingDetail, title: string, query: string): SearchHit[] {
  const words: string[] = query.toLowerCase().match(/[\p{L}\p{N}]+/gu) ?? [];
  if (words.length === 0) return [];
  const texts: Pick<SearchHit, "kind" | "reference" | "startS" | "who" | "snippet">[] = [];
  const add = (kind: SearchHit["kind"], reference: string | null, startS: number | null, who: string | null, text: string) => {
    const lower = text.toLowerCase();
    if (!words.every((w) => lower.includes(w))) return;
    const pattern = new RegExp(`(${words.join("|")})`, "giu");
    const snippet = text
      .split(pattern)
      .filter((part) => part !== "")
      .map((part) => ({ text: part, hit: words.includes(part.toLowerCase()) }));
    texts.push({ kind, reference, startS, who, snippet });
  };
  add("title", null, null, null, title);
  for (const s of detail.segments) {
    if (!(s.id in detail.echoes)) add("segment", s.id, s.startS, s.track === "mic" ? "You" : "Them", s.text);
  }
  for (const b of detail.notes?.blocks ?? []) add("note", b.blockId, null, null, b.text);
  for (const b of detail.enhanced?.revision.blocks ?? []) add("enhanced", b.blockId, null, null, b.text);
  return texts.map((t) => ({
    meetingId: detail.meeting.id,
    meetingTitle: title,
    meetingAtMs: detail.meeting.startedAtMs ?? detail.meeting.createdAtMs,
    matched: "all_words",
    ...t,
  }));
}

function summaryOf(meeting: Meeting, pause: Pause | null): Omit<MeetingSummary, "folderId"> {
  return { id: meeting.id, title: meeting.title, createdAtMs: meeting.createdAtMs, state: meeting.state, pause };
}
