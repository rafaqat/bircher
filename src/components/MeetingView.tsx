import { type MouseEvent, useCallback, useEffect, useMemo, useReducer, useRef, useState } from "react";
import type { JSONContent } from "@tiptap/core";

import { api, errorMessage, onCoreEvent, subscribe, watchModel } from "../api";
import type { ChatTurn } from "../chat";
import type { NoteBlockInfo } from "../editor/blockMeta";
import { enhanceStatus, sameSource, shownSegment, shownSegments, sourceChips, sourceOf, sourcesOf } from "../enhanced";
import { meetingMarkdown } from "../export";
import { fromDetail, reduce, sortedSegments } from "../meetingState";
import type { SpeakerRef } from "../speakers";
import { formatClock, formatLong } from "../time";
import type {
  BlockId,
  ChatScope,
  Citation,
  Folder,
  FolderId,
  LanguageModelStatus,
  MeetingDetail,
  MeetingId,
  NoteTemplate,
  PauseReason,
  SearchHit,
  Segment,
  SegmentId,
  Settings,
  TemplateId,
} from "../types";
import { AskPanel } from "./AskPanel";
import { EnhancedNotes } from "./EnhancedNotes";
import { Notepad } from "./Notepad";
import { type Pending, RecordControl } from "./RecordControl";
import { type Focus, TranscriptPanel } from "./TranscriptPanel";

interface Props {
  meetingId: MeetingId;
  settings: Settings | null;
  /** A meeting records now, this one or another. */
  recordingRuns: boolean;
  folders: Folder[];
  /** The folder of this meeting. Null: no folder. */
  folderId: FolderId | null;
  onFolderChange: (folderId: FolderId | null) => void;
  /** The search hit in this meeting that the user opened. */
  found: { hit: SearchHit; nonce: number } | null;
  /** The questions of the chat and their answers, for all meetings. */
  turns: ChatTurn[];
  /** The meeting opens with the chat: the user came from a line that an answer cites. */
  startWithChat: boolean;
  onAsk: (scope: ChatScope, question: string) => void;
  onOpenLine: (hit: SearchHit) => void;
  onRenamed: (id: MeetingId, title: string) => void;
  onDeleted: (id: MeetingId) => void;
}

export function MeetingView({
  meetingId,
  settings,
  recordingRuns,
  folders,
  folderId,
  onFolderChange,
  found,
  turns,
  startWithChat,
  onAsk,
  onOpenLine,
  onRenamed,
  onDeleted,
}: Props) {
  const [loaded, setLoaded] = useState<{ detail: MeetingDetail } | { error: string } | null>(null);
  useEffect(() => {
    let live = true;
    api.getMeeting(meetingId).then(
      (detail) => live && setLoaded({ detail }),
      (error: unknown) => live && setLoaded({ error: errorMessage(error) }),
    );
    return () => {
      live = false;
    };
  }, [meetingId]);

  if (!loaded) return <div className="meeting-loading" />;
  if ("error" in loaded) return <div className="banner is-error">{loaded.error}</div>;
  return (
    <LoadedMeeting
      detail={loaded.detail}
      settings={settings}
      recordingRuns={recordingRuns}
      folders={folders}
      folderId={folderId}
      onFolderChange={onFolderChange}
      found={found}
      turns={turns}
      startWithChat={startWithChat}
      onAsk={onAsk}
      onOpenLine={onOpenLine}
      onRenamed={onRenamed}
      onDeleted={onDeleted}
    />
  );
}

type Copied = "notes" | "all";
/** The notes column shows the notes that the user typed, the note that the model wrote, or the chat. */
type NotesTab = "typed" | "enhanced" | "ask";

function LoadedMeeting({
  detail,
  settings,
  recordingRuns,
  folders,
  folderId,
  onFolderChange,
  found,
  turns,
  startWithChat,
  onAsk,
  onOpenLine,
  onRenamed,
  onDeleted,
}: {
  detail: MeetingDetail;
  settings: Settings | null;
  recordingRuns: boolean;
  folders: Props["folders"];
  folderId: Props["folderId"];
  onFolderChange: Props["onFolderChange"];
  found: Props["found"];
  turns: Props["turns"];
  startWithChat: boolean;
  onAsk: Props["onAsk"];
  onOpenLine: Props["onOpenLine"];
  onRenamed: Props["onRenamed"];
  onDeleted: Props["onDeleted"];
}) {
  const id = detail.meeting.id;
  const [view, dispatch] = useReducer(reduce, detail, (d) => fromDetail(d));
  const [title, setTitle] = useState(detail.meeting.title);
  const [template, setTemplate] = useState(detail.template);
  const [templates, setTemplates] = useState<NoteTemplate[]>([]);
  useEffect(() => {
    let live = true;
    // Without the list the tab shows no template choice, and the meeting keeps its template.
    api.noteTemplates().then((list) => live && setTemplates(list), () => {});
    return () => {
      live = false;
    };
  }, []);
  const saveTyped = useRef<(() => Promise<void>) | null>(null);
  const [hasTypedText, setHasTypedText] = useState(detail.notes?.blocks.some((b) => b.text.trim() !== "") ?? false);
  const shownRevision = useRef<number | null>(null);
  const [busy, setBusy] = useState<Pending | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [activeBlock, setActiveBlock] = useState<BlockId | null>(null);
  const [focus, setFocus] = useState<Focus | null>(null);
  const [tab, setTab] = useState<NotesTab>(startWithChat ? "ask" : detail.enhanced ? "enhanced" : "typed");
  const [model, setModel] = useState<LanguageModelStatus | null>(null);
  // A search hit: the transcript goes to its line, or the notes column shows the note that holds it.
  const foundSegment = found?.hit.kind === "segment" ? found.hit.reference : null;
  useEffect(() => {
    if (!found) return;
    const { kind, reference } = found.hit;
    if (kind === "segment" && reference) setFocus((f) => ({ segmentId: reference, nonce: (f?.nonce ?? 0) + 1 }));
    if (kind === "note") setTab("typed");
    if (kind === "enhanced") setTab("enhanced");
  }, [found]);
  useEffect(() => watchModel("notes", setModel, () => setModel(null)), []);

  const liveEvents = useRef(0);
  const reload = useCallback(() => {
    const seen = liveEvents.current;
    api.getMeeting(id).then(
      (d) => dispatch({ type: "loaded", detail: d, overtaken: liveEvents.current !== seen }),
      (e: unknown) => setError(errorMessage(e)),
    );
  }, [id]);

  useEffect(
    () =>
      subscribe([
        onCoreEvent("capture:state", (e) => {
          if (e.meetingId !== id) return;
          liveEvents.current += 1;
          dispatch({ type: "state", event: e });
          if (e.state === "stopped" || e.state === "interrupted") reload();
        }),
        onCoreEvent("capture:scope", (e) => {
          if (e.meetingId !== id) return;
          liveEvents.current += 1;
          dispatch({ type: "scope", event: e });
        }),
        onCoreEvent("capture:level", (e) => e.meetingId === id && dispatch({ type: "level", event: e })),
        onCoreEvent("capture:segments", (e) => e.meetingId === id && dispatch({ type: "segments", event: e })),
        onCoreEvent(
          "capture:provisional",
          (e) => e.meetingId === id && dispatch({ type: "provisional", track: e.track, words: e.words }),
        ),
        onCoreEvent("capture:gap", (e) => e.meetingId === id && dispatch({ type: "gap", gap: e.gap })),
        onCoreEvent("capture:sleep", (e) => e.meetingId === id && dispatch({ type: "sleep", sleep: e.sleep })),
        onCoreEvent("capture:warning", (e) => e.meetingId === id && dispatch({ type: "warning", event: e })),
        onCoreEvent("job:state", (job) => {
          // The job of the search model shows nowhere in the meeting.
          if (job.meetingId !== id || job.kind !== "enhance") return;
          dispatch({ type: "job", job });
          // The note of a finished job comes with the meeting.
          if (job.state === "done") reload();
        }),
      ]),
    [id, reload],
  );

  // App passes new settings only after set_settings ran the audio sweep, which can delete this meeting's audio.
  const shownSettings = useRef(settings);
  useEffect(() => {
    if (shownSettings.current === settings) return;
    shownSettings.current = settings;
    reload();
  }, [settings, reload]);

  const segments = useMemo(() => sortedSegments(view), [view]);
  const citations = view.enhanced?.citations;
  const typedLinks = useMemo(() => {
    const byBlock = new Map<BlockId, SegmentId[]>();
    const order = new Map(segments.map((s, i) => [s.id, i]));
    for (const link of view.evidence) {
      if (!order.has(link.segmentId)) continue;
      byBlock.set(link.blockId, [...(byBlock.get(link.blockId) ?? []), link.segmentId]);
    }
    for (const ids of byBlock.values()) ids.sort((a, b) => (order.get(a) ?? 0) - (order.get(b) ?? 0));
    return byBlock;
  }, [view.evidence, segments]);
  const typedChips = useMemo(() => {
    const labels = new Map<BlockId, string>();
    for (const [blockId, ids] of typedLinks) {
      const first = ids[0] === undefined ? undefined : view.segments.get(ids[0]);
      if (first) labels.set(blockId, formatClock(first.startS));
    }
    return labels;
  }, [typedLinks, view.segments]);
  const citedLinks = useMemo(() => shownSegments(citations ?? [], segments), [citations, segments]);
  const citedChips = useMemo(() => sourceChips(citations ?? []), [citations]);
  // The transcript shows the sources of the active line of the tab on screen.
  const linksByBlock = tab === "enhanced" ? citedLinks : typedLinks;
  const highlighted = useMemo(
    () => new Set(activeBlock ? (linksByBlock.get(activeBlock) ?? []) : []),
    [activeBlock, linksByBlock],
  );

  const activeRef = useRef<BlockId | null>(null);
  const activate = useCallback(
    (blockId: BlockId | null, scroll: "always" | "on-change") => {
      const changed = activeRef.current !== blockId;
      activeRef.current = blockId;
      setActiveBlock(blockId);
      const first = blockId ? linksByBlock.get(blockId)?.[0] : undefined;
      if (first && (scroll === "always" || changed)) {
        setFocus((f) => ({ segmentId: first, nonce: (f?.nonce ?? 0) + 1 }));
      }
    },
    [linksByBlock],
  );

  const run = async (pending: Pending, action: () => Promise<void>) => {
    setBusy(pending);
    setError(null);
    try {
      await action();
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      setBusy(null);
    }
  };

  // The core changes `pause` only when the sidecar confirms, so a pause or resume stays pending until the state
  // the core reports changes, not until the command returns.
  const switchPause = (reason: PauseReason | null) => {
    setBusy(reason ? "pause" : "resume");
    setError(null);
    (reason ? api.pauseCapture(id, reason) : api.resumeCapture(id)).catch((e: unknown) => {
      setError(errorMessage(e));
      setBusy((b) => (b === "pause" || b === "resume" ? null : b));
    });
  };
  const captureKey = `${view.meeting.state}:${view.pause?.reason ?? "none"}:${view.pause?.sinceS ?? ""}`;
  useEffect(() => setBusy((b) => (b === "pause" || b === "resume" ? null : b)), [captureKey]);
  useEffect(() => {
    if (busy !== "pause" && busy !== "resume") return;
    // No confirmation means the state shown may be stale. Reload it, and free the buttons so Stop works again.
    const timer = setTimeout(() => {
      setBusy(null);
      reload();
    }, 5000);
    return () => clearTimeout(timer);
  }, [busy, reload]);

  const commitTitle = () => {
    const next = title.trim() || "Untitled meeting";
    setTitle(next);
    if (next === view.meeting.title) return;
    api.renameMeeting(id, next).then(
      () => {
        dispatch({ type: "renamed", title: next });
        onRenamed(id, next);
      },
      (e: unknown) => setError(errorMessage(e)),
    );
  };

  const { meeting } = view;

  const showTab = (next: NotesTab) => {
    setTab(next);
    activate(null, "on-change");
  };
  const status = enhanceStatus({
    job: view.enhanceJob,
    meetingState: meeting.state,
    hasText: segments.length > 0 || hasTypedText,
    model,
    recordingRuns,
  });
  const chooseTemplate = (next: TemplateId) => {
    const before = template;
    setError(null);
    setTemplate(next);
    api.setMeetingTemplate(id, next).catch((e: unknown) => {
      setTemplate(before);
      setError(errorMessage(e));
    });
  };
  const writeEnhanced = () => {
    setError(null);
    // A change to the typed notes in the last second is not stored yet. The model must read it.
    (saveTyped.current?.() ?? Promise.resolve())
      .then(() => api.enhanceNotes(id))
      .then(
        (job) => dispatch({ type: "job", job }),
        (e: unknown) => setError(errorMessage(e)),
      );
  };

  // The sources as the last edit left them. A save sends them with the text, and the answer replaces them.
  const sources = useRef<Citation[]>(citations ?? []);
  useEffect(() => {
    sources.current = citations ?? [];
  }, [citations]);
  const shownRevisionId = view.enhanced?.revision.id ?? null;
  useEffect(() => {
    shownRevision.current = shownRevisionId;
  }, [shownRevisionId]);
  const saves = useRef(0);
  const saveEnhancedNow = useRef<(() => Promise<void>) | null>(null);
  const saveEnhanced = (revisionId: number, doc: JSONContent, blocks: NoteBlockInfo[]) => {
    const save = ++saves.current;
    const cited = blocks.map((b) => ({
      blockId: b.blockId,
      text: b.text,
      sources: sourcesOf(sources.current, b.blockId),
    }));
    return api.saveEnhancedNotes(id, revisionId, doc, cited).then(
      // An editor that goes away saves a note that is not on screen: its sources are not the sources shown.
      (stored) => {
        if (save === saves.current && revisionId === shownRevision.current) dispatch({ type: "citations", citations: stored });
      },
      (e: unknown) => setError(errorMessage(e)),
    );
  };
  const setSources = (next: Citation[]) => {
    sources.current = next;
    dispatch({ type: "citations", citations: next });
    void saveEnhancedNow.current?.();
  };
  const removeSource = (gone: Citation) =>
    setSources(
      sources.current.filter((c) => c.blockId !== gone.blockId || !sameSource(sourceOf(c), sourceOf(gone))),
    );
  const toggleSource = (segment: Segment) => {
    if (!activeBlock) return;
    const shows = (c: Citation) =>
      c.blockId === activeBlock && c.kind === "segment" && shownSegment(c, segments) === segment.id;
    setSources(
      sources.current.some(shows)
        ? sources.current.filter((c) => !shows(c))
        : [
            ...sources.current,
            {
              blockId: activeBlock,
              kind: "segment",
              segmentId: segment.id,
              track: segment.track,
              startS: segment.startS,
              endS: segment.endS,
              text: segment.text,
            },
          ],
    );
  };
  const showSource = (citation: Citation) => {
    const shown = citation.kind === "segment" ? shownSegment(citation, segments) : null;
    if (shown) setFocus((f) => ({ segmentId: shown, nonce: (f?.nonce ?? 0) + 1 }));
  };

  const docSource = useRef<(() => JSONContent) | null>(null);
  const enhancedDocSource = useRef<(() => JSONContent) | null>(null);
  const [copied, setCopied] = useState<Copied | null>(null);
  useEffect(() => {
    if (!copied) return;
    const timer = setTimeout(() => setCopied(null), 2000);
    return () => clearTimeout(timer);
  }, [copied]);
  /** The Markdown of the notes in view, with the transcript when asked. */
  const markdown = (withTranscript: boolean) =>
    meetingMarkdown({
      title: meeting.title,
      when: formatLong(meeting.startedAtMs ?? meeting.createdAtMs),
      notes:
        tab === "enhanced" && view.enhanced
          ? (enhancedDocSource.current?.() ?? view.enhanced.revision.docJson)
          : (docSource.current?.() ?? detail.notes?.docJson ?? null),
      transcript: withTranscript ? { segments, echoes: view.echoes, participants: view.participants } : undefined,
      people: detail.invitees,
    });
  const copy = (what: Copied) => {
    navigator.clipboard.writeText(markdown(what === "all")).then(
      () => setCopied(what),
      (e: unknown) => setError(`Cannot copy: ${errorMessage(e)}`),
    );
  };
  const setProgramAccess = (open: boolean) => {
    api.setMeetingProgramAccess(meeting.id, open).then(reload, (e: unknown) =>
      setError(`Cannot change the access of other programs: ${errorMessage(e)}`),
    );
  };
  // The path of the file that "Save to a file" wrote last, for this meeting.
  const [savedTo, setSavedTo] = useState<string | null>(null);
  useEffect(() => setSavedTo(null), [meeting.id]);
  const saveFile = () => {
    api.saveMeetingFile(meeting.id, markdown(true)).then(
      (path) => setSavedTo(path),
      (e: unknown) => setError(`Cannot save the file: ${errorMessage(e)}`),
    );
  };

  // Other meetings can have the same people, so their names are the suggestions for a rename.
  const [knownNames, setKnownNames] = useState<string[]>([]);
  const loadNames = useCallback(() => {
    api.speakerNames().then(setKnownNames, () => setKnownNames([]));
  }, []);
  useEffect(loadNames, [loadNames]);
  // The people of the calendar event come first: one of them is the likely speaker.
  const speakerNames = useMemo(
    () => [...new Set([...detail.invitees, ...knownNames])],
    [detail.invitees, knownNames],
  );
  const renameSpeaker = (who: SpeakerRef, name: string) => {
    if (who.speaker === null) return;
    api.renameSpeaker(id, who.track, who.speaker, name).then(
      () => {
        // After a recording the rename is a new revision with new segment ids.
        reload();
        loadNames();
      },
      (e: unknown) => setError(errorMessage(e)),
    );
  };

  const [deleting, setDeleting] = useState<"confirm" | "running" | null>(null);
  const deleteMeeting = (e: MouseEvent) => {
    // The second click of a double-click on "Delete meeting" lands here. Only a separate click confirms.
    if (e.detail > 1) return;
    setDeleting("running");
    api.deleteMeeting(id).then(
      () => onDeleted(id),
      (err: unknown) => {
        setDeleting(null);
        setError(errorMessage(err));
      },
    );
  };

  return (
    <div className="meeting">
      <header className="meeting-head">
        <input
          className="meeting-title"
          value={title}
          placeholder="Untitled meeting"
          onChange={(e) => setTitle(e.target.value)}
          onBlur={commitTitle}
          onKeyDown={(e) => e.key === "Enter" && e.currentTarget.blur()}
        />
        <RecordControl
          meeting={meeting}
          pause={view.pause}
          capturing={view.capturing}
          elapsedS={view.elapsedS}
          levels={view.levels}
          model={view.model}
          settings={settings}
          busy={busy}
          onStart={(mode) => run("start", async () => {
            await api.startCapture(id, mode);
            reload();
          })}
          onStop={() => run("stop", async () => {
            // The end of the recording can start the enhanced note, and that note reads the stored notes.
            await saveTyped.current?.();
            await api.stopCapture(id);
            reload();
          })}
          onPause={switchPause}
          onResume={() => switchPause(null)}
          onRebuild={() => run("rebuild", async () => {
            await api.rebuildTranscript(id);
            reload();
          })}
          onDeleteAudio={() => run("deleteAudio", async () => {
            await api.deleteAudio(id);
            reload();
          })}
        />
        {deleting ? (
          <div className="audio-row">
            <span className="audio-label">This deletes the notes, the transcript and the audio. You can’t undo it.</span>
            <button className="text-button is-danger is-confirm" onClick={deleteMeeting} disabled={deleting === "running"}>
              {deleting === "running" ? "Deleting…" : "Delete meeting?"}
            </button>
            <button className="text-button is-quiet" onClick={() => setDeleting(null)} disabled={deleting === "running"}>
              Cancel
            </button>
          </div>
        ) : (
          <div className="audio-row meeting-actions">
            {folders.length > 0 && (
              <label className="template-choice folder-choice">
                Folder
                <select value={folderId ?? ""} onChange={(e) => onFolderChange(e.target.value || null)}>
                  <option value="">No folder</option>
                  {folders.map((f) => (
                    <option key={f.id} value={f.id}>
                      {f.name}
                    </option>
                  ))}
                </select>
              </label>
            )}
            <button className="text-button" onClick={() => copy("notes")}>
              {copied === "notes" ? "Copied" : "Copy notes"}
            </button>
            <button className="text-button" onClick={() => copy("all")} disabled={segments.length === 0}>
              {copied === "all" ? "Copied" : "Copy notes and transcript"}
            </button>
            <button
              className="text-button"
              onClick={saveFile}
              title="Saves the notes and the transcript as a Markdown file. The file is not encrypted."
            >
              Save to a file…
            </button>
            <button
              className="text-button is-danger"
              onClick={() => setDeleting("confirm")}
              disabled={meeting.state === "recording" || busy !== null}
              title={meeting.state === "recording" ? "Stop the recording first" : undefined}
            >
              Delete meeting
            </button>
          </div>
        )}
        {settings?.programAccess && (
          <label className="audio-row scope-option program-access">
            <input
              type="checkbox"
              checked={meeting.programAccess}
              onChange={(e) => setProgramAccess(e.target.checked)}
            />
            Other programs can read this meeting
          </label>
        )}
        {detail.invitees.length > 0 && (
          <p className="audio-row invitees">
            <span className="invitees-label">In the calendar event:</span> {detail.invitees.join(", ")}
          </p>
        )}
        {savedTo && (
          <p className="setting-note" role="status">
            Saved to {savedTo}
          </p>
        )}
      </header>
      {error && (
        <div className="banner is-error" onClick={() => setError(null)}>
          {error}
        </div>
      )}
      {view.warning && (
        <div className="banner is-warning" onClick={() => dispatch({ type: "dismissWarning" })}>
          {view.warning.message}
        </div>
      )}
      <div className="meeting-body">
        <section className="notes-pane">
          <div className="notes-tabs" role="tablist" aria-label="Notes">
            <button role="tab" aria-selected={tab === "typed"} onClick={() => showTab("typed")}>
              Your notes
            </button>
            <button role="tab" aria-selected={tab === "enhanced"} onClick={() => showTab("enhanced")}>
              Enhanced
              {status.kind === "working" && <span className="enhance-spinner" aria-label="in work" />}
            </button>
            <button role="tab" aria-selected={tab === "ask"} onClick={() => showTab("ask")}>
              Ask
              {turns.some((turn) => turn.answer.state === "pending") && (
                <span className="enhance-spinner" aria-label="in work" />
              )}
            </button>
          </div>
          {/* Both editors stay mounted: an editor that goes away loses its undo history. */}
          <div role="tabpanel" hidden={tab !== "typed"}>
            <Notepad
              initialDoc={detail.notes?.docJson ?? null}
              placeholder="Write notes. Each line you type while recording links to what was said."
              recording={meeting.state === "recording"}
              chipLabels={typedChips}
              activeBlock={tab === "typed" ? activeBlock : null}
              onChipClick={(blockId) => activate(blockId, "always")}
              onCursorBlock={(blockId) => tab === "typed" && activate(blockId, "on-change")}
              onSave={(doc, blocks) => {
                setHasTypedText(blocks.some((b) => b.text.trim() !== ""));
                return api
                  .saveNotes(
                    id,
                    doc,
                    blocks.map((b) => ({ blockId: b.blockId, typedAtMs: b.typedAt, text: b.text })),
                  )
                  .then(
                    (links) => dispatch({ type: "evidence", links }),
                    (e: unknown) => setError(errorMessage(e)),
                  );
              }}
              docSource={docSource}
              saveNow={saveTyped}
            />
          </div>
          <div role="tabpanel" className="enhanced-panel" hidden={tab !== "enhanced"}>
            <EnhancedNotes
              note={view.enhanced}
              status={status}
              onWrite={writeEnhanced}
              templates={templates}
              template={template}
              onTemplate={chooseTemplate}
              chipLabels={citedChips}
              activeBlock={tab === "enhanced" ? activeBlock : null}
              onChipClick={(blockId) => activate(blockId, "always")}
              onCursorBlock={(blockId) => tab === "enhanced" && activate(blockId, "on-change")}
              onSave={saveEnhanced}
              onShowSource={showSource}
              onRemoveSource={removeSource}
              docSource={enhancedDocSource}
              saveNow={saveEnhancedNow}
            />
          </div>
          <div role="tabpanel" hidden={tab !== "ask"}>
            <AskPanel meetingId={id} turns={turns} onAsk={onAsk} onOpenLine={onOpenLine} />
          </div>
        </section>
        <section className="transcript-pane">
          <div className="pane-title">Transcript</div>
          <TranscriptPanel
            segments={segments}
            participants={view.participants}
            knownNames={speakerNames}
            onRenameSpeaker={renameSpeaker}
            echoes={view.echoes}
            provisional={view.provisional}
            gaps={view.gaps}
            sleeps={view.sleeps}
            pause={view.pause}
            highlighted={highlighted}
            found={foundSegment}
            focus={focus}
            onToggleSource={tab === "enhanced" && view.enhanced && activeBlock ? toggleSource : undefined}
          />
        </section>
      </div>
    </div>
  );
}
