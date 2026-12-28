import { Extension } from "@tiptap/core";
import type { Node as PMNode, ResolvedPos } from "@tiptap/pm/model";
import { Plugin, PluginKey } from "@tiptap/pm/state";

import type { BlockId } from "../types";

const BLOCK_TYPES = ["paragraph", "heading", "listItem"];
const META = "blockMeta";

/** A note block is a heading, a list item, or a paragraph that is not the text of a list item. */
function isNoteBlock(node: PMNode, parent: PMNode | null): boolean {
  const name = node.type.name;
  if (name === "listItem" || name === "heading") return true;
  return name === "paragraph" && parent?.type.name !== "listItem";
}

function blockText(node: PMNode): string {
  return node.type.name === "listItem" ? (node.firstChild?.textContent ?? "") : node.textContent;
}

function readAttrs(node: PMNode): { blockId: BlockId | null; typedAt: number | null } {
  const { blockId, typedAt } = node.attrs;
  return {
    blockId: typeof blockId === "string" && blockId !== "" ? blockId : null,
    typedAt: typeof typedAt === "number" ? typedAt : null,
  };
}

export interface NoteBlockInfo {
  blockId: BlockId;
  /** Wall-clock ms of the first keystroke while recording. */
  typedAt: number | null;
  text: string;
  pos: number;
}

export function noteBlocks(doc: PMNode): NoteBlockInfo[] {
  const blocks: NoteBlockInfo[] = [];
  doc.descendants((node, pos, parent) => {
    if (!isNoteBlock(node, parent)) return true;
    const { blockId, typedAt } = readAttrs(node);
    if (blockId) blocks.push({ blockId, typedAt, text: blockText(node), pos });
    return true;
  });
  return blocks;
}

/** The position of the innermost note block around `$pos`, or null. */
function noteBlockAt($pos: ResolvedPos): number | null {
  for (let depth = $pos.depth; depth > 0; depth--) {
    if (isNoteBlock($pos.node(depth), $pos.node(depth - 1))) return $pos.before(depth);
  }
  return null;
}

export function blockIdAt(doc: PMNode, $pos: ResolvedPos): BlockId | null {
  const pos = noteBlockAt($pos);
  const node = pos === null ? null : doc.nodeAt(pos);
  return node ? readAttrs(node).blockId : null;
}

function newBlockId(): BlockId {
  return `b_${crypto.randomUUID()}`;
}

export interface BlockMetaOptions {
  isRecording: () => boolean;
}

/**
 * Gives every note block a unique `blockId`, and stamps `typedAt` with the wall-clock time of the first
 * keystroke into the block while the meeting records. `typedAt` never changes after that.
 */
export const BlockMeta = Extension.create<BlockMetaOptions>({
  name: "blockMeta",

  addOptions() {
    return { isRecording: () => false };
  },

  addGlobalAttributes() {
    return [
      {
        types: BLOCK_TYPES,
        attributes: {
          blockId: {
            default: null,
            keepOnSplit: false,
            parseHTML: (el) => el.getAttribute("data-block-id"),
            renderHTML: (attrs) => (attrs.blockId ? { "data-block-id": String(attrs.blockId) } : {}),
          },
          typedAt: {
            default: null,
            keepOnSplit: false,
            parseHTML: (el) => {
              const value = Number(el.getAttribute("data-typed-at"));
              return Number.isFinite(value) && value > 0 ? value : null;
            },
            renderHTML: (attrs) => (attrs.typedAt ? { "data-typed-at": String(attrs.typedAt) } : {}),
          },
        },
      },
    ];
  },

  addProseMirrorPlugins() {
    const { isRecording } = this.options;
    return [
      new Plugin({
        key: new PluginKey(META),
        appendTransaction(transactions, _oldState, newState) {
          const edits = transactions.filter((t) => t.docChanged && !t.getMeta(META));
          if (edits.length === 0) return null;
          const tr = newState.tr;
          const seen = new Set<BlockId>();
          newState.doc.descendants((node, pos, parent) => {
            if (!isNoteBlock(node, parent)) return true;
            const { blockId } = readAttrs(node);
            if (blockId && !seen.has(blockId)) {
              seen.add(blockId);
              return true;
            }
            const fresh = newBlockId();
            seen.add(fresh);
            tr.setNodeAttribute(pos, "blockId", fresh);
            // A copy of a block (a paste) is a new block: it has not been typed into yet.
            if (blockId) tr.setNodeAttribute(pos, "typedAt", null);
            return true;
          });
          if (isRecording()) {
            const pos = noteBlockAt(tr.doc.resolve(newState.selection.from));
            const node = pos === null ? null : tr.doc.nodeAt(pos);
            if (pos !== null && node && readAttrs(node).typedAt === null && blockText(node) !== "") {
              tr.setNodeAttribute(pos, "typedAt", Date.now());
            }
          }
          if (!tr.docChanged) return null;
          return tr.setMeta(META, true).setMeta("addToHistory", false);
        },
      }),
    ];
  },
});
