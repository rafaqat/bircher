import { useEffect, useState } from "react";

import { api, errorMessage } from "../api";
import type { CalendarAccess, Settings } from "../types";

interface Props {
  settings: Settings;
  /** Resolves when the core stored the settings or refused them. */
  onChange: (settings: Settings) => Promise<void>;
}

const NO_ACCESS =
  "macOS does not let Bircher read the calendar. To change this, open System Settings, then Privacy & Security, then Calendars, and give Bircher the full access.";

/** The switch for the calendar: a new meeting gets the title and the people of the event that runs now. */
export function CalendarSettings({ settings, onChange }: Props) {
  const on = settings.calendar;
  const [asking, setAsking] = useState(false);
  const [access, setAccess] = useState<CalendarAccess | null>(null);
  const [error, setError] = useState<string | null>(null);

  // The user can take the access away in System Settings while the switch is on.
  useEffect(() => {
    if (!on) return;
    let current = true;
    api.calendarAccess(false).then(
      (now) => current && setAccess(now),
      () => current && setAccess(null),
    );
    return () => {
      current = false;
    };
  }, [on]);

  const turnOn = async () => {
    setError(null);
    setAsking(true);
    try {
      // macOS shows its question here, the first time only.
      const now = await api.calendarAccess(true);
      setAccess(now);
      if (now === "granted") await onChange({ ...settings, calendar: true });
      else setError(now === "denied" ? NO_ACCESS : "macOS did not give an answer. Try again.");
    } catch (e) {
      setError(`Cannot ask for the calendar: ${errorMessage(e)}`);
    } finally {
      setAsking(false);
    }
  };
  const turnOff = () => {
    setError(null);
    void onChange({ ...settings, calendar: false });
  };

  return (
    <details className="sidebar-settings">
      <summary>Calendar</summary>
      <label className="scope-option">
        <input
          type="checkbox"
          checked={on}
          disabled={asking}
          onChange={(e) => (e.target.checked ? void turnOn() : turnOff())}
        />
        A new meeting gets its title and its people from my calendar
      </label>
      <p className="setting-note">
        {asking
          ? "macOS asks you for the access to the calendar…"
          : on
            ? "Bircher reads the event that runs when you make a new meeting, or the first event of the next 15 minutes. It changes nothing in the calendar."
            : "Off: Bircher does not read the calendar."}
      </p>
      {on && access !== null && access !== "granted" && !error && (
        <p className="setting-error" role="alert">
          {NO_ACCESS}
        </p>
      )}
      {error && (
        <p className="setting-error" role="alert">
          {error}
        </p>
      )}
    </details>
  );
}
