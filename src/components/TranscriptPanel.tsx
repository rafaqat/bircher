import { useEffect, useLayoutEffect, useRef, useState } from "react";

import { openSpanText, transcriptRows } from "../recording";
import { givenName, type SpeakerRef, speakerLabel } from "../speakers";
import { formatClock } from "../time";
import type { Gap, Participant, Pause, Segment, SegmentId, Sleep, Track, Word } from "../types";
import { StateMark } from "./StateMark";

const NAMES_LIST_ID = "speaker-names";
const NO_AUDIO: Record<Track, string> = { mic: "No microphone audio", system: "No system audio" };

export interface Focus {
  segmentId: SegmentId;
  /** Changes on every request, so asking for the same segment twice scrolls twice. */
  nonce: number;
}

interface Props {
  segments: Segment[];
  participants: Participant[];
  /** Names from all meetings, offered while the user types a name. */
  knownNames: string[];
  /** An empty name removes the name of the speaker. */
  onRenameSpeaker: (who: SpeakerRef, name: string) => void;
  echoes: Readonly<Record<SegmentId, SegmentId>>;
  provisional: Readonly<Record<Track, Word[]>>;
  gaps: Gap[];
  sleeps: Sleep[];
  /** The open span, shown after the last row until it ends. */
  pause: Pause | null;
  highlighted: ReadonlySet<SegmentId>;
  /** The segment of the search hit that the user opened. */
  found: SegmentId | null;
  focus: Focus | null;
  /**
   * Given while a line of the enhanced note is active: adds the segment to the sources of that line, or removes
   * it if it is highlighted.
   */
  onToggleSource?: (segment: Segment) => void;
}

export const segmentDomId = (id: SegmentId) => `segment-${id}`;

export function TranscriptPanel({
  segments,
  participants,
  knownNames,
  onRenameSpeaker,
  echoes,
  provisional,
  gaps,
  sleeps,
  pause,
  highlighted,
  found,
  focus,
  onToggleSource,
}: Props) {
  /** The segment whose speaker label is an input now. A rename applies to each segment of that speaker. */
  const [renaming, setRenaming] = useState<SegmentId | null>(null);
  const scroller = useRef<HTMLDivElement>(null);
  const atBottom = useRef(true);

  const rows = transcriptRows(segments, gaps, sleeps);
  const pending = (["mic", "system"] as const).filter((t) => provisional[t].length > 0);

  useLayoutEffect(() => {
    const el = scroller.current;
    if (el && atBottom.current) el.scrollTop = el.scrollHeight;
  }, [segments, provisional, gaps, sleeps, pause]);

  useEffect(() => {
    if (!focus) return;
    document.getElementById(segmentDomId(focus.segmentId))?.scrollIntoView({ block: "center", behavior: "smooth" });
  }, [focus]);

  return (
    <div
      className="transcript"
      ref={scroller}
      onScroll={(e) => {
        const el = e.currentTarget;
        atBottom.current = el.scrollHeight - el.scrollTop - el.clientHeight < 48;
      }}
    >
      {rows.length === 0 && pending.length === 0 && !pause && (
        <p className="transcript-empty">The transcript appears here while you record.</p>
      )}
      {rows.map((row) =>
        row.kind === "gap" ? (
          <div key={row.key} className="transcript-gap">
            {NO_AUDIO[row.gap.track]} {formatClock(row.gap.startS)} to {formatClock(row.gap.endS)}
          </div>
        ) : row.kind === "sleep" ? (
          <div key={row.key} className="transcript-gap">
            {row.text}
          </div>
        ) : row.kind === "span" ? (
          <div key={row.key} className="transcript-span">
            <StateMark status={row.reason} /> {row.text}
          </div>
        ) : (
          <div
            key={row.segment.id}
            id={segmentDomId(row.segment.id)}
            className={[
              "segment",
              `segment-${row.segment.track}`,
              highlighted.has(row.segment.id) ? "is-highlighted" : "",
              row.segment.id === found ? "is-found" : "",
              row.segment.closed ? "" : "is-open",
              row.segment.id in echoes ? "is-echo" : "",
            ].join(" ")}
            title={row.segment.id in echoes ? "Speaker audio picked up by your microphone" : undefined}
          >
            <div className="segment-meta">
              {renaming === row.segment.id ? (
                <SpeakerNameInput
                  name={givenName(row.segment, participants) ?? ""}
                  placeholder={speakerLabel(row.segment, [])}
                  onDone={(name) => {
                    setRenaming(null);
                    if (name !== null) onRenameSpeaker(row.segment, name);
                  }}
                />
              ) : row.segment.speaker === null ? (
                <span className="segment-speaker">{speakerLabel(row.segment, participants)}</span>
              ) : (
                <button
                  className="segment-speaker is-renamable"
                  title="Rename this speaker"
                  onClick={() => setRenaming(row.segment.id)}
                >
                  {speakerLabel(row.segment, participants)}
                </button>
              )}
              <span className="segment-time">{formatClock(row.segment.startS)}</span>
              {row.segment.id in echoes && <span className="segment-echo">echo</span>}
              {onToggleSource && row.segment.closed && (
                <button className="segment-source" onClick={() => onToggleSource(row.segment)}>
                  {highlighted.has(row.segment.id) ? "Remove source" : "Use as source"}
                </button>
              )}
            </div>
            <p className="segment-text">{row.segment.text}</p>
          </div>
        ),
      )}
      {pending.map((track) => (
        <div key={`provisional-${track}`} className={`segment segment-${track} is-provisional`}>
          <div className="segment-meta">
            <span className="segment-speaker">{speakerLabel({ track, speaker: null }, [])}</span>
          </div>
          <p className="segment-text">{provisional[track].map((w) => w.w).join(" ")}</p>
        </div>
      ))}
      {pause && (
        <div className="transcript-span is-open">
          <StateMark status={pause.reason} /> {openSpanText(pause)}
        </div>
      )}
      <datalist id={NAMES_LIST_ID}>
        {knownNames.map((name) => (
          <option key={name} value={name} />
        ))}
      </datalist>
    </div>
  );
}

/** Enter or a click outside keeps the name. Escape drops the change. `onDone(null)` means no change. */
function SpeakerNameInput(props: { name: string; placeholder: string; onDone: (name: string | null) => void }) {
  const [value, setValue] = useState(props.name);
  const done = useRef(false);
  const finish = (name: string | null) => {
    if (done.current) return;
    done.current = true;
    props.onDone(name === null || name.trim() === props.name ? null : name.trim());
  };
  return (
    <input
      className="segment-speaker-input"
      autoFocus
      aria-label="Speaker name"
      list={NAMES_LIST_ID}
      maxLength={80}
      value={value}
      placeholder={props.placeholder}
      onChange={(e) => setValue(e.target.value)}
      onFocus={(e) => e.target.select()}
      onBlur={() => finish(value)}
      onKeyDown={(e) => {
        if (e.key === "Enter") finish(value);
        if (e.key === "Escape") finish(null);
      }}
    />
  );
}
