import type { JSONContent } from "@tiptap/core";
import { expect, test } from "vitest";

import { meetingMarkdown, notesMarkdown, transcriptMarkdown } from "./export";
import type { Segment } from "./types";

const text = (value: string, ...marks: string[]): JSONContent => ({
  type: "text",
  text: value,
  marks: marks.map((type) => (type === "link" ? { type, attrs: { href: "https://example.com/plan" } } : { type })),
});
const paragraph = (...content: JSONContent[]): JSONContent => ({ type: "paragraph", content });
const item = (...content: JSONContent[]): JSONContent => ({ type: "listItem", content });
const segment = (
  id: string,
  track: Segment["track"],
  startS: number,
  value: string,
  speaker: number | null = null,
): Segment => ({
  id,
  track,
  startS,
  endS: startS + 2,
  text: value,
  words: [],
  speaker,
  closed: true,
});

test("a note with headings, marks and nested lists becomes Markdown", () => {
  const doc: JSONContent = {
    type: "doc",
    content: [
      { type: "heading", attrs: { level: 1 }, content: [text("Decisions")] },
      paragraph(text("Ship on "), text("15 March", "bold"), text(", see "), text("the plan", "link"), text(".")),
      paragraph(),
      {
        type: "bulletList",
        content: [
          item(paragraph(text("Pricing: ask "), text("finance", "italic"))),
          item(paragraph(text("Export")), {
            type: "orderedList",
            attrs: { start: 1 },
            content: [item(paragraph(text("CSV"))), item(paragraph(text("PDF", "strike")))],
          }),
        ],
      },
      { type: "blockquote", content: [paragraph(text("Run "), text("make test", "code"))] },
      paragraph(text("line one"), { type: "hardBreak" }, text("line two")),
    ],
  };
  expect(notesMarkdown(doc)).toBe(
    [
      "## Decisions",
      "Ship on **15 March**, see [the plan](https://example.com/plan).",
      "- Pricing: ask *finance*\n- Export\n  1. CSV\n  2. ~~PDF~~",
      "> Run `make test`",
      "line one  \nline two",
    ].join("\n\n"),
  );
});

test("text that looks like Markdown markup stays text", () => {
  const doc: JSONContent = {
    type: "doc",
    content: [
      paragraph(text("# not a heading")),
      paragraph(text("- not a list")),
      paragraph(text("2. not a list")),
      paragraph(text("5 * 3 and snake_case and _under_ and a\\b and `tick`")),
    ],
  };
  expect(notesMarkdown(doc)).toBe(
    ["\\# not a heading", "\\- not a list", "\\2. not a list", "5 \\* 3 and snake_case and \\_under\\_ and a\\\\b and \\`tick\\`"].join("\n\n"),
  );
});

test("the transcript names the speaker and the time, and leaves out echo segments", () => {
  const segments = [
    segment("s1", "system", 3.9, "Priya suggested we move the beta."),
    segment("m1", "mic", 4.4, "Priya suggested we move the beta."),
    segment("m2", "mic", 65.2, " I can send the proposal by Friday. "),
    segment("m3", "mic", 70, " "),
  ];
  expect(transcriptMarkdown({ segments, echoes: { m1: "s1" }, participants: [] })).toBe(
    "**Them** (0:03): Priya suggested we move the beta.\n\n**You** (1:05): I can send the proposal by Friday.",
  );
});

test("a remote speaker has the name the user gave, or a letter for its slot", () => {
  const segments = [
    segment("s1", "system", 1, "Ship it Friday.", 0),
    segment("s2", "system", 3, "Agreed.", 1),
    segment("s3", "system", 5, "Thanks.", 2),
    segment("m1", "mic", 7, "Okay."),
  ];
  const participants = [{ track: "system" as const, speaker: 1, name: "Priya *R*" }];
  expect(transcriptMarkdown({ segments, echoes: {}, participants })).toBe(
    [
      "**Speaker A** (0:01): Ship it Friday.",
      "**Priya \\*R\\*** (0:03): Agreed.",
      "**Speaker C** (0:05): Thanks.",
      "**You** (0:07): Okay.",
    ].join("\n\n"),
  );
});

test("the export has the title, the time, the notes and the transcript only when asked", () => {
  const notes: JSONContent = { type: "doc", content: [paragraph(text("Proposal by Friday"))] };
  const transcript = { segments: [segment("m2", "mic", 65.2, "I can send it.")], echoes: {}, participants: [] };
  expect(meetingMarkdown({ title: "Launch *review*", when: "24 December 2026 at 15:06", notes })).toBe(
    "# Launch \\*review\\*\n\n24 December 2026 at 15:06\n\nProposal by Friday\n",
  );
  expect(meetingMarkdown({ title: "Launch", when: "24 December 2026 at 15:06", notes: null, transcript })).toBe(
    "# Launch\n\n24 December 2026 at 15:06\n\n## Transcript\n\n**You** (1:05): I can send it.\n",
  );
});

test("a title, a name, a note and a transcript line cannot make a picture, a link, HTML or a character reference", () => {
  const payload = "![x](https://example.com/p.png) <img src=x> [a](b) <https://example.com> &lt; &#60; R&D";
  const escaped = "!\\[x\\](https://example.com/p.png) \\<img src=x> \\[a\\](b) \\<https://example.com> \\&lt; \\&#60; R&D";
  const notes: JSONContent = { type: "doc", content: [paragraph(text(payload))] };
  const transcript = { segments: [segment("m2", "mic", 65.2, payload)], echoes: {}, participants: [] };
  expect(meetingMarkdown({ title: payload, when: "24 December 2026 at 15:06", notes, transcript, people: [payload] })).toBe(
    [
      `# ${escaped}`,
      "24 December 2026 at 15:06",
      `People in the calendar event: ${escaped}`,
      escaped,
      `## Transcript\n\n**You** (1:05): ${escaped}`,
    ].join("\n\n") + "\n",
  );
});

test("the export names the people of the calendar event, and has no line for them with no people", () => {
  const notes: JSONContent = { type: "doc", content: [paragraph(text("Proposal by Friday"))] };
  const base = { title: "Launch", when: "24 December 2026 at 15:06", notes };
  expect(meetingMarkdown({ ...base, people: ["Priya Shah", "Omar *H*"] })).toBe(
    "# Launch\n\n24 December 2026 at 15:06\n\nPeople in the calendar event: Priya Shah, Omar \\*H\\*\n\nProposal by Friday\n",
  );
  expect(meetingMarkdown({ ...base, people: [] })).toBe("# Launch\n\n24 December 2026 at 15:06\n\nProposal by Friday\n");
});
