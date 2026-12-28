import { Extension } from "@tiptap/core";
import type { EditorView } from "@tiptap/pm/view";
import { Decoration, DecorationSet } from "@tiptap/pm/view";
import { Plugin, PluginKey } from "@tiptap/pm/state";

import type { BlockId } from "../types";
import { noteBlocks } from "./blockMeta";

export interface ChipState {
  /** mm:ss label per block that has evidence. */
  labels: ReadonlyMap<BlockId, string>;
  active: BlockId | null;
}

const key = new PluginKey<ChipState>("evidenceChips");
const empty: ChipState = { labels: new Map(), active: null };

export function setChips(view: EditorView, chips: ChipState): void {
  view.dispatch(view.state.tr.setMeta(key, chips));
}

export interface EvidenceChipOptions {
  onActivate: (blockId: BlockId) => void;
}

/** Draws a time chip in the left margin of every block with evidence links, and marks the active block. */
export const EvidenceChips = Extension.create<EvidenceChipOptions>({
  name: "evidenceChips",

  addOptions() {
    return { onActivate: () => {} };
  },

  addProseMirrorPlugins() {
    const { onActivate } = this.options;
    return [
      new Plugin<ChipState>({
        key,
        state: {
          init: () => empty,
          apply: (tr, value) => tr.getMeta(key) ?? value,
        },
        props: {
          decorations(state) {
            const chips = key.getState(state) ?? empty;
            if (chips.labels.size === 0) return DecorationSet.empty;
            const decorations: Decoration[] = [];
            for (const block of noteBlocks(state.doc)) {
              const label = chips.labels.get(block.blockId);
              if (!label) continue;
              const node = state.doc.nodeAt(block.pos);
              if (!node) continue;
              const active = chips.active === block.blockId;
              decorations.push(
                Decoration.node(block.pos, block.pos + node.nodeSize, {
                  class: active ? "has-evidence is-evidence-active" : "has-evidence",
                }),
                Decoration.widget(block.pos + 1, () => chip(block.blockId, label, active, onActivate), {
                  side: -1,
                  key: `chip:${block.blockId}:${label}:${active}`,
                  ignoreSelection: true,
                  stopEvent: () => true,
                }),
              );
            }
            return DecorationSet.create(state.doc, decorations);
          },
        },
      }),
    ];
  },
});

function chip(blockId: BlockId, label: string, active: boolean, onActivate: (blockId: BlockId) => void): HTMLElement {
  const el = document.createElement("span");
  el.className = active ? "evidence-chip is-active" : "evidence-chip";
  el.contentEditable = "false";
  el.textContent = label;
  el.title = "Show what was said";
  el.addEventListener("mousedown", (event) => {
    event.preventDefault();
    onActivate(blockId);
  });
  return el;
}
