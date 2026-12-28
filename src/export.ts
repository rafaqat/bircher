import type { JSONContent } from "@tiptap/core";

import { speakerLabel } from "./speakers";
import { formatClock } from "./time";
import type { Participant, Segment, SegmentId } from "./types";

/**
 * Characters that start Markdown markup inside a line. An underscore inside a word starts none. A bracket starts
 * a link or a picture, `<` starts HTML or a link, and `&` starts a character reference. The title and the people
 * of a calendar event are text of another person, so the export must show them as plain text.
 */
function escapeText(text: string): string {
  return text
    .replace(/[\\`*[\]<]/g, "\\$&")
    .replace(/&(?=#?\w+;)/g, "\\&")
    .replace(/(^|[^\p{L}\p{N}])_|_(?=[^\p{L}\p{N}]|$)/gu, (m) => m.replace("_", "\\_"));
}

/** A line that would start a heading, a quote or a list gets a backslash. */
function escapeLineStart(line: string): string {
  return line.replace(/^(\s*)(#{1,6}\s|>|[-+]\s|\d+[.)]\s)/, "$1\\$2");
}

const MARKS: Record<string, (text: string, attrs: Record<string, unknown>) => string> = {
  bold: (text) => `**${text}**`,
  italic: (text) => `*${text}*`,
  strike: (text) => `~~${text}~~`,
  link: (text, attrs) => (typeof attrs.href === "string" ? `[${text}](${attrs.href})` : text),
};

function inline(nodes: JSONContent[] | undefined): string {
  return (nodes ?? [])
    .map((node) => {
      if (node.type === "hardBreak") return "  \n";
      const text = node.text ?? "";
      const marks = node.marks ?? [];
      if (marks.some((m) => m.type === "code")) return `\`${text}\``;
      return marks.reduce((out, mark) => MARKS[mark.type]?.(out, mark.attrs ?? {}) ?? out, escapeText(text));
    })
    .join("");
}

function indent(text: string, prefix: string): string {
  return text
    .split("\n")
    .map((line, i) => (i === 0 || line === "" ? line : prefix + line))
    .join("\n");
}

function list(node: JSONContent, marker: (index: number) => string): string {
  return (node.content ?? [])
    .map((item, i) => {
      const lead = marker(i);
      return lead + indent(blocks(item.content, "\n"), " ".repeat(lead.length));
    })
    .join("\n");
}

function block(node: JSONContent): string {
  switch (node.type) {
    case "heading":
      // The title of the export is the only first-level heading.
      return `${"#".repeat(Math.min(6, Number(node.attrs?.level ?? 1) + 1))} ${inline(node.content)}`;
    case "bulletList":
      return list(node, () => "- ");
    case "orderedList":
      return list(node, (i) => `${Number(node.attrs?.start ?? 1) + i}. `);
    case "blockquote":
      return blocks(node.content, "\n\n")
        .split("\n")
        .map((line) => (line ? `> ${line}` : ">"))
        .join("\n");
    default:
      return escapeLineStart(inline(node.content));
  }
}

function blocks(nodes: JSONContent[] | undefined, separator: string): string {
  return (nodes ?? [])
    .map(block)
    .filter((text) => text !== "")
    .join(separator);
}

/** The notepad document as Markdown. Empty paragraphs are dropped. */
export function notesMarkdown(doc: JSONContent | null): string {
  return blocks(doc?.content, "\n\n");
}

export interface TranscriptExport {
  segments: Segment[];
  echoes: Record<SegmentId, SegmentId>;
  participants: Participant[];
}

/** One paragraph for each segment, in time order. Mic segments that repeat the meeting audio are left out. */
export function transcriptMarkdown({ segments, echoes, participants }: TranscriptExport): string {
  return segments
    .filter((s) => !(s.id in echoes) && s.text.trim() !== "")
    .map((s) => `**${escapeText(speakerLabel(s, participants))}** (${formatClock(s.startS)}): ${escapeText(s.text.trim())}`)
    .join("\n\n");
}

export interface MeetingExport {
  title: string;
  /** The start of the meeting, as the reader sees it. */
  when: string;
  notes: JSONContent | null;
  /** Without it, the export has no transcript section. */
  transcript?: TranscriptExport;
  /** The people of the calendar event. With none, the export has no line for them. */
  people?: string[];
}

export function meetingMarkdown({ title, when, notes, transcript, people }: MeetingExport): string {
  const said = transcript && transcriptMarkdown(transcript);
  const invited = people?.length ? `People in the calendar event: ${people.map(escapeText).join(", ")}` : null;
  return [`# ${escapeText(title)}`, when, invited, notesMarkdown(notes), said && `## Transcript\n\n${said}`]
    .filter(Boolean)
    .join("\n\n")
    .concat("\n");
}
