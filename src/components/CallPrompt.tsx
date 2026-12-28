import type { AppRef } from "../types";

interface Props {
  app: AppRef;
  onRecord: () => void;
  onDismiss: () => void;
}

/** The offer to record a call: an app started to use the microphone, and no meeting records. */
export function CallPrompt({ app, onRecord, onDismiss }: Props) {
  return (
    <div className="call-prompt" role="status">
      <span>{app.name} uses the microphone. Record this call?</span>
      <button className="primary-button" onClick={onRecord}>
        Record
      </button>
      <button className="text-button is-quiet" onClick={onDismiss}>
        Not now
      </button>
    </div>
  );
}
