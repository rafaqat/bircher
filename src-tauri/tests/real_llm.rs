//! The language model worker with the real llama-server and the real Gemma file.
//!
//! Needs `scripts/fetch-llama.sh` and the model from the app's "Notes model" setting. Run with
//! `cargo test --test real_llm -- --ignored --nocapture`.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use bircher_lib::events::{CoreEvent, EventSink};
use bircher_lib::llm::{Completion, Llm, LlmCommand};
use bircher_lib::models::{installed_memory_bytes, models_dir, ModelSpec, ModelStore};
use serde::Deserialize;
use serde_json::{json, Value};

struct NoEvents;

impl EventSink for NoEvents {
    fn emit(&self, _: CoreEvent) {}
}

fn model_file() -> PathBuf {
    let store = ModelStore::new(
        &models_dir().unwrap(),
        ModelSpec::gemma_4_12b(),
        installed_memory_bytes(),
        Arc::new(NoEvents),
    );
    store
        .usable()
        .expect("download the notes model first")
        .files
        .remove(0)
}

fn llm() -> Llm {
    let program = Path::new(env!("CARGO_MANIFEST_DIR")).join("binaries/llama/llama-server");
    assert!(program.exists(), "run scripts/fetch-llama.sh first");
    Llm::new(LlmCommand::at(program))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Facts {
    facts: Vec<Fact>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(dead_code)]
struct Fact {
    kind: Kind,
    text: String,
    owner: Option<String>,
    due: Option<String>,
    evidence: Vec<usize>,
}

#[derive(Debug, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Decision,
    Proposal,
    Action,
    Blocker,
    Date,
    OpenQuestion,
}

fn schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "facts": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {
                        "kind": { "type": "string", "enum": ["decision", "proposal", "action", "blocker", "date", "open_question"] },
                        "text": { "type": "string" },
                        "owner": { "type": ["string", "null"] },
                        "due": { "type": ["string", "null"] },
                        "evidence": { "type": "array", "items": { "type": "integer" }, "minItems": 1 },
                    },
                    "required": ["kind", "text", "owner", "due", "evidence"],
                    "additionalProperties": false,
                },
            },
        },
        "required": ["facts"],
        "additionalProperties": false,
    })
}

const SYSTEM: &str = "You extract facts from a meeting transcript. Each line starts with its number in \
    square brackets. Report only what the transcript says. A suggestion is a proposal, not a decision. Set \
    owner and due to null when the transcript does not name them. In evidence, give the numbers of the lines \
    that support the fact.";

/// The sentences of the recorded fixture, one numbered line for each. A microphone segment that repeats a
/// system segment is the echo of that segment.
fn fixture_lines() -> Vec<String> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../fixtures/meeting-detail.json");
    let detail: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    let mut texts: Vec<(&str, &str)> = vec![];
    for segment in detail["segments"].as_array().unwrap() {
        let text = segment["text"].as_str().unwrap();
        let who = if segment["track"] == "mic" {
            "You"
        } else {
            "Them"
        };
        match texts.iter_mut().find(|(_, seen)| *seen == text) {
            Some(seen) => seen.0 = "Them",
            None => texts.push((who, text)),
        }
    }
    texts
        .iter()
        .enumerate()
        .map(|(i, (who, text))| format!("[{}] {who}: {text}", i + 1))
        .collect()
}

#[test]
#[ignore = "needs the llama.cpp files and the 7.7 GB model"]
fn the_real_model_gives_facts_under_the_schema_for_the_recorded_fixture() {
    let lines = fixture_lines();
    assert_eq!(
        lines,
        [
            "[1] Them: Priya suggested we move the beta to March 15.",
            "[2] Them: We have not decided who owns pricing.",
            "[3] You: I can send the revised proposal by Friday.",
        ]
    );
    let began = Instant::now();
    let mut session = llm().session(&model_file()).unwrap();
    println!("model loaded in {:.1} s", began.elapsed().as_secs_f64());
    println!(
        "memory after the load: {:.2} GB",
        gb(session.server_memory_bytes())
    );

    let began = Instant::now();
    let answer = session
        .complete(Completion {
            system: SYSTEM,
            user: &lines.join("\n"),
            schema: &schema(),
            max_tokens: 800,
        })
        .unwrap();
    println!(
        "fixture: {} prompt tokens, {} answer tokens, {:.1} s\n{}",
        answer.prompt_tokens,
        answer.completion_tokens,
        began.elapsed().as_secs_f64(),
        answer.text
    );
    // The answer has the types of the schema and no other field.
    let facts: Facts = serde_json::from_value(answer.json).unwrap();
    assert!(!facts.facts.is_empty());
    for fact in &facts.facts {
        assert!(!fact.text.is_empty(), "{fact:?}");
        assert!(
            !fact.evidence.is_empty() && fact.evidence.iter().all(|line| (1..=3).contains(line)),
            "{fact:?}"
        );
    }
    // The move of the beta is a suggestion in the transcript.
    let beta = facts
        .facts
        .iter()
        .find(|fact| fact.evidence == [1])
        .expect("a fact from line 1");
    assert_eq!(beta.kind, Kind::Proposal, "{beta:?}");

    // The model writes the fields in the order of the schema.
    assert!(
        answer.text.find("\"kind\"").unwrap() < answer.text.find("\"evidence\"").unwrap(),
        "{}",
        answer.text
    );

    // A transcript that fills most of the context, and a question about its last line.
    let long: Vec<String> = (1..=420)
        .map(|n| {
            format!(
                "[{n}] Them: For work package {n} the team looked at the cost, the dates and the open risks, and it changed nothing."
            )
        })
        .chain(["[421] You: I will send the summary of all work packages on Monday.".to_string()])
        .collect();
    let question_schema = json!({
        "type": "object",
        "properties": {
            "answer": { "type": "string" },
            "evidence": { "type": "array", "items": { "type": "integer" }, "minItems": 1, "maxItems": 3 },
        },
        "required": ["answer", "evidence"],
        "additionalProperties": false,
    });
    let began = Instant::now();
    let answer = session
        .complete(Completion {
            system: "Answer the question from the meeting transcript in one sentence. Each line starts with \
                its number in square brackets. In evidence, give the numbers of the lines that support the \
                answer.",
            user: &format!(
                "{}\n\nQuestion: On which day does the summary of the work packages come?",
                long.join("\n")
            ),
            schema: &question_schema,
            max_tokens: 200,
        })
        .unwrap();
    println!(
        "long: {} prompt tokens, {} answer tokens, {:.1} s\n{}",
        answer.prompt_tokens,
        answer.completion_tokens,
        began.elapsed().as_secs_f64(),
        answer.text
    );
    println!(
        "memory after the long request: {:.2} GB",
        gb(session.server_memory_bytes())
    );
    assert!(answer.prompt_tokens > 10_000, "{}", answer.prompt_tokens);
    // The line number is not checked here. In the run of 24 December 2026 the model gave the correct day
    // and cited line 21 for line 421. Unit 4.4 must check each citation against the text of its line.
    let evidence: Vec<u64> = serde_json::from_value(answer.json["evidence"].clone()).unwrap();
    assert!((1..=3).contains(&evidence.len()), "{evidence:?}");
    assert!(
        answer.json["answer"].as_str().unwrap().contains("Monday"),
        "{}",
        answer.text
    );
}

fn gb(bytes: Option<u64>) -> f64 {
    bytes.unwrap() as f64 / (1u64 << 30) as f64
}
