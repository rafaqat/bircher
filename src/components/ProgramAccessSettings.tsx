import { useEffect, useState } from "react";

import { api, errorMessage } from "../api";
import { programCommandLine } from "../programAccess";
import type { ProgramCommand, Settings } from "../types";

interface Props {
  settings: Settings;
  /** Resolves when the core stored the settings or refused them. */
  onChange: (settings: Settings) => Promise<void>;
}

/** The switch for the access of other programs on this Mac, and the command that an MCP client starts. */
export function ProgramAccessSettings({ settings, onChange }: Props) {
  const [command, setCommand] = useState<ProgramCommand | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [copied, setCopied] = useState(false);
  const on = settings.programAccess;

  useEffect(() => {
    if (!on) return;
    api.programAccessCommand().then(setCommand, (e: unknown) => setError(errorMessage(e)));
  }, [on]);
  useEffect(() => {
    if (!copied) return;
    const timer = setTimeout(() => setCopied(false), 2000);
    return () => clearTimeout(timer);
  }, [copied]);

  const line = command && programCommandLine(command);
  const copy = () => {
    if (!line) return;
    navigator.clipboard.writeText(line).then(
      () => setCopied(true),
      (e: unknown) => setError(`Cannot copy: ${errorMessage(e)}`),
    );
  };

  return (
    <details className="sidebar-settings">
      <summary>Other programs</summary>
      <label className="scope-option">
        <input
          type="checkbox"
          checked={on}
          onChange={(e) => onChange({ ...settings, programAccess: e.target.checked })}
        />
        Other programs on this Mac can read the meetings that I open to them
      </label>
      <p className="setting-note">
        {on
          ? "A program reads only a meeting with the box “Other programs can read this meeting”. It can list, read and search these meetings. It cannot change them."
          : "Off: no program can read a meeting."}
      </p>
      {on && (
        <>
          <p className="setting-note">
            The text that a program reads leaves the encrypted database of Bircher. Each program that you start can
            use this access while Bircher is open.
          </p>
          {line && (
            <>
              <p className="setting-note">An MCP client starts this command:</p>
              <code className="program-command">{line}</code>
              <button className="text-button" onClick={copy}>
                {copied ? "Copied" : "Copy the command"}
              </button>
            </>
          )}
        </>
      )}
      {error && (
        <p className="setting-error" role="alert">
          {error}
        </p>
      )}
    </details>
  );
}
