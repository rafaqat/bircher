import type { Participant, Track } from "./types";

/** One speaker of a transcript: the user on the mic track, or a slot of the speaker model on a track. */
export interface SpeakerRef {
  track: Track;
  /** Null when the speaker model gave the words no speaker. */
  speaker: number | null;
}

/** "Speaker A" for slot 0, "Speaker B" for slot 1. */
export function defaultSpeakerName(speaker: number): string {
  return `Speaker ${String.fromCharCode(65 + (speaker % 26))}`;
}

/** The name the user gave to the speaker, when there is one. */
export function givenName({ track, speaker }: SpeakerRef, participants: readonly Participant[]): string | null {
  return participants.find((p) => p.track === track && p.speaker === speaker)?.name ?? null;
}

/** The label of a speaker in the transcript and in an export. */
export function speakerLabel(who: SpeakerRef, participants: readonly Participant[]): string {
  const name = givenName(who, participants);
  if (name) return name;
  if (who.track === "mic") return "You";
  return who.speaker === null ? "Them" : defaultSpeakerName(who.speaker);
}
