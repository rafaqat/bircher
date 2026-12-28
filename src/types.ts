// Mirrors the serde shapes in src-tauri/src/domain.rs and src-tauri/src/events.rs.
import type { JSONContent } from "@tiptap/core";

export type Track = "mic" | "system";
export type MeetingId = string;
export type FolderId = string;

/** A folder of meetings. A meeting is in one folder or in none. */
export interface Folder {
  id: FolderId;
  name: string;
  createdAtMs: number;
}
export type SegmentId = string;
export type BlockId = string;
export type RevisionId = number;

export type MeetingState = "draft" | "recording" | "stopped" | "interrupted";

/** `paused` puts the recording on hold, `private` takes it off the record. Both record and transcribe nothing. */
export type PauseReason = "paused" | "private";

/** A span that runs now. `sinceS` is the meeting time at which it started. */
export interface Pause {
  reason: PauseReason;
  sinceS: number;
}

export type RecordingMode = "recoverable" | "memory_only";

export type Retention = { kind: "days"; days: number } | { kind: "forever" };

/** An app the user picked. `name` is the name the user saw when they picked it, so it shows while the app does not run. */
export interface AppRef {
  bundleId: string;
  name: string;
}

/** Which apps the system track holds. The core refuses an `apps` scope with no app. */
export type CaptureScope = { kind: "all" } | { kind: "apps"; apps: AppRef[] };

export interface Settings {
  recordingMode: RecordingMode;
  audioRetention: Retention;
  captureScope: CaptureScope;
  /** The end of a recording starts the enhanced note, with no click. */
  autoEnhance: boolean;
  /** Other programs on this Mac can read the meetings that the user opened to them. */
  programAccess: boolean;
  /** A new meeting with no title gets the title and the people of the calendar event that runs now. */
  calendar: boolean;
  /** The app offers to record when another app starts to use a microphone. Off: the core does not look. */
  callPrompt: boolean;
}

/** The apps that use a microphone now. Empty while `Settings.callPrompt` is off. */
export interface MicAppsEvent {
  apps: AppRef[];
}

/**
 * One file of an import of audio files. `position` is the place of the file in the import, from 1, and `of` is
 * the number of files. A file that failed with a `meetingId` is that meeting, without a transcript.
 */
export type ImportEvent = { file: string; position: number; of: number } & (
  | { state: "running" }
  | { state: "done"; meetingId: MeetingId }
  | { state: "failed"; reason: string; meetingId: MeetingId | null }
);

/** What macOS lets the app do with the calendar. `not_asked`: macOS did not ask the user yet. */
export type CalendarAccess = "granted" | "denied" | "not_asked";

/** What an MCP client starts to reach Bircher: the app itself with one argument. */
export interface ProgramCommand {
  command: string;
  args: string[];
}

/** An app from `list_apps`. */
export interface RunningApp {
  bundleId: string;
  name: string;
  playing: boolean;
}

/** An app in the scope of a running capture. `running`: it has an audio process. `playing`: it plays audio now. */
export interface ScopeApp {
  bundleId: string;
  name: string;
  running: boolean;
  playing: boolean;
}

/** What the system track holds now. With `all`, `apps` lists the apps that play audio now. */
export interface Capturing {
  all: boolean;
  apps: ScopeApp[];
}

export type MeetingAudio =
  | { state: "none" }
  /** `deleteAfterMs` is null while the meeting records and when retention is forever. */
  | { state: "kept"; deleteAfterMs: number | null }
  | { state: "deleted"; atMs: number }
  | { state: "not_kept" };

export interface Word {
  w: string;
  s: number;
  e: number;
  c: number;
}

export interface Meeting {
  id: MeetingId;
  title: string;
  createdAtMs: number;
  startedAtMs: number | null;
  endedAtMs: number | null;
  timezone: string;
  state: MeetingState;
  audioDir: string;
  /** Null for a draft. */
  recordingMode: RecordingMode | null;
  audio: MeetingAudio;
  /** The scope the capture used. Null for a meeting recorded before scopes existed, which held all apps. */
  captureScope: CaptureScope | null;
  /** The user opened this meeting to other programs. They read it only while `Settings.programAccess` is on. */
  programAccess: boolean;
}

export type SearchKind = "title" | "segment" | "note" | "enhanced";

/** One text that `search` found. */
export interface SearchHit {
  meetingId: MeetingId;
  meetingTitle: string;
  /** The start of the meeting, or its creation when it has no recording. */
  meetingAtMs: number;
  kind: SearchKind;
  /** The segment or the note block. A title has none. */
  reference: string | null;
  startS: number | null;
  /** The speaker of a segment. */
  who: string | null;
  /** The text around the words of the query. A part with `hit` is a word of the query. */
  snippet: { text: string; hit: boolean }[];
  matched: SearchMatch;
}

/**
 * Why a text is a hit: it has each word of the query, it has some of the words, or the search model puts its
 * meaning near the meaning of the query.
 */
export type SearchMatch = "all_words" | "some_words" | "meaning";

/** The answer of `search_with_meaning`. */
export type MeaningSearch =
  /** `unread`: how many texts of all meetings the search model has not read yet. */
  | { state: "ready"; hits: SearchHit[]; unread: number }
  /** The search model is not on this Mac. */
  | { state: "no_model" }
  /** A recording runs. The speech models come first, so the search model does not run. */
  | { state: "recording" };

/** What a question to the meeting chat is about. */
export type ChatScope = { kind: "meeting"; id: MeetingId } | { kind: "all" };

/** One line of a meeting that the notes model read for a question: a transcript line or a block of the typed notes. */
export interface ChatLine {
  meetingId: MeetingId;
  meetingTitle: string;
  meetingAtMs: number;
  kind: "segment" | "note";
  reference: string;
  startS: number | null;
  who: string | null;
  text: string;
}

/** One statement of an answer. A quote of the model is in each of its lines. */
export interface ChatStatement {
  text: string;
  lines: ChatLine[];
}

/** A meeting that an answer cites. */
export interface ChatMeeting {
  meetingId: MeetingId;
  title: string;
  atMs: number;
}

/** The answer of `ask_meetings`. */
export type ChatAnswer =
  /** `later` is set when the cited meetings do not agree: it is the latest of them. */
  | { state: "answered"; statements: ChatStatement[]; later: ChatMeeting | null }
  /** The `read` lines that the model read do not answer the question. */
  | { state: "no_answer"; read: number }
  | { state: "no_model" }
  | { state: "recording" }
  /** The notes model writes an enhanced note now. */
  | { state: "busy" };

/** The models that the app can download: one writes the enhanced notes, one reads the texts for the search. */
export type ModelRole = "notes" | "search";

export interface MeetingSummary {
  id: MeetingId;
  title: string;
  createdAtMs: number;
  state: MeetingState;
  pause: Pause | null;
  /** The folder of the meeting. Null: the meeting is in no folder. */
  folderId: FolderId | null;
}

export interface TranscriptRevision {
  id: RevisionId;
  number: number;
  source: "live" | "batch";
  asrModel: string | null;
  createdAtMs: number;
  /** The revision that this one corrects: the same words with a change by the user. */
  corrects: RevisionId | null;
}

export interface Segment {
  id: SegmentId;
  track: Track;
  startS: number;
  endS: number;
  text: string;
  words: Word[];
  /** The speaker slot of the words, when the speaker model gave one. It names one voice in one revision. */
  speaker: number | null;
  closed: boolean;
}

/** The name the user gave to one speaker slot of a transcript revision. */
export interface Participant {
  track: Track;
  speaker: number;
  name: string;
}

/** `paused` and `private` are spans the user asked for. The others are device faults. */
export type GapReason = "device_change" | "dropout" | "unavailable" | PauseReason;

export interface Gap {
  track: Track;
  startS: number;
  endS: number;
  reason: GapReason;
}

/** The Mac slept at meeting time `atS` for `sleptS` seconds. `ended`: the sleep ended the recording at `atS`. */
export interface Sleep {
  atS: number;
  sleptS: number;
  ended: boolean;
}

export type ModelState = "downloading" | "loading" | "ready";

export interface ModelStatus {
  state: ModelState;
  progress?: number;
}

export interface Levels {
  mic?: number;
  system?: number;
}

export interface NoteBlock {
  blockId: BlockId;
  typedAtS: number | null;
  text: string;
}

export interface NoteRevision {
  id: number;
  number: number;
  docJson: JSONContent;
  blocks: NoteBlock[];
  createdAtMs: number;
}

export interface EvidenceLink {
  blockId: BlockId;
  segmentId: SegmentId;
  kind: "typed_during";
}

/** The text that holds the evidence of a block of the enhanced note: a transcript segment or a typed note. */
export type Source = { segment: SegmentId } | { note: BlockId };

/**
 * One source of one block of the enhanced note, with its text. A segment of an older transcript revision keeps its
 * text and its time.
 */
export type Citation = { blockId: BlockId } & (
  | { kind: "segment"; segmentId: SegmentId; track: Track; startS: number; endS: number; text: string }
  | { kind: "note"; noteRevisionId: number; noteBlockId: BlockId; text: string }
);

/** The latest note that the language model wrote, with the edits of the user. */
export interface EnhancedNote {
  revision: NoteRevision;
  /** The template that the model wrote this note with. */
  template: TemplateId;
  /** In the order of the blocks. */
  citations: Citation[];
}

/** A block of the enhanced note, as `save_enhanced_notes` takes it. */
export interface CitedBlockInput {
  blockId: BlockId;
  text: string;
  sources: Source[];
}

export type JobState = "queued" | "running" | "done" | "failed";

/** Work on a meeting after its recording. It continues after a stop of the app. */
export interface Job {
  id: number;
  meetingId: MeetingId;
  /** `enhance` writes the enhanced note. `embed` gives the texts of the meeting their vectors for the search. */
  kind: "enhance" | "embed";
  state: JobState;
  /** How many times the job started. */
  attempts: number;
  /** Why the job failed. */
  error: string | null;
  createdAtMs: number;
  startedAtMs: number | null;
  finishedAtMs: number | null;
  /** How far the job is: `done` of its `of` model calls have their answer. */
  progress: JobProgress | null;
  /** Grows with each change of the job. Of two reports of one job, the higher number is the newer one. */
  version: number;
}

export interface JobProgress {
  done: number;
  of: number;
}

export interface MeetingDetail {
  meeting: Meeting;
  revision: TranscriptRevision | null;
  segments: Segment[];
  /** The speakers of `revision` that have a name. */
  participants: Participant[];
  gaps: Gap[];
  /** In time order. */
  sleeps: Sleep[];
  notes: NoteRevision | null;
  evidence: EvidenceLink[];
  enhanced: EnhancedNote | null;
  /** The latest job that writes the enhanced note, in any state. */
  enhanceJob: Job | null;
  /** Mic segment id to the system segment it repeats: speaker audio that reached the microphone. */
  echoes: Record<SegmentId, SegmentId>;
  pause: Pause | null;
  /** Null when the meeting does not record. */
  capturing: Capturing | null;
  /** The names of the other people of the calendar event of the meeting. Empty with no event. */
  invitees: string[];
  /** The template of the enhanced note that the meeting gets next. */
  template: TemplateId;
}

/** The id of a template of the enhanced note, for example `meeting` or `talk`. */
export type TemplateId = string;

/** A template of the enhanced note: what the model looks for, and which sections the note has. */
export interface NoteTemplate {
  id: TemplateId;
  name: string;
  /** What the note holds, for example "decisions, action items, open questions". */
  about: string;
}

export type LanguageModelDownload =
  | { state: "missing" }
  /** A download stopped. The next one continues after `doneBytes`. */
  | { state: "partial"; doneBytes: number }
  | { state: "downloading"; doneBytes: number }
  | { state: "verifying" }
  | { state: "ready" }
  | { state: "failed"; doneBytes: number; reason: string };

/** The language model that writes the enhanced notes, and where its newest pinned revision is. */
export type LanguageModelStatus = LanguageModelDownload & {
  id: string;
  name: string;
  quantisation: string;
  source: string;
  licence: { name: string; url: string };
  revision: string;
  totalBytes: number;
  /** The revision that generation uses now. Older than `revision` while the newest one is not ready. */
  usableRevision: string | null;
  memoryBytes: number;
  minMemoryBytes: number;
  /** False on a Mac with less memory than the model needs. */
  supported: boolean;
};

export interface BlockInput {
  blockId: BlockId;
  typedAtMs: number | null;
  text: string;
}

export interface CaptureStateEvent {
  meetingId: MeetingId;
  state: MeetingState;
  pause: Pause | null;
  model?: ModelStatus;
}

export interface CaptureLevelEvent {
  meetingId: MeetingId;
  t: number;
  levels: Levels;
}

export interface CaptureSegmentsEvent {
  meetingId: MeetingId;
  revisionId: RevisionId;
  upserted: Segment[];
  /** The whole revision's echo map, not a delta. */
  echoes: Record<SegmentId, SegmentId>;
}

export interface CaptureProvisionalEvent {
  meetingId: MeetingId;
  track: Track;
  words: Word[];
}

export interface CaptureGapEvent {
  meetingId: MeetingId;
  gap: Gap;
}

export interface CaptureSleepEvent {
  meetingId: MeetingId;
  sleep: Sleep;
}

export interface CaptureWarningEvent {
  meetingId: MeetingId;
  code: string;
  message: string;
}

export interface CaptureScopeEvent extends Capturing {
  meetingId: MeetingId;
}
