import type { JSONContent } from "@tiptap/core";
import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

import type {
  AppRef,
  BlockInput,
  Folder,
  FolderId,
  CaptureGapEvent,
  CaptureLevelEvent,
  CaptureScopeEvent,
  CaptureProvisionalEvent,
  CaptureSegmentsEvent,
  CaptureSleepEvent,
  CaptureStateEvent,
  CaptureWarningEvent,
  Citation,
  CitedBlockInput,
  EvidenceLink,
  Job,
  LanguageModelStatus,
  Meeting,
  MeetingDetail,
  MeetingId,
  MeetingSummary,
  ImportEvent,
  MicAppsEvent,
  CalendarAccess,
  ProgramCommand,
  PauseReason,
  RecordingMode,
  RunningApp,
  ChatAnswer,
  ChatScope,
  MeaningSearch,
  ModelRole,
  NoteTemplate,
  SearchHit,
  Settings,
  TemplateId,
  Track,
} from "./types";

export const api = {
  listMeetings: () => invoke<MeetingSummary[]>("list_meetings"),
  /** The texts of all meetings that hold the words of the query, best first. */
  search: (query: string) => invoke<SearchHit[]>("search", { query }),
  /**
   * The search with the search model: the texts with all the words, then the texts with the nearest meaning. It
   * takes about 2 s when the model is not in memory.
   */
  searchWithMeaning: (query: string) => invoke<MeaningSearch>("search_with_meaning", { query }),
  /**
   * Asks the notes model a question about one meeting or about all meetings. It takes 10 to 30 s. The core stores
   * nothing of the question or the answer.
   */
  askMeetings: (scope: ChatScope, question: string) => invoke<ChatAnswer>("ask_meetings", { scope, question }),
  /**
   * Shows the save panel and writes `text`, the Markdown of the meeting, to the file that the user chooses.
   * The answer is the path of the file, or null when the user closed the panel.
   */
  saveMeetingFile: (id: MeetingId, text: string) => invoke<string | null>("save_meeting_file", { id, text }),
  createMeeting: (title: string) => invoke<Meeting>("create_meeting", { title }),
  /**
   * Asks for audio files in an open panel of the app and makes one meeting from each. The answer is the number
   * of files, or null when the user closed the panel. Each file reports with `import:state` events.
   */
  importAudioFiles: () => invoke<number | null>("import_audio_files"),
  /** The folders, sorted by name. */
  listFolders: () => invoke<Folder[]>("list_folders"),
  /** An error when the name is empty, has more than 60 characters, or is the name of another folder. */
  createFolder: (name: string) => invoke<Folder>("create_folder", { name }),
  renameFolder: (id: FolderId, name: string) => invoke<void>("rename_folder", { id, name }),
  /** Deletes the folder. Its meetings stay, in no folder. */
  deleteFolder: (id: FolderId) => invoke<void>("delete_folder", { id }),
  /** Puts the meeting in a folder, or with null in no folder. */
  setMeetingFolder: (id: MeetingId, folder: FolderId | null) => invoke<void>("set_meeting_folder", { id, folder }),
  /** The apps that use a microphone now. Empty while the call prompt is off. Each change comes as `mic:apps`. */
  micApps: () => invoke<AppRef[]>("mic_apps"),
  /** Asks for the attention of the user in the Dock, once. Nothing happens while the app is in front. */
  callAttention: () => invoke<void>("call_attention"),
  renameMeeting: (id: MeetingId, title: string) => invoke<void>("rename_meeting", { id, title }),
  getMeeting: (id: MeetingId) => invoke<MeetingDetail>("get_meeting", { id }),
  /** Without `mode`, the core uses the `recordingMode` setting. */
  startCapture: (id: MeetingId, mode?: RecordingMode) => invoke<void>("start_capture", { id, mode }),
  stopCapture: (id: MeetingId) => invoke<void>("stop_capture", { id }),
  /** The new `pause` arrives in `capture:state`, which can come after the promise resolves. */
  pauseCapture: (id: MeetingId, reason: PauseReason) => invoke<void>("pause_capture", { id, reason }),
  resumeCapture: (id: MeetingId) => invoke<void>("resume_capture", { id }),
  saveNotes: (id: MeetingId, docJson: JSONContent, blocks: BlockInput[]) =>
    invoke<EvidenceLink[]>("save_notes", { id, docJson, blocks }),
  /**
   * Puts the job that writes the enhanced note in the queue. Each change of the job comes as a `job:state` event.
   * When the job is `done`, `get_meeting` has the note.
   */
  enhanceNotes: (id: MeetingId) => invoke<Job>("enhance_notes", { id }),
  /**
   * Stores the user's edit of one enhanced note. `revisionId` is `enhanced.revision.id` of the note that the edit
   * started from. A block keeps only the sources named here.
   */
  saveEnhancedNotes: (id: MeetingId, revisionId: number, docJson: JSONContent, blocks: CitedBlockInput[]) =>
    invoke<Citation[]>("save_enhanced_notes", { id, revisionId, docJson, blocks }),
  /** The templates of the enhanced note, in the order of the list. */
  noteTemplates: () => invoke<NoteTemplate[]>("note_templates"),
  /** The next enhanced note of the meeting uses this template. The note that exists does not change. */
  setMeetingTemplate: (id: MeetingId, template: TemplateId) =>
    invoke<void>("set_meeting_template", { id, template }),
  rebuildTranscript: (id: MeetingId) => invoke<void>("rebuild_transcript", { id }),
  deleteAudio: (id: MeetingId) => invoke<void>("delete_audio", { id }),
  /** Deletes the meeting with its audio, notes and transcript. The core refuses a meeting that records. */
  deleteMeeting: (id: MeetingId) => invoke<void>("delete_meeting", { id }),
  getSettings: () => invoke<Settings>("get_settings"),
  setSettings: (settings: Settings) => invoke<void>("set_settings", { settings }),
  /** Opens a meeting to other programs on this Mac, or closes it. */
  setMeetingProgramAccess: (id: MeetingId, open: boolean) =>
    invoke<void>("set_meeting_program_access", { id, open }),
  programAccessCommand: () => invoke<ProgramCommand>("program_access_command"),
  /** With `ask`, macOS asks the user for the calendar when it did not ask before. */
  calendarAccess: (ask: boolean) => invoke<CalendarAccess>("calendar_access", { ask }),
  listApps: () => invoke<RunningApp[]>("list_apps"),
  /**
   * Names a speaker slot of the latest transcript revision. An empty name removes the name. After a recording
   * the change is a new revision with new segment ids, so load the meeting again.
   */
  renameSpeaker: (id: MeetingId, track: Track, speaker: number, name: string) =>
    invoke<void>("rename_speaker", { id, track, speaker, name }),
  /** Each name a speaker has in any meeting. */
  speakerNames: () => invoke<string[]>("speaker_names"),
  languageModelStatus: (model: ModelRole = "notes") => invoke<LanguageModelStatus>("language_model_status", { model }),
  /** Starts or continues the download. Each change comes as a `model:status` event. */
  downloadLanguageModel: (model: ModelRole = "notes") => invoke<void>("download_language_model", { model }),
  cancelLanguageModelDownload: (model: ModelRole = "notes") => invoke<void>("cancel_language_model_download", { model }),
  deleteLanguageModel: (model: ModelRole = "notes") => invoke<void>("delete_language_model", { model }),
};

export interface CoreEvents {
  "capture:state": CaptureStateEvent;
  "capture:level": CaptureLevelEvent;
  "capture:segments": CaptureSegmentsEvent;
  "capture:provisional": CaptureProvisionalEvent;
  "capture:gap": CaptureGapEvent;
  "capture:warning": CaptureWarningEvent;
  "capture:sleep": CaptureSleepEvent;
  "capture:scope": CaptureScopeEvent;
  "model:status": LanguageModelStatus;
  "job:state": Job;
  "mic:apps": MicAppsEvent;
  "import:state": ImportEvent;
}

/**
 * Gives `set` the status of one model now and at each change. A `model:status` event comes for each model: only
 * the events of this one go to `set`.
 */
export function watchModel(
  role: ModelRole,
  set: (status: LanguageModelStatus) => void,
  failed: (e: unknown) => void = () => {},
): () => void {
  let id: string | null = null;
  api.languageModelStatus(role).then((status) => {
    id = status.id;
    set(status);
  }, failed);
  return subscribe([onCoreEvent("model:status", (status) => status.id === id && set(status))]);
}

export function onCoreEvent<K extends keyof CoreEvents>(
  name: K,
  handler: (payload: CoreEvents[K]) => void,
): Promise<UnlistenFn> {
  return listen<CoreEvents[K]>(name, (event) => handler(event.payload));
}

/** Subscribes to several events and returns one function that removes them all, even if called early. */
export function subscribe(subscriptions: Promise<UnlistenFn>[]): () => void {
  let disposed = false;
  const unlisteners: UnlistenFn[] = [];
  for (const s of subscriptions) {
    void s.then((unlisten) => (disposed ? unlisten() : unlisteners.push(unlisten)));
  }
  return () => {
    disposed = true;
    unlisteners.forEach((unlisten) => unlisten());
  };
}

export function errorMessage(error: unknown): string {
  return typeof error === "string" ? error : error instanceof Error ? error.message : String(error);
}
