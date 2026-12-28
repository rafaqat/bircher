import { formatClock } from "./time";
import type {
  BlockId,
  Citation,
  Job,
  JobProgress,
  LanguageModelStatus,
  MeetingState,
  Segment,
  SegmentId,
  Source,
} from "./types";

export function sourceOf(citation: Citation): Source {
  return citation.kind === "segment" ? { segment: citation.segmentId } : { note: citation.noteBlockId };
}

export function sameSource(a: Source, b: Source): boolean {
  return "segment" in a ? "segment" in b && a.segment === b.segment : "note" in b && a.note === b.note;
}

/** The sources of each block, as `save_enhanced_notes` takes them. */
export function sourcesOf(citations: readonly Citation[], blockId: BlockId): Source[] {
  return citations.filter((c) => c.blockId === blockId).map(sourceOf);
}

/**
 * The segment on screen that shows a cited passage. That is the cited segment. After a rebuild of the transcript
 * the cited segment is not on screen: then it is the segment of the same track that shares the most time with it.
 */
export function shownSegment(
  cited: Extract<Citation, { kind: "segment" }>,
  segments: readonly Segment[],
): SegmentId | null {
  if (segments.some((s) => s.id === cited.segmentId)) return cited.segmentId;
  let best: { id: SegmentId; shared: number } | null = null;
  for (const s of segments) {
    if (s.track !== cited.track) continue;
    const shared = Math.min(s.endS, cited.endS) - Math.max(s.startS, cited.startS);
    if (shared > 0 && (!best || shared > best.shared)) best = { id: s.id, shared };
  }
  return best?.id ?? null;
}

/** For each block, the segments on screen that show its sources, in time order. */
export function shownSegments(
  citations: readonly Citation[],
  segments: readonly Segment[],
): Map<BlockId, SegmentId[]> {
  const order = new Map(segments.map((s, i) => [s.id, i]));
  const byBlock = new Map<BlockId, SegmentId[]>();
  for (const c of citations) {
    if (c.kind !== "segment") continue;
    const id = shownSegment(c, segments);
    const ids = byBlock.get(c.blockId) ?? [];
    if (id && !ids.includes(id)) byBlock.set(c.blockId, [...ids, id]);
  }
  for (const ids of byBlock.values()) ids.sort((a, b) => (order.get(a) ?? 0) - (order.get(b) ?? 0));
  return byBlock;
}

/**
 * The chip of each block that has a source: the time of its first passage, "note" when all its sources are typed
 * notes, and the count of its other sources.
 */
export function sourceChips(citations: readonly Citation[]): Map<BlockId, string> {
  const byBlock = new Map<BlockId, Citation[]>();
  for (const c of citations) byBlock.set(c.blockId, [...(byBlock.get(c.blockId) ?? []), c]);
  const chips = new Map<BlockId, string>();
  for (const [blockId, sources] of byBlock) {
    const starts = sources.flatMap((c) => (c.kind === "segment" ? [c.startS] : []));
    const first = starts.length > 0 ? formatClock(Math.min(...starts)) : "note";
    chips.set(blockId, sources.length > 1 ? `${first} +${sources.length - 1}` : first);
  }
  return chips;
}

export type EnhanceStatus =
  /** A job is in the queue or runs. */
  | { kind: "working"; text: string; progress: JobProgress | null }
  /** No job runs. `blocked` says why a job cannot start now. `failed` is the reason the last job failed. */
  | { kind: "idle"; blocked: string | null; failed: string | null };

export function enhanceStatus(input: {
  job: Job | null;
  meetingState: MeetingState;
  hasText: boolean;
  model: LanguageModelStatus | null;
  /** A meeting records now, this one or another. The core starts no job in that time. */
  recordingRuns: boolean;
}): EnhanceStatus {
  const { job, meetingState, hasText, model, recordingRuns } = input;
  if (job?.state === "queued") {
    const text = recordingRuns
      ? "The note waits for the end of the recording. The speech models work first."
      : "Waiting to start…";
    return { kind: "working", text, progress: null };
  }
  if (job?.state === "running") {
    const again = job.attempts > 1 ? " Bircher stopped during the first attempt, so this is the second." : "";
    const { done, of } = job.progress ?? { done: 0, of: 1 };
    // A long meeting goes to the model in parts.
    const text =
      of > 1
        ? `The model reads part ${Math.min(done + 1, of)} of ${of} of the transcript. Each part takes one to five minutes.`
        : "The model reads the transcript and writes the note. This takes a few minutes.";
    return { kind: "working", text: text + again, progress: of > 1 ? { done, of } : null };
  }
  const blocked =
    meetingState === "recording"
      ? "Stop the recording first."
      : !hasText
        ? "The meeting has no transcript and no notes yet."
        : model && !model.supported
          ? "The notes model does not run on this Mac."
          : model && model.usableRevision === null
            ? "Download the notes model first: open “Notes model” in the sidebar."
            : null;
  return { kind: "idle", blocked, failed: job?.state === "failed" ? (job.error ?? "The job failed.") : null };
}
