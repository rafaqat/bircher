import { useState } from "react";

import { type ChatTurn, laterNote, lineAsHit, lineLabel, turnNote } from "../chat";
import { formatDate } from "../time";
import type { ChatScope, MeetingId, SearchHit } from "../types";

interface Props {
  meetingId: MeetingId;
  turns: ChatTurn[];
  onAsk: (scope: ChatScope, question: string) => void;
  /** Opens the meeting of a cited line at that line. */
  onOpenLine: (hit: SearchHit) => void;
}

/**
 * Questions to the notes model about this meeting or about all meetings. Each statement of an answer shows the
 * lines that it cites, and a click on a line opens it.
 */
export function AskPanel({ meetingId, turns, onAsk, onOpenLine }: Props) {
  const [question, setQuestion] = useState("");
  const [all, setAll] = useState(false);
  const waiting = turns.some((turn) => turn.answer.state === "pending");
  const ask = () => {
    if (question.trim() === "" || waiting) return;
    onAsk(all ? { kind: "all" } : { kind: "meeting", id: meetingId }, question.trim());
    setQuestion("");
  };
  return (
    <div className="ask-panel">
      <ol className="ask-turns" aria-label="Questions and answers">
        {turns.map((turn) => {
          const note = turnNote(turn.answer);
          return (
            <li key={turn.id} className="ask-turn">
              <p className="ask-question">
                {turn.question}
                <span className="ask-scope">
                  {turn.scope.kind === "all" ? "All meetings" : turn.meetingTitle || "Untitled meeting"}
                </span>
              </p>
              {note && (
                <p
                  className={turn.answer.state === "failed" ? "setting-error" : "ask-note"}
                  role={turn.answer.state === "failed" ? "alert" : "status"}
                >
                  {note}
                </p>
              )}
              {turn.answer.state === "answered" &&
                turn.answer.statements.map((statement, n) => (
                  <div key={n} className="ask-statement">
                    <p>{statement.text}</p>
                    {statement.lines.map((line) => (
                      <button
                        key={`${line.meetingId}-${line.reference}`}
                        className="ask-line"
                        title={line.text}
                        onClick={() => onOpenLine(lineAsHit(line))}
                      >
                        {lineLabel(line, formatDate(line.meetingAtMs))}
                      </button>
                    ))}
                  </div>
                ))}
              {turn.answer.state === "answered" && turn.answer.later && (
                <p className="ask-note" role="note">
                  {laterNote(turn.answer.later, formatDate(turn.answer.later.atMs))}
                </p>
              )}
            </li>
          );
        })}
      </ol>
      <form
        className="ask-form"
        onSubmit={(e) => {
          e.preventDefault();
          ask();
        }}
      >
        <input
          className="ask-input"
          type="text"
          placeholder="Ask about your meetings"
          aria-label="Question"
          value={question}
          onChange={(e) => setQuestion(e.target.value)}
        />
        <button className="record-button" type="submit" disabled={waiting || question.trim() === ""}>
          Ask
        </button>
      </form>
      <div className="ask-scopes" role="radiogroup" aria-label="What the question is about">
        <label className="scope-option">
          <input type="radio" name="ask-scope" checked={!all} onChange={() => setAll(false)} />
          This meeting
        </label>
        <label className="scope-option">
          <input type="radio" name="ask-scope" checked={all} onChange={() => setAll(true)} />
          All meetings
        </label>
      </div>
      <p className="setting-note">
        The notes model on this Mac writes the answer. An answer can be wrong: open the lines under a statement to
        check it. Each question stands alone, and Bircher stores no question and no answer.
      </p>
    </div>
  );
}
