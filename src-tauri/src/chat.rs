//! The meeting chat: a question about one meeting or about all meetings (docs/architecture.md, "Meeting
//! chat"). The notes model reads lines of the meetings and writes statements. Each statement cites lines, and
//! the code keeps a statement only when a quote of it is in a line of the request.

use std::collections::{BTreeMap, BTreeSet};

use serde::Deserialize;
use serde_json::{json, Value};

use crate::day::local_day;
use crate::domain::*;
use crate::error::{Error, Result};
use crate::facts;
use crate::search::{self, Vector};
use crate::store::{SearchText, Store};

pub const PROMPT_VERSION: &str = "chat-4";

/// The most characters of meeting text in one request: about 2,500 tokens. The model reads a request of this
/// size in a few seconds, and the user waits for the answer.
pub const REQUEST_CHARS: usize = 10_000;

/// The most tokens of one answer.
pub const MAX_ANSWER_TOKENS: u32 = 800;

/// The lines before and after a found line that go into the request with it. A line of a meeting often needs
/// the line before it: "Agreed." says nothing alone.
const NEIGHBOURS: usize = 2;

const RULES: &str = r#"You answer a question about the meetings of the user. You get lines of transcripts and typed notes, grouped by meeting, and then the question. Each line starts with its number in square brackets, then the speaker. "You" is the user of the app.

Rules:
- Use only what the lines say about the thing that the question asks. Leave out lines about other things.
- When no line is about the question, give no statement. Do not write that the lines do not answer the question.
- When a speaker says that the thing is not known or not decided, report that.
- Inside one meeting, when a speaker corrects a value or the meeting changes its mind, report only the final state of that meeting.
- A suggestion that nobody agreed to is not a decision. Say that it was a suggestion.
- Write each statement as one short sentence. Give the fewest statements that answer the question.
- A statement is about one meeting. Do not name the meeting or its date in the statement: the app shows them with the line that you cite.
- evidence: the line that supports the statement best, and a quote of 4 to 10 words from that line, copied exactly."#;

const MANY_MEETINGS: &str = "- When more than one meeting answers the question, write one statement for each of these meetings, also when a later meeting changed the answer.
- meetings_differ: true when two of your statements give different answers to the question. false when they agree, or when they are about different things.";

/// The system text of a request. A statement does not name its meeting: the model put the title of one
/// meeting before the words of another in the measurement, and the window shows the meeting of each cited
/// line.
pub fn system(picked: &[Picked]) -> String {
    if many_meetings(picked) {
        format!("{RULES}\n{MANY_MEETINGS}")
    } else {
        RULES.into()
    }
}

/// True when the lines are from more than one meeting. Only then the answer has `meetings_differ`.
fn many_meetings(picked: &[Picked]) -> bool {
    picked
        .iter()
        .any(|p| p.line.meeting_id != picked[0].line.meeting_id)
}

/// The day of a time in words, in the time zone of this Mac: "Tuesday 3 March 2026".
pub fn day_in_words(at_ms: i64) -> String {
    const DAYS: [&str; 7] = [
        "Sunday",
        "Monday",
        "Tuesday",
        "Wednesday",
        "Thursday",
        "Friday",
        "Saturday",
    ];
    const MONTHS: [&str; 12] = [
        "January",
        "February",
        "March",
        "April",
        "May",
        "June",
        "July",
        "August",
        "September",
        "October",
        "November",
        "December",
    ];
    let Some(day) = local_day(at_ms) else {
        return "day not known".into();
    };
    format!(
        "{} {} {} {}",
        DAYS[day.weekday as usize],
        day.day,
        MONTHS[day.month as usize - 1],
        day.year
    )
}

/// One line of a request, with what the request text needs to know about its place.
#[derive(Debug, Clone, PartialEq)]
pub struct Picked {
    pub line: ChatLine,
    /// The line before it in the request is the line before it in the meeting.
    pub follows: bool,
}

/// The lines of one meeting that the model can cite: the transcript in time order, then the typed notes.
struct Source {
    meeting: Meeting,
    lines: Vec<SearchText>,
    /// How many of `lines` are transcript lines. They come first.
    spoken: usize,
}

impl Source {
    fn read(store: &Store, id: &MeetingId) -> Result<Source> {
        let (spoken, notes): (Vec<_>, Vec<_>) = search::texts(store, id)?
            .into_iter()
            .filter(|text| matches!(text.kind, SearchKind::Segment | SearchKind::Note))
            .partition(|text| text.kind == SearchKind::Segment);
        Ok(Source {
            meeting: store.meeting(id)?,
            spoken: spoken.len(),
            lines: spoken.into_iter().chain(notes).collect(),
        })
    }

    fn line(&self, at: usize) -> ChatLine {
        let line = &self.lines[at];
        ChatLine {
            meeting_id: self.meeting.id.clone(),
            meeting_title: self.meeting.title.clone(),
            meeting_at_ms: self
                .meeting
                .started_at_ms
                .unwrap_or(self.meeting.created_at_ms),
            kind: line.kind,
            reference: line.reference.clone().unwrap_or_default(),
            start_s: line.start_s,
            who: line.who.clone(),
            text: line.body.clone(),
        }
    }

    /// The lines `chosen`, in the order of the meeting.
    fn picked(&self, chosen: &BTreeSet<usize>) -> Vec<Picked> {
        chosen
            .iter()
            .map(|&at| Picked {
                line: self.line(at),
                follows: at > 0 && at < self.spoken && chosen.contains(&(at - 1)),
            })
            .collect()
    }
}

/// The lines that the model reads for a question. A meeting that fits in `REQUEST_CHARS` goes in whole when
/// the question is about that meeting. In the other cases the search finds lines, with the words of the
/// question and, with `vector`, by meaning. Each found line comes with the lines around it. The result has the
/// meetings oldest first, so that "the later meeting" is the lower one in the request.
pub fn lines(
    store: &mut Store,
    scope: &ChatScope,
    question: &str,
    vector: Option<&Vector>,
) -> Result<Vec<Picked>> {
    search::refresh(store)?;
    let only = match scope {
        ChatScope::Meeting { id } => Some(id),
        ChatScope::All => None,
    };
    let mut sources: BTreeMap<MeetingId, Source> = BTreeMap::new();
    let mut chosen: BTreeMap<MeetingId, BTreeSet<usize>> = BTreeMap::new();
    if let Some(id) = only {
        let source = Source::read(store, id)?;
        let chars: usize = source.lines.iter().map(|l| l.body.chars().count()).sum();
        if chars <= REQUEST_CHARS {
            let all: BTreeSet<usize> = (0..source.lines.len()).collect();
            return Ok(source.picked(&all));
        }
        sources.insert(id.clone(), source);
    }

    let mut chars = 0;
    'found: for row in search::for_question(store, question, vector, only)? {
        if !matches!(row.kind, SearchKind::Segment | SearchKind::Note) {
            continue;
        }
        if !sources.contains_key(&row.meeting_id) {
            let source = Source::read(store, &row.meeting_id)?;
            sources.insert(row.meeting_id.clone(), source);
        }
        let source = &sources[&row.meeting_id];
        let Some(at) = source
            .lines
            .iter()
            .position(|line| line.kind == row.kind && line.reference == row.reference)
        else {
            continue;
        };
        // The found line first: a full request leaves out lines around it, not the line.
        let mut wanted = vec![at];
        if at < source.spoken {
            let around = at.saturating_sub(NEIGHBOURS)..(at + NEIGHBOURS + 1).min(source.spoken);
            wanted.extend(around.filter(|near| *near != at));
        }
        let lines = chosen.entry(row.meeting_id.clone()).or_default();
        for line in wanted {
            if lines.contains(&line) {
                continue;
            }
            let length = source.lines[line].body.chars().count();
            if chars + length > REQUEST_CHARS {
                if line == at {
                    break 'found;
                }
                continue;
            }
            chars += length;
            lines.insert(line);
        }
    }

    let mut meetings: Vec<(&Source, &BTreeSet<usize>)> = chosen
        .iter()
        .filter(|(_, lines)| !lines.is_empty())
        .map(|(id, lines)| (&sources[id], lines))
        .collect();
    meetings.sort_by_key(|(source, _)| {
        let at = source
            .meeting
            .started_at_ms
            .unwrap_or(source.meeting.created_at_ms);
        (at, source.meeting.id.clone())
    });
    Ok(meetings
        .into_iter()
        .flat_map(|(source, lines)| source.picked(lines))
        .collect())
}

/// The user text of the request: the lines with their numbers, then the question. Line number 1 is
/// `picked[0]`. `date` gives the day of a meeting in words. The question is last: the server keeps the
/// request, so the next question about the same lines reads only the question.
pub fn request(question: &str, picked: &[Picked], date: impl Fn(i64) -> String) -> String {
    let mut text = String::new();
    let mut meeting = 0;
    for (index, Picked { line, follows }) in picked.iter().enumerate() {
        let before = index.checked_sub(1).map(|at| &picked[at].line);
        let new_meeting = before.is_none_or(|b| b.meeting_id != line.meeting_id);
        if new_meeting {
            meeting += 1;
            let title = match line.meeting_title.trim() {
                "" => "Untitled meeting",
                title => title,
            };
            text.push_str(&format!(
                "Meeting {meeting}: \"{title}\", {}\n",
                date(line.meeting_at_ms)
            ));
        }
        let is_note = line.kind == SearchKind::Note;
        if is_note && (new_meeting || before.is_some_and(|b| b.kind != SearchKind::Note)) {
            text.push_str("Typed notes of the user:\n");
        } else if !is_note && !new_meeting && !follows {
            // Lines of the meeting that are not in the request.
            text.push_str("…\n");
        }
        let who = line.who.as_deref().unwrap_or_default();
        let who = if who.is_empty() {
            String::new()
        } else {
            format!("{who}: ")
        };
        text.push_str(&format!("[{}] {who}{}\n", index + 1, line.text));
        // An empty line after the last line of a meeting.
        if picked
            .get(index + 1)
            .is_none_or(|next| next.line.meeting_id != line.meeting_id)
        {
            text.push('\n');
        }
    }
    text.push_str(&format!("Question: {}\n", question.trim()));
    text
}

/// The JSON schema of an answer for these lines. The evidence comes first: the model finds the words, then
/// writes the statement. With lines of more than one meeting, the model says last whether its statements
/// differ.
pub fn schema(picked: &[Picked]) -> Value {
    let mut schema = json!({
        "type": "object",
        "properties": {
            "statements": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {
                        "evidence": {
                            "type": "array",
                            "items": {
                                "type": "object",
                                "properties": {
                                    "line": { "type": "integer" },
                                    "quote": { "type": "string" },
                                },
                                "required": ["line", "quote"],
                                "additionalProperties": false,
                            },
                            "minItems": 1,
                            "maxItems": 3,
                        },
                        "text": { "type": "string" },
                    },
                    "required": ["evidence", "text"],
                    "additionalProperties": false,
                },
                "maxItems": 5,
            },
        },
        "required": ["statements"],
        "additionalProperties": false,
    });
    if many_meetings(picked) {
        schema["properties"]["meetings_differ"] = json!({ "type": "boolean" });
        schema["required"] = json!(["statements", "meetings_differ"]);
    }
    schema
}

#[derive(Deserialize)]
struct Answer {
    statements: Vec<Claim>,
    #[serde(default)]
    meetings_differ: bool,
}

#[derive(Deserialize)]
struct Claim {
    evidence: Vec<Quote>,
    text: String,
}

#[derive(Deserialize)]
struct Quote {
    line: i64,
    quote: String,
}

/// What the code did with the answer of the model.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Reading {
    pub statements: Vec<ChatStatement>,
    /// What the model said for each statement that the code removed, because no quote of the statement is in
    /// a line of the request.
    pub without_evidence: Vec<String>,
    /// The latest of the cited meetings, when the model says that the meetings differ and the statements
    /// that stay cite more than one meeting.
    pub later: Option<ChatMeeting>,
}

/// The statements of an answer that have their evidence. A quote counts when its words are in the cited line,
/// in sequence, or in exactly one other line of the request: the model sometimes gives the number of the
/// line next to the one that it quotes.
pub fn read(answer: &str, picked: &[Picked]) -> Result<Reading> {
    let answer: Answer = serde_json::from_str(answer).map_err(|e| {
        Error::Model(format!(
            "the chat answer does not have the fields of its schema: {e}"
        ))
    })?;
    let lines: Vec<Vec<String>> = picked.iter().map(|p| facts::words(&p.line.text)).collect();
    let mut reading = Reading::default();
    let Answer {
        statements,
        meetings_differ,
    } = answer;
    for claim in statements {
        let mut cited: Vec<ChatLine> = vec![];
        for Quote { line, quote } in &claim.evidence {
            let quote = facts::words(quote);
            let has = |at: &usize| {
                // A short line can be its own quote: "Wednesday works."
                let enough = quote.len() >= 3 || quote.len() == lines[*at].len();
                enough && !quote.is_empty() && lines[*at].windows(quote.len()).any(|w| w == quote)
            };
            let at_number = usize::try_from(*line - 1)
                .ok()
                .filter(|at| *at < lines.len() && has(at));
            let found = at_number.or_else(|| {
                let mut others = (0..lines.len()).filter(has);
                others.next().filter(|_| others.next().is_none())
            });
            let Some(at) = found else { continue };
            if !cited.contains(&picked[at].line) {
                cited.push(picked[at].line.clone());
            }
        }
        let text = claim.text.trim();
        if cited.is_empty() || text.is_empty() {
            let quotes: Vec<String> = claim
                .evidence
                .iter()
                .map(|Quote { line, quote }| format!("[{line}] \"{quote}\""))
                .collect();
            reading
                .without_evidence
                .push(format!("{text} {}", quotes.join(" ")));
            continue;
        }
        reading.statements.push(ChatStatement {
            text: text.into(),
            lines: cited,
        });
    }
    // The older meeting first. The model gives no order.
    reading
        .statements
        .sort_by_key(|s| (s.lines[0].meeting_at_ms, s.lines[0].meeting_id.clone()));
    if meetings_differ {
        let cited = || reading.statements.iter().flat_map(|s| &s.lines);
        let latest = cited().max_by_key(|line| (line.meeting_at_ms, &line.meeting_id));
        reading.later = latest
            .filter(|latest| cited().any(|line| line.meeting_id != latest.meeting_id))
            .map(|line| ChatMeeting {
                meeting_id: line.meeting_id.clone(),
                title: line.meeting_title.clone(),
                at_ms: line.meeting_at_ms,
            });
    }
    Ok(reading)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(meeting: &str, at_ms: i64, reference: &str, who: &str, text: &str) -> ChatLine {
        ChatLine {
            meeting_id: MeetingId(meeting.into()),
            meeting_title: format!("Title of {meeting}"),
            meeting_at_ms: at_ms,
            kind: SearchKind::Segment,
            reference: reference.into(),
            start_s: Some(1.0),
            who: Some(who.into()),
            text: text.into(),
        }
    }

    fn picked() -> Vec<Picked> {
        let note = ChatLine {
            kind: SearchKind::Note,
            who: None,
            start_s: None,
            ..line("m1", 1, "b1", "", "Ask Sam about the date")
        };
        vec![
            Picked {
                line: line(
                    "m1",
                    1,
                    "s1",
                    "Maya",
                    "The free tier is three projects. That's final.",
                ),
                follows: false,
            },
            Picked {
                line: line("m1", 1, "s2", "Tom", "Three projects, agreed."),
                follows: true,
            },
            Picked {
                line: line("m1", 1, "s7", "You", "Wednesday works."),
                follows: false,
            },
            Picked {
                line: note,
                follows: false,
            },
            Picked {
                line: line(
                    "m2",
                    2,
                    "t1",
                    "Maya",
                    "We raise the free tier to five projects.",
                ),
                follows: false,
            },
        ]
    }

    #[test]
    fn the_request_numbers_the_lines_and_names_each_meeting() {
        let text = request(" How many projects? ", &picked(), |ms| format!("day {ms}"));
        assert_eq!(
            text,
            "Meeting 1: \"Title of m1\", day 1\n\
             [1] Maya: The free tier is three projects. That's final.\n\
             [2] Tom: Three projects, agreed.\n\
             …\n\
             [3] You: Wednesday works.\n\
             Typed notes of the user:\n\
             [4] Ask Sam about the date\n\
             \n\
             Meeting 2: \"Title of m2\", day 2\n\
             [5] Maya: We raise the free tier to five projects.\n\
             \n\
             Question: How many projects?\n"
        );
    }

    #[test]
    fn a_statement_stays_only_when_a_quote_of_it_is_in_a_line() {
        let answer = json!({ "statements": [
            { "evidence": [{ "line": 1, "quote": "the free tier is three projects" }],
              "text": " The free tier is three projects. " },
            // The number of the line next to the quoted one.
            { "evidence": [{ "line": 4, "quote": "raise the free tier to five" }],
              "text": "A later meeting raised it to five." },
            // A short line is its own quote. Two words of a longer line are not a quote.
            { "evidence": [{ "line": 3, "quote": "Wednesday works" }, { "line": 2, "quote": "Three projects" }],
              "text": "Wednesday is fine." },
            // Words that no line has.
            { "evidence": [{ "line": 1, "quote": "the free tier is ten projects" }],
              "text": "The free tier is ten projects." },
            // The words are in two lines, and the number names none of them.
            { "evidence": [{ "line": 9, "quote": "the free tier" }], "text": "There is a free tier." },
        ]})
        .to_string();
        let reading = read(&answer, &picked()).unwrap();
        let kept: Vec<(&str, Vec<&str>)> = reading
            .statements
            .iter()
            .map(|s| {
                let lines = s.lines.iter().map(|p| p.reference.as_str()).collect();
                (s.text.as_str(), lines)
            })
            .collect();
        // The statements of the older meeting come first.
        assert_eq!(
            kept,
            [
                ("The free tier is three projects.", vec!["s1"]),
                ("Wednesday is fine.", vec!["s7"]),
                ("A later meeting raised it to five.", vec!["t1"]),
            ]
        );
        assert_eq!(
            reading.without_evidence,
            [
                "The free tier is ten projects. [1] \"the free tier is ten projects\"",
                "There is a free tier. [9] \"the free tier\"",
            ]
        );
    }

    #[test]
    fn the_code_names_the_later_meeting_when_the_model_says_that_the_meetings_differ() {
        let statements = json!([
            { "evidence": [{ "line": 5, "quote": "raise the free tier to five" }], "text": "m2: five projects." },
            { "evidence": [{ "line": 1, "quote": "the free tier is three projects" }], "text": "m1: three projects." },
        ]);
        let later = |answer: Value| read(&answer.to_string(), &picked()).unwrap().later;
        assert_eq!(
            later(json!({ "statements": statements, "meetings_differ": true })),
            Some(ChatMeeting {
                meeting_id: MeetingId("m2".into()),
                title: "Title of m2".into(),
                at_ms: 2,
            })
        );
        assert_eq!(
            later(json!({ "statements": statements, "meetings_differ": false })),
            None
        );
        // Statements of one meeting cannot differ between meetings.
        assert_eq!(
            later(json!({ "statements": [statements[1]], "meetings_differ": true })),
            None
        );
        // Only a request with lines of two meetings asks the model for the flag.
        let all = picked();
        let one_meeting: Vec<Picked> = all
            .iter()
            .filter(|p| p.line.meeting_id == all[0].line.meeting_id)
            .cloned()
            .collect();
        assert!(schema(&all)["properties"]["meetings_differ"].is_object());
        assert!(schema(&one_meeting)["properties"]["meetings_differ"].is_null());
        assert!(system(&all).contains("meetings_differ"));
        assert!(!system(&one_meeting).contains("meetings_differ"));
    }

    #[test]
    fn the_day_of_a_meeting_is_in_words() {
        // 3 March 2026, 12:00 UTC. It is the same day in each time zone from UTC-11 to UTC+11.
        assert_eq!(day_in_words(1_772_539_200_000), "Tuesday 3 March 2026");
    }

    #[test]
    fn an_answer_with_no_statement_is_read_as_no_statement() {
        assert_eq!(
            read(r#"{"statements":[]}"#, &picked()).unwrap(),
            Reading::default()
        );
        assert!(read(r#"{"facts":[]}"#, &picked()).is_err());
    }
}
