import { formatClock } from "./time";
import type { MeaningSearch, SearchHit } from "./types";

/** Where a hit is: the speaker and the time of a transcript line, or the name of the note. */
export function hitPlace(hit: SearchHit): string {
  switch (hit.kind) {
    case "title":
      return "Title";
    case "note":
      return "Your notes";
    case "enhanced":
      return "Enhanced note";
    case "segment": {
      const at = hit.startS === null ? "" : formatClock(hit.startS);
      return [hit.who, at].filter(Boolean).join(" · ");
    }
  }
}

/**
 * The words of a hit for a screen reader. WebKit makes the name of a button from its lines on the screen, and a
 * line that ends before a marked word loses the space between the two words.
 */
export function hitLabel(hit: SearchHit, date: string): string {
  const text = hit.snippet.map((part) => part.text).join("");
  return `${hit.meetingTitle || "Untitled meeting"}, ${date}, ${hitPlace(hit)}: ${text}`;
}

/** What the window shows for a query: the hits, and a line about the search by meaning when it gave no hits. */
export interface Found {
  hits: SearchHit[];
  note: string | null;
}

interface SearchCore {
  search: (query: string) => Promise<SearchHit[]>;
  searchWithMeaning: (query: string) => Promise<MeaningSearch>;
}

/**
 * Runs the two searches for a query and gives `show` each result: first the hits by words, which come at once,
 * then the hits with meaning, which can take seconds when the search model is not in memory. The texts with all
 * the words are the first hits of the two results, so the top of the list does not move.
 */
export async function runSearch(query: string, core: SearchCore, show: (found: Found) => void): Promise<void> {
  const hits = await core.search(query);
  show({ hits, note: null });
  let answer: MeaningSearch;
  try {
    answer = await core.searchWithMeaning(query);
  } catch (e) {
    // The hits by words stay.
    const reason = typeof e === "string" ? e : e instanceof Error ? e.message : String(e);
    show({ hits, note: `The search by meaning failed: ${reason}` });
    return;
  }
  switch (answer.state) {
    case "ready": {
      const texts = answer.unread === 1 ? "1 text" : `${answer.unread} texts`;
      const note = answer.unread > 0 ? `The search model has ${texts} to read. This result does not have their meaning yet.` : null;
      show({ hits: answer.hits, note });
      return;
    }
    case "recording":
      show({ hits, note: "The search by meaning starts again when the recording ends." });
      return;
    case "no_model":
      return;
  }
}

/** The line before hit `i` when it starts a group of hits that are not texts with all the words. */
export function hitHeading(hits: SearchHit[], i: number): string | null {
  const how = hits[i]?.matched;
  if (how === undefined || how === "all_words" || hits[i - 1]?.matched === how) return null;
  if (how === "some_words") {
    return i === 0 ? "No text has all these words. These have some of them:" : "These have some of the words:";
  }
  return i === 0 ? "No text has all these words. These are the nearest by meaning:" : "Related by meaning:";
}
