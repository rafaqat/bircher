//! The fact extraction with the real model, on the labelled meetings in `fixtures/facts`.
//!
//! Needs `scripts/fetch-llama.sh` and the notes model. About 20 minutes:
//! `cargo test --test real_facts -- --ignored --nocapture`. `BIRCHER_FACTS_ONLY=traps,budget` runs only those
//! files and does not check the totals. `BIRCHER_FACTS_SYSTEM_FILE=<path>` uses the text of that file as the
//! system prompt, to try a prompt on the labels before a change to `facts::SYSTEM`.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use bircher_lib::domain::{BlockId, SegmentId};
use bircher_lib::events::{CoreEvent, EventSink};
use bircher_lib::facts::{self, Fact, FactKind, Line, Source};
use bircher_lib::llm::{Completion, Llm, LlmCommand};
use bircher_lib::models::{installed_memory_bytes, models_dir, ModelSpec, ModelStore};
use bircher_lib::templates::TemplateId;

struct NoEvents;

impl EventSink for NoEvents {
    fn emit(&self, _: CoreEvent) {}
}

fn model_file() -> PathBuf {
    ModelStore::new(
        &models_dir().unwrap(),
        ModelSpec::gemma_4_12b(),
        installed_memory_bytes(),
        Arc::new(NoEvents),
    )
    .usable()
    .expect("download the notes model first")
    .files
    .remove(0)
}

/// What a label says about the owner or the due day of an action.
#[derive(Debug, PartialEq)]
enum Expect {
    None,
    Any,
    /// One of these texts.
    Text(Vec<String>),
}

impl Expect {
    fn parse(field: &str) -> Expect {
        match field.split_once('=').unwrap().1 {
            "-" => Expect::None,
            "*" => Expect::Any,
            text => Expect::Text(text.to_lowercase().split('|').map(str::to_string).collect()),
        }
    }

    /// `Err` names the fault.
    fn check(&self, got: &Option<String>) -> Result<(), &'static str> {
        match (self, got.as_deref().map(str::to_lowercase)) {
            (Expect::Any, _) | (Expect::None, None) => Ok(()),
            (Expect::None, Some(_)) => Err("invented"),
            (Expect::Text(_), None) => Err("missing"),
            (Expect::Text(want), Some(got))
                if want
                    .iter()
                    .any(|want| got.contains(want) || want.contains(&got)) =>
            {
                Ok(())
            }
            (Expect::Text(_), Some(_)) => Err("wrong"),
        }
    }
}

struct Gold {
    id: String,
    kinds: Vec<FactKind>,
    optional: bool,
    owner: Expect,
    due: Expect,
    /// Line numbers from 1. A result must cite one of them.
    lines: BTreeSet<usize>,
    /// A word that the text of the result must have, in lower case. It tells two facts of one line apart.
    has: Option<String>,
    what: String,
}

impl Gold {
    /// The result is about the words that this label is about.
    fn touches(&self, fact: &Fact, cited: &BTreeSet<usize>) -> bool {
        let named = self
            .has
            .as_ref()
            .is_none_or(|word| fact.text.to_lowercase().contains(word));
        named && !self.lines.is_disjoint(cited)
    }
}

struct Labelled {
    name: String,
    transcript: Vec<Line>,
    notes: Vec<Line>,
    gold: Vec<Gold>,
}

fn kind(text: &str) -> FactKind {
    serde_json::from_value(serde_json::Value::String(text.into())).unwrap()
}

/// The format is in `fixtures/facts/README.md`.
fn load(path: &Path) -> Labelled {
    let text = std::fs::read_to_string(path).unwrap();
    let (body, labels) = text.split_once("== gold\n").unwrap();
    let (mut transcript, mut notes) = (vec![], vec![]);
    let mut marks: Vec<(String, usize)> = vec![];
    for raw in body.lines().skip(1).filter(|l| !l.trim().is_empty()) {
        let (ids, rest) = match raw.strip_prefix('{') {
            Some(marked) => marked.split_once("} ").unwrap(),
            None => ("", raw),
        };
        let number = if let Some(note) = rest.strip_prefix("note:") {
            notes.push(Line {
                source: Source::Note(BlockId(format!("note_{}", notes.len() + 1))),
                who: String::new(),
                text: note.trim().into(),
            });
            NOTE_NUMBERS + notes.len()
        } else {
            let (who, said) = rest.split_once(": ").unwrap();
            let number = transcript.len() + 1;
            transcript.push(Line {
                source: Source::Segment(SegmentId(format!("line_{number}"))),
                who: who.into(),
                text: said.into(),
            });
            number
        };
        marks.extend(
            ids.split(',')
                .filter(|id| !id.is_empty())
                .map(|id| (id.to_string(), number)),
        );
    }
    let gold = labels
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|label| {
            let (head, what) = label.split_once(" :: ").unwrap();
            let (head, has) = match head.split_once(" has=") {
                Some((head, word)) => (head, Some(word.to_lowercase())),
                None => (head, None),
            };
            let fields: Vec<&str> = head.splitn(4, ' ').collect();
            let lines: BTreeSet<usize> = marks
                .iter()
                .filter(|(id, _)| id == fields[0])
                .map(|(_, n)| *n)
                .collect();
            assert!(
                !lines.is_empty(),
                "{}: no line for {}",
                path.display(),
                fields[0]
            );
            Gold {
                id: fields[0].into(),
                kinds: fields[1]
                    .trim_start_matches('?')
                    .split('|')
                    .map(kind)
                    .collect(),
                optional: fields[1].starts_with('?'),
                owner: Expect::parse(fields[2]),
                due: Expect::parse(fields[3]),
                lines,
                has,
                what: what.into(),
            }
        })
        .collect();
    Labelled {
        name: path.file_stem().unwrap().to_string_lossy().into(),
        transcript,
        notes,
        gold,
    }
}

/// The typed notes of a labelled meeting have the numbers after this one, so that a label can name a note
/// as it names a transcript line.
const NOTE_NUMBERS: usize = 100_000;

fn cited_lines(fact: &Fact) -> BTreeSet<usize> {
    fact.evidence
        .iter()
        .filter_map(|source| match source {
            Source::Segment(id) => id.0.strip_prefix("line_")?.parse().ok(),
            Source::Note(id) => {
                Some(NOTE_NUMBERS + id.0.strip_prefix("note_")?.parse::<usize>().ok()?)
            }
        })
        .collect()
}

#[derive(Default, Debug)]
struct Totals {
    gold: usize,
    matched: usize,
    wrong: usize,
    without_evidence: usize,
    moved_citations: usize,
    /// A result says "decision" for a labelled suggestion or open question.
    suggested_became_agreed: usize,
    owner_invented: usize,
    owner_other_faults: usize,
    due_invented: usize,
    due_other_faults: usize,
}

fn score(meeting: &Labelled, facts: &[Fact], totals: &mut Totals) {
    let mut used: BTreeSet<&str> = BTreeSet::new();
    for fact in facts {
        let cited = cited_lines(fact);
        let touches = |gold: &&Gold| gold.touches(fact, &cited);
        let hit = meeting
            .gold
            .iter()
            .filter(touches)
            .find(|gold| !used.contains(gold.id.as_str()) && gold.kinds.contains(&fact.kind));
        let near = meeting.gold.iter().find(touches);
        let softer = meeting.gold.iter().filter(touches).any(|gold| {
            !gold.kinds.contains(&FactKind::Decision)
                && (gold.kinds.contains(&FactKind::Proposal)
                    || gold.kinds.contains(&FactKind::OpenQuestion))
        });
        if fact.kind == FactKind::Decision && softer && hit.is_none() {
            totals.suggested_became_agreed += 1;
        }
        let mark = match (hit, near) {
            (Some(gold), _) => {
                used.insert(&gold.id);
                let mut faults = vec![];
                if fact.kind == FactKind::Action {
                    match gold.owner.check(&fact.owner) {
                        Ok(()) => {}
                        Err("invented") => {
                            totals.owner_invented += 1;
                            faults.push("owner invented");
                        }
                        Err(_) => {
                            totals.owner_other_faults += 1;
                            faults.push("owner fault");
                        }
                    }
                    match gold.due.check(&fact.due) {
                        Ok(()) => {}
                        Err("invented") => {
                            totals.due_invented += 1;
                            faults.push("due invented");
                        }
                        Err(_) => {
                            totals.due_other_faults += 1;
                            faults.push("due fault");
                        }
                    }
                }
                if gold.optional {
                    format!("optional {} {}", gold.id, faults.join(", "))
                } else {
                    totals.matched += 1;
                    format!("ok {} {}", gold.id, faults.join(", "))
                }
            }
            (None, Some(gold)) if gold.optional => format!("optional {}", gold.id),
            (None, Some(gold)) => {
                totals.wrong += 1;
                format!("WRONG near {} ({:?})", gold.id, gold.kinds)
            }
            (None, None) => {
                totals.wrong += 1;
                "WRONG no label".into()
            }
        };
        println!(
            "  {mark:34} {:?} lines {cited:?} owner {:?} due {:?} :: {}",
            fact.kind, fact.owner, fact.due, fact.text
        );
    }
    for gold in meeting.gold.iter().filter(|g| !g.optional) {
        totals.gold += 1;
        if !used.contains(gold.id.as_str()) {
            println!(
                "  MISSED {} {:?} lines {:?} :: {}",
                gold.id, gold.kinds, gold.lines, gold.what
            );
        }
    }
}

#[test]
#[ignore = "needs the llama.cpp files and the 7.7 GB model, about 20 minutes"]
fn the_real_model_finds_the_labelled_facts_and_each_fact_has_its_evidence() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../fixtures/facts");
    let only = std::env::var("BIRCHER_FACTS_ONLY").ok();
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|e| e == "txt"))
        .filter(|path| {
            let stem = path.file_stem().unwrap().to_string_lossy();
            only.as_ref()
                .is_none_or(|names| names.split(',').any(|n| n == stem))
        })
        .collect();
    files.sort();
    assert!(!files.is_empty());

    let program = Path::new(env!("CARGO_MANIFEST_DIR")).join("binaries/llama/llama-server");
    assert!(program.exists(), "run scripts/fetch-llama.sh first");
    let mut session = Llm::new(LlmCommand::at(program))
        .session(&model_file())
        .unwrap();
    let schema = facts::schema(TemplateId::Meeting.template().sections);
    // To try another prompt without a change to the code.
    let system = match std::env::var_os("BIRCHER_FACTS_SYSTEM_FILE") {
        Some(path) => std::fs::read_to_string(path).unwrap(),
        None => facts::SYSTEM.to_string(),
    };
    let mut totals = Totals::default();
    for file in &files {
        let meeting = load(file);
        let began = Instant::now();
        let (mut requests, mut prompt_tokens, mut answer_tokens) = (0, 0, 0);
        let extraction = facts::extract(&meeting.transcript, &meeting.notes, |_, user| {
            let answer = session.complete(Completion {
                system: &system,
                user,
                schema: &schema,
                max_tokens: facts::MAX_ANSWER_TOKENS,
            })?;
            requests += 1;
            prompt_tokens += answer.prompt_tokens;
            answer_tokens += answer.completion_tokens;
            Ok(answer.text)
        })
        .unwrap();
        println!(
            "\n== {}: {} lines, {} requests, {} + {} tokens, {:.0} s, {} facts, {} without evidence, {} moved",
            meeting.name,
            meeting.transcript.len(),
            requests,
            prompt_tokens,
            answer_tokens,
            began.elapsed().as_secs_f64(),
            extraction.facts.len(),
            extraction.without_evidence.len(),
            extraction.moved_citations
        );
        for removed in &extraction.without_evidence {
            println!("  REMOVED, no quote holds: {removed}");
        }
        if extraction.decisions_made_proposals > 0 {
            println!(
                "  {} decision(s) made proposals by the code",
                extraction.decisions_made_proposals
            );
        }
        // The check of this module: each fact names a line of the meeting.
        for fact in &extraction.facts {
            assert!(!fact.evidence.is_empty(), "{fact:?}");
            if fact.kind != FactKind::Action {
                assert_eq!((&fact.owner, &fact.due), (&None, &None), "{fact:?}");
            }
        }
        totals.without_evidence += extraction.without_evidence.len();
        totals.moved_citations += extraction.moved_citations;
        score(&meeting, &extraction.facts, &mut totals);
    }
    let precision = totals.matched as f64 / (totals.matched + totals.wrong).max(1) as f64;
    let recall = totals.matched as f64 / totals.gold.max(1) as f64;
    println!("\n{totals:#?}\nprecision {precision:.2}, recall {recall:.2}");
    if only.is_some() {
        return;
    }
    assert_eq!(totals.suggested_became_agreed, 0);
    assert_eq!(totals.owner_invented, 0);
    assert!(precision >= 0.85, "precision {precision:.2}");
    assert!(recall >= 0.80, "recall {recall:.2}");
}
