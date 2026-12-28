//! The note of one template with the real model, to read it before a change to a prompt in `templates.rs`.
//!
//! Needs `scripts/fetch-llama.sh` and the notes model. One to three minutes for a short meeting:
//! `BIRCHER_TEMPLATE=standup BIRCHER_TEMPLATE_FILE=fixtures/facts/standup.txt cargo test --test real_templates -- --ignored --nocapture`.
//! The file has the format of `fixtures/facts/README.md`. The test reads its lines and not its labels, which
//! are for the template "meeting". It prints the note and asserts only that each fact has a kind of the
//! template.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use bircher_lib::domain::SegmentId;
use bircher_lib::enhance;
use bircher_lib::events::{CoreEvent, EventSink};
use bircher_lib::facts::{self, Line, Source};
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

/// The transcript lines of a labelled meeting file, or of a file with one `Speaker: text` line for each turn.
fn lines(path: &Path) -> Vec<Line> {
    let text = std::fs::read_to_string(path).unwrap();
    let body = text.split("== gold\n").next().unwrap();
    body.lines()
        .filter(|line| !line.trim().is_empty() && !line.starts_with('#'))
        .filter_map(|raw| {
            let rest = match raw.strip_prefix('{') {
                Some(marked) => marked.split_once("} ").unwrap().1,
                None => raw,
            };
            if rest.starts_with("note:") {
                return None;
            }
            rest.split_once(": ")
        })
        .enumerate()
        .map(|(index, (who, said))| Line {
            source: Source::Segment(SegmentId(format!("line_{}", index + 1))),
            who: who.into(),
            text: said.into(),
        })
        .collect()
}

#[test]
#[ignore = "needs the llama.cpp files, the 7.7 GB model, BIRCHER_TEMPLATE and BIRCHER_TEMPLATE_FILE"]
fn the_real_model_writes_the_note_of_a_template() {
    let id = std::env::var("BIRCHER_TEMPLATE").expect("set BIRCHER_TEMPLATE to a template id");
    let template = TemplateId::parse(&id)
        .unwrap_or_else(|| panic!("no template {id}"))
        .template();
    let file = PathBuf::from(
        std::env::var_os("BIRCHER_TEMPLATE_FILE").expect("set BIRCHER_TEMPLATE_FILE"),
    );
    let file = if file.is_absolute() {
        file
    } else {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join(file)
    };
    let transcript = lines(&file);
    assert!(!transcript.is_empty(), "{} has no lines", file.display());

    let program = Path::new(env!("CARGO_MANIFEST_DIR")).join("binaries/llama/llama-server");
    assert!(program.exists(), "run scripts/fetch-llama.sh first");
    let mut session = Llm::new(LlmCommand::at(program))
        .session(&model_file())
        .unwrap();
    let schema = facts::schema(template.sections);
    let start = Instant::now();
    let extraction = facts::extract(&transcript, &[], |_, user| {
        Ok(session
            .complete(Completion {
                system: template.system,
                user,
                schema: &schema,
                max_tokens: facts::MAX_ANSWER_TOKENS,
            })?
            .text)
    })
    .unwrap();
    println!(
        "{} with the template {}: {} lines, {} facts, {} without evidence, {:.0} s",
        file.display(),
        template.name,
        transcript.len(),
        extraction.facts.len(),
        extraction.without_evidence.len(),
        start.elapsed().as_secs_f64()
    );
    let number = |source: &Source| match source {
        Source::Segment(id) => id.0.trim_start_matches("line_").to_string(),
        Source::Note(id) => id.0.clone(),
    };
    let note = enhance::render(&extraction.facts, template);
    for block in &note.blocks {
        let cited: Vec<String> = note
            .sources
            .iter()
            .filter(|(id, _)| *id == block.block_id)
            .map(|(_, source)| number(source))
            .collect();
        if cited.is_empty() {
            println!("\n{}", block.text);
        } else {
            println!("  - {} [lines {}]", block.text, cited.join(", "));
        }
    }
    for dropped in &extraction.without_evidence {
        println!("  NO EVIDENCE: {dropped}");
    }
    for fact in &extraction.facts {
        assert!(
            template.sections.contains(&fact.kind),
            "{:?} is not a kind of the template {}",
            fact.kind,
            template.name
        );
    }
}
