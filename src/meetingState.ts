import type {
  CaptureLevelEvent,
  CaptureScopeEvent,
  CaptureSegmentsEvent,
  Capturing,
  CaptureStateEvent,
  CaptureWarningEvent,
  Citation,
  EnhancedNote,
  EvidenceLink,
  Job,
  Gap,
  Levels,
  Meeting,
  MeetingDetail,
  ModelStatus,
  Participant,
  Pause,
  RevisionId,
  Segment,
  SegmentId,
  Sleep,
  Track,
  Word,
} from "./types";

/** Everything the meeting view shows, from `get_meeting` plus the live capture events. */
export interface LiveMeeting {
  meeting: Meeting;
  revisionId: RevisionId | null;
  segments: ReadonlyMap<SegmentId, Segment>;
  participants: Participant[];
  echoes: Readonly<Record<SegmentId, SegmentId>>;
  provisional: Readonly<Record<Track, Word[]>>;
  gaps: Gap[];
  sleeps: Sleep[];
  pause: Pause | null;
  capturing: Capturing | null;
  levels: Levels;
  elapsedS: number;
  model: ModelStatus | null;
  warning: { code: string; message: string } | null;
  evidence: EvidenceLink[];
  enhanced: EnhancedNote | null;
  enhanceJob: Job | null;
}

export type Action =
  /**
   * `overtaken`: a `capture:state` or `capture:scope` event arrived while `get_meeting` ran, so the state, pause and
   * scope that the view has are newer.
   */
  | { type: "loaded"; detail: MeetingDetail; overtaken: boolean }
  | { type: "state"; event: CaptureStateEvent }
  | { type: "scope"; event: CaptureScopeEvent }
  | { type: "level"; event: CaptureLevelEvent }
  | { type: "segments"; event: CaptureSegmentsEvent }
  | { type: "provisional"; track: Track; words: Word[] }
  | { type: "gap"; gap: Gap }
  | { type: "sleep"; sleep: Sleep }
  | { type: "warning"; event: CaptureWarningEvent }
  | { type: "dismissWarning" }
  | { type: "renamed"; title: string }
  | { type: "evidence"; links: EvidenceLink[] }
  | { type: "job"; job: Job }
  /** The sources of the enhanced note after an edit. */
  | { type: "citations"; citations: Citation[] };

/**
 * The newer of two reports of the enhance job. A report can arrive late: the answer of `enhance_notes` after the
 * first `job:state` event, or a `get_meeting` that the core answered before an event. The state does not order two
 * reports: a recording puts a running job back in the queue.
 */
function newerJob(shown: Job | null, reported: Job | null): Job | null {
  if (!shown || !reported) return reported ?? shown;
  if (reported.id !== shown.id) return reported.id > shown.id ? reported : shown;
  return reported.version >= shown.version ? reported : shown;
}

export function fromDetail(detail: MeetingDetail, previous?: LiveMeeting): LiveMeeting {
  return {
    meeting: detail.meeting,
    revisionId: detail.revision?.id ?? null,
    segments: new Map(detail.segments.map((s) => [s.id, s])),
    participants: detail.participants,
    echoes: detail.echoes,
    provisional: previous?.provisional ?? { mic: [], system: [] },
    gaps: detail.gaps,
    sleeps: detail.sleeps,
    pause: detail.pause,
    capturing: detail.capturing,
    levels: previous?.levels ?? {},
    elapsedS: previous?.elapsedS ?? 0,
    model: previous?.model ?? null,
    warning: previous?.warning ?? null,
    evidence: detail.evidence,
    enhanced: detail.enhanced,
    enhanceJob: newerJob(previous?.enhanceJob ?? null, detail.enhanceJob),
  };
}

export function reduce(view: LiveMeeting, action: Action): LiveMeeting {
  switch (action.type) {
    case "loaded": {
      const next = fromDetail(action.detail, view);
      return action.overtaken
        ? {
            ...next,
            meeting: { ...next.meeting, state: view.meeting.state },
            pause: view.pause,
            capturing: view.capturing,
          }
        : next;
    }
    case "state":
      return {
        ...view,
        meeting: { ...view.meeting, state: action.event.state },
        pause: action.event.pause,
        capturing: action.event.state === "recording" ? view.capturing : null,
        model: action.event.model ?? view.model,
        levels: action.event.state === "recording" && !action.event.pause ? view.levels : {},
      };
    case "scope":
      return { ...view, capturing: { all: action.event.all, apps: action.event.apps } };
    case "level":
      return { ...view, levels: view.pause ? {} : action.event.levels, elapsedS: action.event.t };
    case "segments": {
      const segments = new Map(action.event.revisionId === view.revisionId ? view.segments : []);
      for (const s of action.event.upserted) segments.set(s.id, s);
      return { ...view, revisionId: action.event.revisionId, segments, echoes: action.event.echoes };
    }
    case "provisional":
      return { ...view, provisional: { ...view.provisional, [action.track]: action.words } };
    case "gap":
      return { ...view, gaps: [...view.gaps, action.gap] };
    case "sleep":
      return { ...view, sleeps: [...view.sleeps, action.sleep] };
    case "warning":
      return { ...view, warning: { code: action.event.code, message: action.event.message } };
    case "dismissWarning":
      return { ...view, warning: null };
    case "renamed":
      return { ...view, meeting: { ...view.meeting, title: action.title } };
    case "evidence":
      return { ...view, evidence: action.links };
    case "job":
      return { ...view, enhanceJob: newerJob(view.enhanceJob, action.job) };
    case "citations":
      return view.enhanced ? { ...view, enhanced: { ...view.enhanced, citations: action.citations } } : view;
  }
}

export function sortedSegments(view: LiveMeeting): Segment[] {
  return [...view.segments.values()].sort((a, b) => a.startS - b.startS);
}
