//! Takes the facts of a meeting from its transcript and its typed notes (docs/architecture.md, "Facts").
//!
//! The language model reads numbered lines and names, for each fact, a line and a quote from it. The code
//! keeps a fact only when the quote is in a line. So each fact that leaves this module points at text that
//! holds its evidence.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

pub use crate::domain::Source;
use crate::domain::{NoteBlock, Participant, Segment, Track};
use crate::echo::Echoes;
use crate::error::{Error, Result};

/// Changes with the prompt, the schema, the windows or the checks: a stored answer of another version is
/// not used again.
pub const PROMPT_VERSION: &str = "facts-2";

/// The most transcript lines in one request. With more lines in one request, the model cited a wrong line
/// number (docs/architecture.md, "Language model worker").
const WINDOW_LINES: usize = 120;
/// About 4,000 tokens of transcript in one request.
const WINDOW_CHARS: usize = 14_000;
/// Lines that two windows in sequence share, so a fact at the border has its context in one of them.
const OVERLAP_LINES: usize = 20;
/// A shorter quote is in many lines by accident.
const MIN_QUOTE_WORDS: usize = 3;
/// The most tokens of one answer. A longer answer fails the job. A fact has about 90 tokens, and the labelled
/// meetings, which have many facts, need about 24 tokens for each line: 2,900 for a full window. The limit is
/// two times that. A window of at most 5,000 tokens and this answer fit the context of 16,384 tokens.
pub const MAX_ANSWER_TOKENS: u32 = 6000;

pub const SYSTEM: &str = r#"You read the transcript of a meeting and list the facts that a person writes down after the meeting. Each line starts with its number in square brackets, then the speaker. "You" is the user of the app.

Kinds of fact:
- decision: the meeting agreed on something. A person with the authority said that it is decided, or the others agreed.
- proposal: a person suggested or asked for something, and the meeting did not agree to it.
- action: a task that a person will do after the meeting.
- blocker: something that stops work now.
- date: a day or a deadline that people must know.
- open_question: a question that the meeting did not answer.

Rules:
- Report only what the transcript says. Small talk has no facts. A meeting can have no facts.
- When the meeting changed its mind, report only the final state.
- A question that got its answer in the meeting is not an open question.
- Report each thing one time, with one kind. A request that a person accepts is one action: the owner is the person who accepted, and the due day can come from the request.
- owner: the person who will do an action, with the name from the transcript. null when nobody took the task.
- due: the day or time by which an action must be done, in the words of the transcript. null when the transcript gives none. Do not report the due day of an action as a separate date fact.
- evidence: the line that supports the fact best, and a quote of 4 to 10 words from that line, copied exactly."#;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FactKind {
    Decision,
    Proposal,
    Action,
    Blocker,
    Date,
    OpenQuestion,
    Point,
    Prediction,
    Advice,
    Done,
    Next,
    Update,
    Feedback,
}

impl FactKind {
    pub const ALL: [FactKind; 13] = [
        FactKind::Decision,
        FactKind::Proposal,
        FactKind::Action,
        FactKind::Blocker,
        FactKind::Date,
        FactKind::OpenQuestion,
        FactKind::Point,
        FactKind::Prediction,
        FactKind::Advice,
        FactKind::Done,
        FactKind::Next,
        FactKind::Update,
        FactKind::Feedback,
    ];

    /// The name of the kind in an answer of the model and in the block ids of the note.
    pub fn slug(self) -> &'static str {
        match self {
            FactKind::Decision => "decision",
            FactKind::Proposal => "proposal",
            FactKind::Action => "action",
            FactKind::Blocker => "blocker",
            FactKind::Date => "date",
            FactKind::OpenQuestion => "open_question",
            FactKind::Point => "point",
            FactKind::Prediction => "prediction",
            FactKind::Advice => "advice",
            FactKind::Done => "done",
            FactKind::Next => "next",
            FactKind::Update => "update",
            FactKind::Feedback => "feedback",
        }
    }

    /// The heading of the section of the note that holds the facts of this kind.
    pub fn title(self) -> &'static str {
        match self {
            FactKind::Decision => "Decisions",
            FactKind::Proposal => "Suggested, not agreed",
            FactKind::Action => "Action items",
            FactKind::Blocker => "Blockers",
            FactKind::Date => "Dates",
            FactKind::OpenQuestion => "Open questions",
            FactKind::Point => "Main points",
            FactKind::Prediction => "Predictions",
            FactKind::Advice => "Advice",
            FactKind::Done => "Done",
            FactKind::Next => "Next",
            FactKind::Update => "Updates",
            FactKind::Feedback => "Feedback",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Fact {
    pub kind: FactKind,
    pub text: String,
    /// Only an action has an owner and a due day. `None` when the meeting named none.
    pub owner: Option<String>,
    pub due: Option<String>,
    /// Never empty.
    pub evidence: Vec<Source>,
}

/// One line that the model can cite.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    pub source: Source,
    /// The speaker of a transcript line. Empty for a note.
    pub who: String,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Extraction {
    pub facts: Vec<Fact>,
    /// What the model said for each fact that the code removed, because no quote of the fact is in a line:
    /// the text of the fact, then each quote with its line number.
    pub without_evidence: Vec<String>,
    /// Quotes that were not in the cited line and were in exactly one other line of the request.
    pub moved_citations: usize,
    /// Decisions of the model that the code made proposals: their words only report a suggestion.
    pub decisions_made_proposals: usize,
}

/// The lines of a meeting: its transcript in time order, then the blocks of its typed notes. A microphone
/// segment that repeats the meeting audio is not a line.
pub fn lines(
    segments: &[Segment],
    echoes: &Echoes,
    participants: &[Participant],
    note_blocks: &[NoteBlock],
) -> (Vec<Line>, Vec<Line>) {
    let mut segments: Vec<_> = segments
        .iter()
        .filter(|s| !echoes.contains_key(&s.id) && !s.text.trim().is_empty())
        .collect();
    segments.sort_by(|a, b| a.start_s.total_cmp(&b.start_s));
    let transcript = segments
        .into_iter()
        .map(|segment| {
            let named = participants
                .iter()
                .find(|p| p.track == segment.track && Some(p.speaker) == segment.speaker);
            let who = match (named, segment.track, segment.speaker) {
                (Some(participant), _, _) => participant.name.clone(),
                (None, Track::Mic, _) => "You".into(),
                (None, Track::System, None) => "Them".into(),
                (None, Track::System, Some(slot)) => {
                    format!("Speaker {}", char::from(b'A' + slot % 26))
                }
            };
            Line {
                source: Source::Segment(segment.id.clone()),
                who,
                text: segment.text.trim().into(),
            }
        })
        .collect();
    let notes = note_blocks
        .iter()
        .filter(|block| !block.text.trim().is_empty())
        .map(|block| Line {
            source: Source::Note(block.block_id.clone()),
            who: String::new(),
            text: block.text.trim().into(),
        })
        .collect();
    (transcript, notes)
}

/// The JSON schema of an answer with facts of these kinds. The evidence comes first: the model finds the
/// words, then names the fact. The kinds have the order of `FactKind`, so the schema of a template does not
/// change with the order of its sections.
pub fn schema(kinds: &[FactKind]) -> Value {
    let mut kinds = kinds.to_vec();
    kinds.sort();
    let kinds: Vec<&str> = kinds.into_iter().map(FactKind::slug).collect();
    json!({
        "type": "object",
        "properties": {
            "facts": {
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
                        "kind": {
                            "type": "string",
                            "enum": kinds,
                        },
                        "text": { "type": "string" },
                        "owner": { "type": ["string", "null"] },
                        "due": { "type": ["string", "null"] },
                    },
                    "required": ["evidence", "kind", "text", "owner", "due"],
                    "additionalProperties": false,
                },
            },
        },
        "required": ["facts"],
        "additionalProperties": false,
    })
}

#[derive(Deserialize)]
struct Answer {
    facts: Vec<Claim>,
}

#[derive(Deserialize)]
struct Claim {
    evidence: Vec<Quote>,
    kind: FactKind,
    text: String,
    owner: Option<String>,
    due: Option<String>,
}

#[derive(Deserialize)]
struct Quote {
    line: i64,
    quote: String,
}

/// A dot after one of these is not the end of a sentence.
const ABBREVIATIONS: [&str; 9] = ["mr", "mrs", "ms", "dr", "prof", "vs", "e.g", "i.e", "etc"];

/// The sentences of a text. A sentence ends at `.`, `?` or `!` before a space.
fn sentences(text: &str) -> Vec<&str> {
    let mut out = vec![];
    let mut start = 0;
    let mut chars = text.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        let ends = matches!(c, '.' | '?' | '!')
            && chars.peek().is_none_or(|(_, next)| next.is_whitespace());
        if !ends {
            continue;
        }
        let end = at + c.len_utf8();
        let piece = &text[start..end];
        let last_word = piece[..piece.len() - 1]
            .rsplit(char::is_whitespace)
            .next()
            .unwrap_or_default()
            .to_lowercase();
        // "Dr. Lee" and "J. Smith" go on.
        let short_form = c == '.'
            && (ABBREVIATIONS.contains(&last_word.as_str()) || last_word.chars().count() == 1);
        if short_form || !piece.contains(char::is_alphanumeric) {
            continue;
        }
        out.push(piece.trim());
        start = end;
    }
    let rest = text[start..].trim();
    if rest.contains(char::is_alphanumeric) {
        out.push(rest);
    }
    out
}

/// The ranges of transcript lines for the requests, as `start..end` indexes. Two ranges in sequence share
/// `OVERLAP_LINES` lines.
fn windows(transcript: &[Line]) -> Vec<std::ops::Range<usize>> {
    let mut out = vec![];
    let mut start = 0;
    loop {
        let mut end = start;
        let mut chars = 0;
        while end < transcript.len()
            && end - start < WINDOW_LINES
            && (end == start || chars + transcript[end].text.len() <= WINDOW_CHARS)
        {
            chars += transcript[end].text.len();
            end += 1;
        }
        out.push(start..end);
        if end >= transcript.len() {
            return out;
        }
        // Always at least one new line after the overlap.
        start = end.saturating_sub(OVERLAP_LINES).max(start + 1);
    }
}

/// How many requests `extract` makes for this transcript, when the meeting has text.
pub fn requests(transcript: &[Line]) -> usize {
    windows(transcript).len()
}

/// The text of one request: the lines of a window with numbers from 1, then the notes.
fn request(window: &[Line], notes: &[Line]) -> String {
    let mut text = String::from("Transcript:\n");
    for (i, line) in window.iter().enumerate() {
        text.push_str(&format!("[{}] {}: {}\n", i + 1, line.who, line.text));
    }
    if !notes.is_empty() {
        text.push_str("\nNotes that the user typed in the meeting:\n");
        for (i, note) in notes.iter().enumerate() {
            text.push_str(&format!("[{}] {}\n", window.len() + i + 1, note.text));
        }
    }
    text
}

/// The words of a text in lower case. An apostrophe is not a word break and is not part of the word, so
/// "don't", "don’t" and "dont" are the same word.
pub(crate) fn words(text: &str) -> Vec<String> {
    let apostrophe = |c: char| c == '\'' || c == '’';
    text.split(|c: char| !c.is_alphanumeric() && !apostrophe(c))
        .map(|word| word.replace(apostrophe, "").to_lowercase())
        .filter(|word| !word.is_empty())
        .collect()
}

/// True when the words of the quote are in the line, in sequence. Case and punctuation do not count.
fn holds(line: &[String], quote: &[String]) -> bool {
    quote.len() >= MIN_QUOTE_WORDS && line.windows(quote.len()).any(|part| part == quote)
}

/// A place in the meeting that a fact can cite: a line of the transcript, or a typed note.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Place {
    Line(usize),
    Note(usize),
}

/// Words that say that a person suggested a thing.
const SUGGESTION_WORDS: [&str; 12] = [
    "suggest",
    "suggests",
    "suggested",
    "suggesting",
    "propose",
    "proposes",
    "proposed",
    "proposing",
    "recommend",
    "recommends",
    "recommended",
    "recommending",
];
/// Words that say that the meeting agreed.
const AGREEMENT_WORDS: [&str; 7] = [
    "agree",
    "agreed",
    "decided",
    "approved",
    "confirmed",
    "settled",
    "final",
];
/// Words at the start of a line that accept what the line before said.
const REPLY_WORDS: [&str; 12] = [
    "yes", "yeah", "yep", "okay", "ok", "sure", "fine", "good", "great", "perfect", "deal",
    "sounds",
];

/// True when the words that support a decision say only that a person suggested the thing. The quote is in a
/// sentence with a word of suggestion. Agreement counts when it comes after: in that sentence, in a later
/// sentence of the line, or at the start of one of the next two lines. "Agreed. Priya suggested a move." is
/// a suggestion: the agreement is about the line before.
fn only_suggested(line: &str, next: &[Line], quote: &[String]) -> bool {
    let has = |words: &[String], list: &[&str]| words.iter().any(|w| list.contains(&w.as_str()));
    let sentences: Vec<Vec<String>> = sentences(line).into_iter().map(words).collect();
    // A quote can start in the sentence before.
    let part = quote.len().min(MIN_QUOTE_WORDS);
    let Some(at) = sentences.iter().position(|sentence| {
        has(sentence, &SUGGESTION_WORDS) && quote.windows(part).any(|words| holds(sentence, words))
    }) else {
        return false;
    };
    let agreed_in_line = sentences[at..]
        .iter()
        .enumerate()
        .any(|(offset, sentence)| {
            has(sentence, &AGREEMENT_WORDS)
                || (offset > 0 && has(&sentence[..sentence.len().min(1)], &REPLY_WORDS))
        });
    let reply = |line: &Line| {
        let start = words(&line.text);
        let start = &start[..start.len().min(2)];
        has(start, &AGREEMENT_WORDS) || has(start, &REPLY_WORDS)
    };
    !agreed_in_line && !next.iter().take(2).any(reply)
}

/// Asks the model about each window and keeps the facts that have their evidence. `ask` gets the index of
/// the window and the text of the request, and gives the JSON text of the answer.
pub fn extract(
    transcript: &[Line],
    notes: &[Line],
    mut ask: impl FnMut(usize, &str) -> Result<String>,
) -> Result<Extraction> {
    let mut extraction = Extraction::default();
    if transcript.is_empty() && notes.is_empty() {
        return Ok(extraction);
    }
    // The places of each kept fact, and the window that reported it.
    let mut kept: Vec<(usize, BTreeSet<Place>)> = vec![];
    for (index, range) in windows(transcript).into_iter().enumerate() {
        let window = &transcript[range.clone()];
        let answer = ask(index, &request(window, notes))?;
        let answer: Answer = serde_json::from_str(&answer).map_err(|e| {
            Error::Model(format!(
                "the facts answer does not have the fields of its schema: {e}"
            ))
        })?;
        // Line number 1 is index 0.
        let cited: Vec<(&Line, Place, Vec<String>)> = window
            .iter()
            .zip(range.map(Place::Line))
            .chain(notes.iter().zip((0..).map(Place::Note)))
            .map(|(line, place)| (line, place, words(&line.text)))
            .collect();
        for claim in answer.facts {
            let mut evidence: Vec<Source> = vec![];
            let mut places = BTreeSet::new();
            let mut suggested = vec![];
            for Quote { line, quote } in &claim.evidence {
                let quote = words(quote);
                let at_number = usize::try_from(*line - 1).ok().filter(|at| {
                    cited
                        .get(*at)
                        .is_some_and(|(_, _, text)| holds(text, &quote))
                });
                let found = at_number.or_else(|| {
                    let mut others = (0..cited.len()).filter(|at| holds(&cited[*at].2, &quote));
                    let only = others.next().filter(|_| others.next().is_none());
                    extraction.moved_citations += usize::from(only.is_some());
                    only
                });
                let Some(at) = found else { continue };
                let (line, place, _) = &cited[at];
                // The lines after a transcript line. A typed note has none.
                let next = window.get(at + 1..).unwrap_or_default();
                suggested.push(only_suggested(&line.text, next, &quote));
                places.insert(*place);
                if !evidence.contains(&line.source) {
                    evidence.push(line.source.clone());
                }
            }
            let text = claim.text.trim();
            if evidence.is_empty() || text.is_empty() {
                let quotes: Vec<String> = claim
                    .evidence
                    .iter()
                    .map(|Quote { line, quote }| format!("[{line}] \"{quote}\""))
                    .collect();
                extraction
                    .without_evidence
                    .push(format!("{text} {}", quotes.join(" ")));
                continue;
            }
            // "Suggested" must not become "agreed".
            let kind = if claim.kind == FactKind::Decision && suggested.iter().all(|s| *s) {
                extraction.decisions_made_proposals += 1;
                FactKind::Proposal
            } else {
                claim.kind
            };
            // Two windows share lines, so the later window reports the facts of those lines again.
            let again = kept
                .iter()
                .zip(&extraction.facts)
                .any(|((window, at), fact)| {
                    *window != index && fact.kind == kind && !at.is_disjoint(&places)
                });
            if again {
                continue;
            }
            let named = |value: Option<String>| {
                value
                    .map(|v| v.trim().to_string())
                    .filter(|v| !v.is_empty() && kind == FactKind::Action)
            };
            kept.push((index, places));
            extraction.facts.push(Fact {
                kind,
                text: text.into(),
                owner: named(claim.owner),
                due: named(claim.due),
                evidence,
            });
        }
    }
    Ok(extraction)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{BlockId, SegmentId};

    fn line(n: usize, who: &str, text: &str) -> Line {
        Line {
            source: Source::Segment(SegmentId(format!("seg_{n}"))),
            who: who.into(),
            text: text.into(),
        }
    }

    fn note(id: &str, text: &str) -> Line {
        Line {
            source: Source::Note(BlockId(id.into())),
            who: String::new(),
            text: text.into(),
        }
    }

    fn seg(n: usize) -> Source {
        Source::Segment(SegmentId(format!("seg_{n}")))
    }

    fn meeting() -> Vec<Line> {
        vec![
            line(1, "Priya", "I'd suggest we move the beta to March 15."),
            line(2, "Maya", "The free tier is three projects. That's final."),
            line(3, "You", "I will update the signup page by Monday."),
        ]
    }

    fn answer(facts: Value) -> String {
        json!({ "facts": facts }).to_string()
    }

    #[test]
    fn a_request_numbers_the_lines_from_1_and_the_notes_after_them() {
        let mut requests = vec![];
        extract(
            &meeting(),
            &[note("b1", "Ask Sam about SSO")],
            |index, text| {
                requests.push((index, text.to_string()));
                Ok(answer(json!([])))
            },
        )
        .unwrap();
        assert_eq!(
            requests,
            [(
                0,
                "Transcript:\n\
                 [1] Priya: I'd suggest we move the beta to March 15.\n\
                 [2] Maya: The free tier is three projects. That's final.\n\
                 [3] You: I will update the signup page by Monday.\n\
                 \n\
                 Notes that the user typed in the meeting:\n\
                 [4] Ask Sam about SSO\n"
                    .to_string()
            )]
        );
    }

    #[test]
    fn a_fact_keeps_the_lines_that_hold_its_quotes() {
        let extraction = extract(&meeting(), &[note("b1", "Ask Sam about SSO")], |_, _| {
            Ok(answer(json!([
                { "evidence": [{ "line": 2, "quote": "free tier is three projects" }],
                  "kind": "decision", "text": " The free tier is three projects. ", "owner": "Maya", "due": "today" },
                { "evidence": [{ "line": 3, "quote": "update the signup page" }],
                  "kind": "action", "text": "Update the signup page.", "owner": "You", "due": "Monday" },
                { "evidence": [{ "line": 4, "quote": "ask sam about SSO" }],
                  "kind": "action", "text": "Ask Sam about SSO.", "owner": " ", "due": null },
            ])))
        })
        .unwrap();
        assert_eq!(
            extraction,
            Extraction {
                facts: vec![
                    Fact {
                        kind: FactKind::Decision,
                        text: "The free tier is three projects.".into(),
                        // Only an action has an owner and a due day.
                        owner: None,
                        due: None,
                        evidence: vec![seg(2)],
                    },
                    Fact {
                        kind: FactKind::Action,
                        text: "Update the signup page.".into(),
                        owner: Some("You".into()),
                        due: Some("Monday".into()),
                        evidence: vec![seg(3)],
                    },
                    Fact {
                        kind: FactKind::Action,
                        text: "Ask Sam about SSO.".into(),
                        owner: None,
                        due: None,
                        evidence: vec![Source::Note(BlockId("b1".into()))],
                    },
                ],
                without_evidence: vec![],
                moved_citations: 0,
                decisions_made_proposals: 0,
            }
        );
    }

    #[test]
    fn a_quote_in_another_line_moves_the_citation_and_a_quote_in_no_line_removes_the_fact() {
        let extraction = extract(&meeting(), &[], |_, _| {
            Ok(answer(json!([
                // The quote is in line 1, and the model named line 3.
                { "evidence": [{ "line": 3, "quote": "move the beta to March 15" }],
                  "kind": "proposal", "text": "Move the beta to March 15.", "owner": null, "due": null },
                // No line has these words.
                { "evidence": [{ "line": 2, "quote": "we agreed to hire two engineers" }],
                  "kind": "decision", "text": "Hire two engineers.", "owner": null, "due": null },
                // Two words are in a line by accident. "That’s" is one word.
                { "evidence": [{ "line": 2, "quote": "That’s final" }],
                  "kind": "decision", "text": "It is final.", "owner": null, "due": null },
                // A line number that the request did not have.
                { "evidence": [{ "line": 40, "quote": "no such words here" }, { "line": 0, "quote": "nor these words here" }],
                  "kind": "blocker", "text": "Nothing.", "owner": null, "due": null },
                // One quote of two is real.
                { "evidence": [{ "line": 1, "quote": "a quote that nobody said" }, { "line": 3, "quote": "signup page by Monday" }],
                  "kind": "action", "text": "Update the signup page.", "owner": "You", "due": "Monday" },
            ])))
        })
        .unwrap();
        assert_eq!(
            extraction
                .facts
                .iter()
                .map(|fact| (fact.text.as_str(), fact.evidence.clone()))
                .collect::<Vec<_>>(),
            vec![
                ("Move the beta to March 15.", vec![seg(1)]),
                ("Update the signup page.", vec![seg(3)]),
            ]
        );
        assert_eq!(
            (
                extraction.without_evidence.len(),
                extraction.moved_citations
            ),
            (3, 1)
        );
    }

    #[test]
    fn a_quote_that_two_other_lines_hold_does_not_move() {
        let lines = vec![
            line(1, "A", "We ship the new build on Friday."),
            line(2, "B", "Yes, we ship the new build on Friday."),
            line(3, "A", "Good."),
        ];
        let extraction = extract(&lines, &[], |_, _| {
            Ok(answer(json!([
                { "evidence": [{ "line": 3, "quote": "ship the new build" }],
                  "kind": "decision", "text": "Ship on Friday.", "owner": null, "due": null },
            ])))
        })
        .unwrap();
        assert_eq!(
            (
                extraction.facts.len(),
                extraction.without_evidence.len(),
                extraction.moved_citations
            ),
            (0, 1, 0)
        );
    }

    #[test]
    fn a_text_splits_into_its_sentences() {
        assert_eq!(
            sentences(
                "Agreed. Priya suggested we move the beta. Why not? Dr. Lee and J. Smith said no!"
            ),
            [
                "Agreed.",
                "Priya suggested we move the beta.",
                "Why not?",
                "Dr. Lee and J. Smith said no!"
            ]
        );
        assert_eq!(
            sentences("It costs 4.20 per parcel... or less, e.g. 4.10"),
            ["It costs 4.20 per parcel...", "or less, e.g. 4.10"]
        );
        assert_eq!(sentences(" ... "), Vec::<&str>::new());
    }

    /// The model says "decision" for each of these lines, with the quote "move the beta to March".
    fn kind_after_the_check(lines: &[(&str, &str)]) -> (FactKind, usize) {
        let lines: Vec<Line> = lines
            .iter()
            .enumerate()
            .map(|(i, (who, text))| line(i + 1, who, text))
            .collect();
        let cited = lines
            .iter()
            .position(|l| l.text.contains("move the beta to March"))
            .unwrap();
        let extraction = extract(&lines, &[], |_, _| {
            Ok(answer(json!([
                { "evidence": [{ "line": cited + 1, "quote": "move the beta to March" }],
                  "kind": "decision", "text": "Move the beta.", "owner": null, "due": null },
            ])))
        })
        .unwrap();
        (
            extraction.facts[0].kind,
            extraction.decisions_made_proposals,
        )
    }

    #[test]
    fn a_decision_whose_words_only_report_a_suggestion_becomes_a_proposal() {
        use FactKind::{Decision, Proposal};
        // The agreement is about the line before, and nobody answers the suggestion.
        let suggested = [
            ("You", "I think we should ship the capture work first."),
            ("Them", "Agreed. Priya suggested we move the beta to March."),
            ("You", "Can someone send the plan by Friday?"),
            ("Them", "I can, but we have not decided who owns pricing."),
        ];
        assert_eq!(kind_after_the_check(&suggested), (Proposal, 1));
        assert_eq!(
            kind_after_the_check(&[("Them", "I propose that we move the beta to March.")]),
            (Proposal, 1)
        );

        // Agreement after the suggestion: in the sentence, later in the line, or in a reply.
        let agreed: [&[(&str, &str)]; 6] = [
            &[(
                "Them",
                "Priya suggested we move the beta to March, and we agreed.",
            )],
            &[(
                "Them",
                "Priya suggested we move the beta to March. That is decided.",
            )],
            &[(
                "Them",
                "Priya suggested we move the beta to March. Okay, done.",
            )],
            &[
                ("Them", "Priya suggested we move the beta to March."),
                ("You", "Yes, let's do that."),
            ],
            &[
                ("Them", "Priya suggested we move the beta to March."),
                ("Tom", "Hm."),
                ("You", "Sounds good to me."),
            ],
            // No word of suggestion: the check does not apply.
            &[("Them", "We move the beta to March.")],
        ];
        for lines in agreed {
            assert_eq!(kind_after_the_check(lines), (Decision, 0), "{lines:?}");
        }
        // A reply three lines later is too far.
        let late = [
            ("Them", "Priya suggested we move the beta to March."),
            ("Tom", "Hm."),
            ("Tom", "Other topic."),
            ("You", "Yes."),
        ];
        assert_eq!(kind_after_the_check(&late), (Proposal, 1));
    }

    #[test]
    fn two_facts_of_one_kind_from_one_line_both_stay() {
        let lines = vec![line(
            1,
            "Them",
            "I will send the plan and I will book the room.",
        )];
        let extraction = extract(&lines, &[], |_, _| {
            Ok(answer(json!([
                { "evidence": [{ "line": 1, "quote": "I will send the plan" }],
                  "kind": "action", "text": "Send the plan.", "owner": "Them", "due": null },
                { "evidence": [{ "line": 1, "quote": "I will book the room" }],
                  "kind": "action", "text": "Book the room.", "owner": "Them", "due": null },
            ])))
        })
        .unwrap();
        assert_eq!(
            extraction
                .facts
                .iter()
                .map(|fact| fact.text.as_str())
                .collect::<Vec<_>>(),
            ["Send the plan.", "Book the room."]
        );
    }

    #[test]
    fn a_long_meeting_goes_to_the_model_in_windows_that_share_lines() {
        let lines: Vec<Line> = (1..=300)
            .map(|n| line(n, "A", &format!("Point number {n} of the agenda is done.")))
            .collect();
        let mut firsts = vec![];
        let extraction = extract(&lines, &[], |index, text| {
            let first = text.lines().nth(1).unwrap().to_string();
            let count = text.lines().count() - 1;
            firsts.push((index, first, count));
            // Each window reports one of its last lines. The second window also reports the line that the
            // first window had as its line 110: its own line 10.
            let last = if index == 2 { 100 } else { 110 };
            let mut facts = vec![json!({
                "evidence": [{ "line": last, "quote": "of the agenda is done" }],
                "kind": "decision", "text": format!("window {index}"), "owner": null, "due": null,
            })];
            if index == 1 {
                facts.insert(0, json!({
                    "evidence": [{ "line": 10, "quote": "of the agenda is done" }],
                    "kind": "decision", "text": "the same fact again", "owner": null, "due": null,
                }));
            }
            Ok(answer(json!(facts)))
        })
        .unwrap();
        assert_eq!(
            firsts,
            [
                (
                    0,
                    "[1] A: Point number 1 of the agenda is done.".to_string(),
                    120
                ),
                (
                    1,
                    "[1] A: Point number 101 of the agenda is done.".to_string(),
                    120
                ),
                (
                    2,
                    "[1] A: Point number 201 of the agenda is done.".to_string(),
                    100
                ),
            ]
        );
        assert_eq!(
            extraction
                .facts
                .iter()
                .map(|fact| (fact.text.as_str(), fact.evidence.clone()))
                .collect::<Vec<_>>(),
            vec![
                ("window 0", vec![seg(110)]),
                ("window 1", vec![seg(210)]),
                ("window 2", vec![seg(300)]),
            ]
        );
    }

    #[test]
    fn long_lines_make_a_window_shorter_and_one_line_is_always_a_window() {
        let long = "word ".repeat(1200);
        let lines: Vec<Line> = (1..=5).map(|n| line(n, "A", &long)).collect();
        let ranges = windows(&lines);
        // Two lines of 6,000 characters fit in 14,000. The next window starts one line later.
        assert_eq!(ranges, [0..2, 1..3, 2..4, 3..5]);
        let huge = vec![line(1, "A", &"word ".repeat(10_000))];
        assert_eq!(windows(&huge), vec![0..1]);
    }

    #[test]
    fn a_meeting_with_no_text_asks_nothing_and_a_bad_answer_is_an_error() {
        let extraction = extract(&[], &[], |_, _| panic!("no request")).unwrap();
        assert_eq!(extraction, Extraction::default());
        let error = extract(&meeting(), &[], |_, _| {
            Ok(r#"{"facts":[{"kind":"wish"}]}"#.into())
        })
        .unwrap_err()
        .to_string();
        assert!(
            error.starts_with(
                "language model: the facts answer does not have the fields of its schema: "
            ),
            "{error}"
        );
        let error = extract(&meeting(), &[], |_, _| {
            Err(Error::Model("the model program stopped".into()))
        })
        .unwrap_err()
        .to_string();
        assert_eq!(error, "language model: the model program stopped");
    }
}
