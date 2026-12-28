import { hitPlace } from "./search";
import type { ChatAnswer, ChatLine, ChatMeeting, ChatScope, SearchHit } from "./types";

/** One question of the chat and what came back. The window keeps the turns. The core stores none of them. */
export interface ChatTurn {
  id: number;
  scope: ChatScope;
  /** The title of the meeting that the question is about, or null for all meetings. */
  meetingTitle: string | null;
  question: string;
  answer: ChatAnswer | { state: "pending" } | { state: "failed"; reason: string };
}

/** A cited line as a search hit: a click opens its meeting at that line, as for a hit of the search. */
export function lineAsHit(line: ChatLine): SearchHit {
  return {
    meetingId: line.meetingId,
    meetingTitle: line.meetingTitle,
    meetingAtMs: line.meetingAtMs,
    kind: line.kind,
    reference: line.reference,
    startS: line.startS,
    who: line.who,
    snippet: [{ text: line.text, hit: false }],
    matched: "all_words",
  };
}

/** The name of a cited line: its meeting, the day, and the speaker with the time or the name of the note. */
export function lineLabel(line: ChatLine, date: string): string {
  return `${line.meetingTitle || "Untitled meeting"}, ${date} · ${hitPlace(lineAsHit(line))}`;
}

/** What the window says below the statements of meetings that do not agree. */
export function laterNote(later: ChatMeeting, date: string): string {
  return `These meetings do not agree. The later one is “${later.title || "Untitled meeting"}”, ${date}.`;
}

/** What the window says for a turn that has no statements. Null for an answer with statements. */
export function turnNote(answer: ChatTurn["answer"]): string | null {
  switch (answer.state) {
    case "answered":
      return null;
    case "pending":
      return "The notes model reads the meetings. This can take a minute.";
    case "no_answer":
      if (answer.read === 0) return "No line of the meetings has a word of this question.";
      return answer.read === 1
        ? "The model read 1 line. It does not answer this question."
        : `The model read ${answer.read} lines. They do not answer this question.`;
    case "no_model":
      return "The notes model is not on this Mac. Download it in “Notes model”.";
    case "recording":
      return "The notes model does not run during a recording. Ask again after the recording.";
    case "busy":
      return "The notes model writes an enhanced note now. Ask again when the note is ready.";
    case "failed":
      return `The question failed: ${answer.reason}`;
  }
}
