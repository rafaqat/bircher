import { type MouseEvent, useId, useState } from "react";

import { audioLabel, interruptedHint, MODE_LABEL, modeHint, RECORDING_MODES, RECORDING_STATUS } from "../audio";
import {
  PAUSE_ACTION,
  PAUSE_REASONS,
  type RecordingStatus,
  SPAN_NOTE,
  STATUS_LABEL,
  statusClockS,
} from "../recording";
import { capturingLine, scopeLine } from "../scope";
import { formatClock } from "../time";
import type {
  Capturing,
  Levels,
  Meeting,
  ModelStatus,
  Pause,
  PauseReason,
  RecordingMode,
  Settings,
} from "../types";
import { StateMark } from "./StateMark";

/** The command that runs now. One at a time. */
export type Pending = "start" | "stop" | "pause" | "resume" | "rebuild" | "deleteAudio";

interface Props {
  meeting: Meeting;
  pause: Pause | null;
  capturing: Capturing | null;
  elapsedS: number;
  levels: Levels;
  model: ModelStatus | null;
  settings: Settings | null;
  busy: Pending | null;
  onStart: (mode: RecordingMode | undefined) => void;
  onStop: () => void;
  onPause: (reason: PauseReason) => void;
  onResume: () => void;
  onRebuild: () => void;
  onDeleteAudio: () => void;
}

/** Maps an RMS level (0 to 1) to a meter fill on a -60 dB to 0 dB scale. */
function meterFill(rms: number | undefined): number {
  if (!rms || rms <= 0) return 0;
  return Math.min(1, Math.max(0, (20 * Math.log10(rms) + 60) / 60));
}

function Meter({ label, level }: { label: string; level: number | undefined }) {
  return (
    <div className="meter">
      <span className="meter-label">{label}</span>
      <span className="meter-track">
        <span className="meter-fill" style={{ transform: `scaleX(${meterFill(level)})` }} />
      </span>
    </div>
  );
}

function modelText(model: ModelStatus | null): string {
  switch (model?.state) {
    case undefined:
      return "Starting…";
    case "downloading":
      return `Downloading speech model ${Math.round((model.progress ?? 0) * 100)}%`;
    case "loading":
      return "Loading speech model…";
    case "ready":
      return "Transcribing on this Mac";
  }
}

function durationS(meeting: Meeting): number | null {
  return meeting.startedAtMs !== null && meeting.endedAtMs !== null
    ? (meeting.endedAtMs - meeting.startedAtMs) / 1000
    : null;
}

/** Renders the controls on the title row and, for a draft or a recorded meeting, an audio row under it. */
export function RecordControl({
  meeting,
  pause,
  capturing,
  elapsedS,
  levels,
  model,
  settings,
  busy,
  onStart,
  onStop,
  onPause,
  onResume,
  onRebuild,
  onDeleteAudio,
}: Props) {
  switch (meeting.state) {
    case "draft":
      return <DraftControl settings={settings} busy={busy !== null} onStart={onStart} />;
    case "recording": {
      const status: RecordingStatus = pause?.reason ?? "recording";
      // Until the sidecar's first report, the scope that the core copied when the capture started.
      const scope = capturing ? capturingLine(capturing, meeting.captureScope) : scopeLine(meeting.captureScope);
      return (
        <>
          <div className="record">
            {PAUSE_REASONS.map((reason) => (
              <SpanButton
                key={reason}
                reason={reason}
                open={status === reason}
                disabled={busy !== null}
                onPause={onPause}
                onResume={onResume}
              />
            ))}
            <button className="record-button is-stop" onClick={onStop} disabled={busy !== null}>
              <span className="stop-square" /> {busy === "stop" ? "Stopping…" : "Stop"}
            </button>
          </div>
          <div className="audio-row capture-row">
            {/* Two lines, so the head is as tall as for a draft. The scope sits next to the meter of its track. */}
            <div className="record-status">
              <div className="record-line">
                <span className={`record-state is-${status}`}>
                  <StateMark status={status} />
                  <span>
                    <span role="status">{STATUS_LABEL[status]}</span>
                    <span className="record-clock">{` · ${formatClock(statusClockS(pause, elapsedS))}`}</span>
                  </span>
                </span>
                {pause ? (
                  <span className="record-note">{SPAN_NOTE}</span>
                ) : (
                  <span className="record-note">
                    <span className={`model-state model-${model?.state ?? "starting"}`}>{modelText(model)}</span>
                    {meeting.recordingMode && ` · ${RECORDING_STATUS[meeting.recordingMode]}`}
                  </span>
                )}
              </div>
              <span className="record-note" title={scope}>
                {scope}
              </span>
            </div>
            <div className="meters">
              <Meter label="You" level={levels.mic} />
              <Meter label="Them" level={levels.system} />
            </div>
          </div>
        </>
      );
    }
    case "stopped":
    case "interrupted": {
      const duration = durationS(meeting);
      return (
        <>
          <div className="record">
            {meeting.state === "interrupted" ? (
              <span className="record-badge is-warning" title={interruptedHint(meeting.audio)}>
                Interrupted
              </span>
            ) : (
              <span className="record-badge">Recorded{duration !== null ? ` · ${formatClock(duration)}` : ""}</span>
            )}
          </div>
          <RecordedAudio meeting={meeting} busy={busy} onRebuild={onRebuild} onDeleteAudio={onDeleteAudio} />
        </>
      );
    }
  }
}

/** Starts a span with `reason`, or ends it while it is open. Both labels share one grid cell, so the button keeps its
 * width when it turns into Resume and stays under the pointer for the next click. */
function SpanButton({
  reason,
  open,
  disabled,
  onPause,
  onResume,
}: {
  reason: PauseReason;
  open: boolean;
  disabled: boolean;
  onPause: Props["onPause"];
  onResume: Props["onResume"];
}) {
  return (
    <button className="record-button span-button" onClick={open ? onResume : () => onPause(reason)} disabled={disabled}>
      <span className={open ? "span-label" : "span-label is-hidden"}>
        <span className="record-dot" /> Resume
      </span>
      <span className={open ? "span-label is-hidden" : "span-label"}>
        <StateMark status={reason} /> {PAUSE_ACTION[reason]}
      </span>
    </button>
  );
}

function DraftControl({
  settings,
  busy,
  onStart,
}: {
  settings: Settings | null;
  busy: boolean;
  onStart: Props["onStart"];
}) {
  const name = useId();
  const [chosen, setChosen] = useState<RecordingMode | null>(null);
  const mode = chosen ?? settings?.recordingMode;
  return (
    <>
      <div className="record">
        <button className="record-button" onClick={() => onStart(mode)} disabled={busy}>
          <span className="record-dot" /> Start recording
        </button>
      </div>
      {settings && (
        <fieldset className="audio-row mode-choice" disabled={busy}>
          <legend className="audio-legend">Audio</legend>
          {RECORDING_MODES.map((m) => (
            <label key={m} className="mode-option">
              <input type="radio" name={name} checked={m === mode} onChange={() => setChosen(m)} />
              <span className="mode-label">{MODE_LABEL[m]}</span>
              <span className="mode-hint">{` · ${modeHint(m, settings.audioRetention)}`}</span>
            </label>
          ))}
        </fieldset>
      )}
    </>
  );
}

function RecordedAudio({
  meeting,
  busy,
  onRebuild,
  onDeleteAudio,
}: {
  meeting: Meeting;
  busy: Pending | null;
  onRebuild: () => void;
  onDeleteAudio: () => void;
}) {
  const [confirming, setConfirming] = useState(false);
  const { audio } = meeting;
  const scope = scopeLine(meeting.captureScope);
  const scopeLabel = (
    <span className="audio-scope" title={scope}>
      {scope}
    </span>
  );
  if (audio.state !== "kept") {
    return (
      <div className="audio-row recorded-row">
        {scopeLabel}
        <span className="audio-label">{audioLabel(audio, Date.now())}</span>
      </div>
    );
  }
  if (confirming) {
    const confirm = (e: MouseEvent) => {
      // The second click of a double-click on "Delete audio" lands here. Only a separate click confirms.
      if (e.detail > 1) return;
      setConfirming(false);
      onDeleteAudio();
    };
    return (
      <div className="audio-row">
        <span className="audio-label">The notes and transcript stay. You can’t rebuild the transcript after this.</span>
        <button className="text-button is-danger is-confirm" onClick={confirm} disabled={busy !== null}>
          Delete audio?
        </button>
        <button className="text-button is-quiet" onClick={() => setConfirming(false)}>
          Cancel
        </button>
      </div>
    );
  }
  return (
    <div className="audio-row recorded-row">
      {scopeLabel}
      <span className="audio-label">{audioLabel(audio, Date.now())}</span>
      <button className="text-button" onClick={onRebuild} disabled={busy !== null}>
        {busy === "rebuild" ? "Rebuilding…" : "Rebuild transcript"}
      </button>
      <button className="text-button is-danger" onClick={() => setConfirming(true)} disabled={busy !== null}>
        {busy === "deleteAudio" ? "Deleting…" : "Delete audio"}
      </button>
    </div>
  );
}
