import type { RecordingStatus } from "../recording";

/** The shape tells the states apart without colour: a dot records, two bars pause, a lock is off the record. */
export function StateMark({ status }: { status: RecordingStatus }) {
  return <span className={`state-mark is-${status}`} aria-hidden="true" />;
}
