import { type MouseEvent, type RefObject, useState } from "react";
import type { JSONContent } from "@tiptap/core";

import type { NoteBlockInfo } from "../editor/blockMeta";
import type { EnhanceStatus } from "../enhanced";
import { speakerLabel } from "../speakers";
import { formatClock } from "../time";
import type { BlockId, Citation, EnhancedNote, NoteTemplate, TemplateId } from "../types";
import { Notepad } from "./Notepad";

interface Props {
  note: EnhancedNote | null;
  status: EnhanceStatus;
  /** Puts the job that writes the note in the queue. */
  onWrite: () => void;
  templates: NoteTemplate[];
  /** The template that the next note of the meeting uses. */
  template: TemplateId;
  onTemplate: (template: TemplateId) => void;
  chipLabels: ReadonlyMap<BlockId, string>;
  activeBlock: BlockId | null;
  onChipClick: (blockId: BlockId) => void;
  onCursorBlock: (blockId: BlockId | null) => void;
  onSave: (revisionId: number, doc: JSONContent, blocks: NoteBlockInfo[]) => Promise<void>;
  /** Shows a cited passage in the transcript. */
  onShowSource: (citation: Citation) => void;
  onRemoveSource: (citation: Citation) => void;
  docSource: RefObject<(() => JSONContent) | null>;
  saveNow: RefObject<(() => Promise<void>) | null>;
}

/** The note that the language model wrote: its state, the editor, and the sources of the active line. */
export function EnhancedNotes(props: Props) {
  const { note, status } = props;
  const [confirming, setConfirming] = useState(false);
  const chosen = props.templates.find((t) => t.id === props.template);
  const templateChoice = props.templates.length > 0 && (
    <label className="template-choice">
      Template
      <select value={props.template} onChange={(e) => props.onTemplate(e.target.value)}>
        {props.templates.map((t) => (
          <option key={t.id} value={t.id}>
            {t.name}
          </option>
        ))}
      </select>
    </label>
  );
  const write = (e: MouseEvent) => {
    // The second click of a double-click on "Write again" lands on the confirm button.
    if (e.detail > 1) return;
    setConfirming(false);
    props.onWrite();
  };

  const working = status.kind === "working" && (
    <p className="enhance-working" role="status">
      <span className="enhance-spinner" aria-hidden="true" />
      {status.text}
      {status.progress && (
        <progress
          className="enhance-progress"
          value={status.progress.done}
          max={status.progress.of}
          aria-label="Parts of the transcript that the model read"
        />
      )}
    </p>
  );
  if (status.kind === "working" && !note) {
    return (
      <div className="enhance-intro">
        {working}
        <p className="setting-note">You can use Bircher while it works. The model runs on this Mac.</p>
      </div>
    );
  }

  const blocked = status.kind === "idle" ? status.blocked : null;
  const failed = status.kind === "idle" && status.failed && (
    <p className="setting-error" role="alert">
      The last attempt failed: {status.failed}
    </p>
  );
  if (!note) {
    return (
      <div className="enhance-intro">
        <p>
          Bircher can write a note from the transcript and from your notes
          {chosen ? `: ${chosen.about}` : ""}. Each line links to the words that support it.
        </p>
        {templateChoice}
        <p className="setting-note">The model runs on this Mac. No text leaves it. A one-hour meeting takes about 15 to 40 minutes.</p>
        {failed}
        <button className="primary-button" onClick={props.onWrite} disabled={blocked !== null}>
          {failed ? "Try again" : "Write enhanced notes"}
        </button>
        {blocked && <p className="setting-note">{blocked}</p>}
      </div>
    );
  }

  const sources = props.activeBlock ? note.citations.filter((c) => c.blockId === props.activeBlock) : [];
  return (
    <>
      <div className="enhance-bar">
        {working ? (
          // The note on screen stays until the new note is there.
          working
        ) : confirming ? (
          <>
            <span>This replaces the note below and your changes to it.</span>
            <button className="text-button is-danger is-confirm" onClick={write}>
              Write again?
            </button>
            <button className="text-button is-quiet" onClick={() => setConfirming(false)}>
              Cancel
            </button>
          </>
        ) : (
          <>
            <span>
              {note && note.template !== props.template
                ? `Choose “Write again” to get a note with the template “${chosen?.name ?? props.template}”.`
                : "A model wrote this note. Check each line against its source."}
            </span>
            {templateChoice}
            <button
              className="text-button"
              onClick={() => setConfirming(true)}
              disabled={blocked !== null}
              title={blocked ?? undefined}
            >
              Write again
            </button>
          </>
        )}
      </div>
      {failed}
      <Notepad
        key={note.revision.id}
        initialDoc={note.revision.docJson}
        placeholder="The note is empty."
        recording={false}
        chipLabels={props.chipLabels}
        activeBlock={props.activeBlock}
        onChipClick={props.onChipClick}
        onCursorBlock={props.onCursorBlock}
        onSave={(doc, blocks) => props.onSave(note.revision.id, doc, blocks)}
        docSource={props.docSource}
        saveNow={props.saveNow}
      />
      {props.activeBlock && (
        <aside className="source-list" aria-label="Sources of this line">
          <div className="source-list-title">
            {sources.length === 0 ? "This line has no source." : "Sources of this line"}
          </div>
          {sources.map((c) => (
            <div key={c.kind === "segment" ? c.segmentId : `note:${c.noteBlockId}`} className="source-row">
              {c.kind === "segment" ? (
                <button className="source-where" onClick={() => props.onShowSource(c)} title="Show in the transcript">
                  {formatClock(c.startS)} {speakerLabel({ track: c.track, speaker: null }, [])}
                </button>
              ) : (
                <span className="source-where">Your note</span>
              )}
              <span className="source-text">{c.text}</span>
              <button className="text-button is-quiet" onClick={() => props.onRemoveSource(c)}>
                Remove
              </button>
            </div>
          ))}
          <div className="setting-note">To add a source, choose “Use as source” on a line of the transcript.</div>
        </aside>
      )}
    </>
  );
}
