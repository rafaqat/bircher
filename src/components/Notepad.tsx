import { type RefObject, useEffect, useRef } from "react";
import type { JSONContent } from "@tiptap/core";
import { EditorContent, useEditor } from "@tiptap/react";
import StarterKit from "@tiptap/starter-kit";
import { Placeholder } from "@tiptap/extensions";

import { BlockMeta, blockIdAt, type NoteBlockInfo, noteBlocks } from "../editor/blockMeta";
import { EvidenceChips, setChips } from "../editor/evidenceChips";
import type { BlockId } from "../types";

const AUTOSAVE_MS = 1000;

interface Props {
  initialDoc: JSONContent | null;
  placeholder: string;
  /** A block gets the time of its first keystroke only while this is true. */
  recording: boolean;
  chipLabels: ReadonlyMap<BlockId, string>;
  activeBlock: BlockId | null;
  onChipClick: (blockId: BlockId) => void;
  onCursorBlock: (blockId: BlockId | null) => void;
  /**
   * Stores the document. Called one second after the last change, and when the editor goes away. The promise
   * ends when the document is stored or the save failed.
   */
  onSave: (doc: JSONContent, blocks: NoteBlockInfo[]) => Promise<void>;
  /** Receives a function that returns the document as it is now, also before its next save. */
  docSource: RefObject<(() => JSONContent) | null>;
  /** Receives a function that stores the document now. Its promise is the promise of `onSave`. */
  saveNow?: RefObject<(() => Promise<void>) | null>;
}

export function Notepad(props: Props) {
  const latest = useRef(props);
  useEffect(() => {
    latest.current = props;
  });
  const pendingSave = useRef<number | null>(null);
  const flush = useRef<() => Promise<void>>(() => Promise.resolve());

  const editor = useEditor({
    extensions: [
      StarterKit.configure({ heading: { levels: [1, 2, 3] }, codeBlock: false, horizontalRule: false }),
      Placeholder.configure({ placeholder: props.placeholder }),
      BlockMeta.configure({ isRecording: () => latest.current.recording }),
      EvidenceChips.configure({ onActivate: (blockId) => latest.current.onChipClick(blockId) }),
    ],
    content: props.initialDoc ?? "",
    editorProps: { attributes: { class: "notepad-doc", spellcheck: "true" } },
    onUpdate: () => {
      if (pendingSave.current !== null) window.clearTimeout(pendingSave.current);
      pendingSave.current = window.setTimeout(() => void flush.current(), AUTOSAVE_MS);
    },
    onSelectionUpdate: ({ editor }) => {
      latest.current.onCursorBlock(blockIdAt(editor.state.doc, editor.state.selection.$from));
    },
  });

  useEffect(() => {
    flush.current = () => {
      if (pendingSave.current !== null) window.clearTimeout(pendingSave.current);
      pendingSave.current = null;
      return editor ? latest.current.onSave(editor.getJSON(), noteBlocks(editor.state.doc)) : Promise.resolve();
    };
  }, [editor]);

  useEffect(
    () => () => {
      if (pendingSave.current !== null) {
        window.clearTimeout(pendingSave.current);
        void flush.current();
      }
    },
    [],
  );

  const { docSource, saveNow } = props;
  useEffect(() => {
    docSource.current = editor ? () => editor.getJSON() : null;
    if (saveNow) saveNow.current = () => flush.current();
    return () => {
      docSource.current = null;
      if (saveNow) saveNow.current = null;
    };
  }, [editor, docSource, saveNow]);

  useEffect(() => {
    if (editor && !editor.isDestroyed) setChips(editor.view, { labels: props.chipLabels, active: props.activeBlock });
  }, [editor, props.chipLabels, props.activeBlock]);

  return <EditorContent editor={editor} className="notepad" />;
}
