import { useState } from "react";

import { errorMessage } from "../api";
import type { Settings } from "../types";

interface Props {
  settings: Settings;
  /** Resolves when the core stored the settings or refused them. */
  onChange: (settings: Settings) => Promise<void>;
}

/** The switch for the call prompt: Bircher offers to record when an app starts to use the microphone. */
export function CallPromptSettings({ settings, onChange }: Props) {
  const on = settings.callPrompt;
  const [error, setError] = useState<string | null>(null);
  const change = (callPrompt: boolean) => {
    setError(null);
    onChange({ ...settings, callPrompt }).catch((e: unknown) => setError(errorMessage(e)));
  };
  return (
    <details className="sidebar-settings">
      <summary>Call prompt</summary>
      <label className="scope-option">
        <input type="checkbox" checked={on} onChange={(e) => change(e.target.checked)} />
        Offer to record when an app starts to use the microphone
      </label>
      <p className="setting-note">
        {on
          ? "Bircher sees which apps use the microphone. It does not listen to them, and a recording starts only when you choose “Record”. Nothing leaves this Mac."
          : "Off: Bircher does not look at which apps use the microphone."}
      </p>
      {error && (
        <p className="setting-error" role="alert">
          {error}
        </p>
      )}
    </details>
  );
}
