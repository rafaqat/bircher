//! Writes the enhanced note of a meeting (docs/architecture.md, "Enhanced note").
//!
//! The job takes the facts of the meeting with the language model (`facts.rs`) and puts them in a note with
//! one section for each kind of fact. Each fact is one block, and its sources are the lines that hold its
//! evidence. The template of the meeting gives the prompt and the sections (`templates.rs`).

use std::sync::{Arc, Mutex};

use serde_json::{json, Value};

use crate::domain::*;
use crate::echo;
use crate::error::{Error, Result};
use crate::facts::{self, Fact, FactKind};
use crate::jobs::{JobHandler, Steps};
use crate::llm::{Completion, Llm, LlmSession};
use crate::lock;
use crate::models::ModelStore;
use crate::now_ms;
use crate::store::{GeneratedTarget, Store, StoredSource};
use crate::templates::Template;

#[derive(Debug, Clone, PartialEq)]
pub struct GeneratedNote {
    pub doc_json: Value,
    pub blocks: Vec<NoteBlock>,
    /// Each block of a fact has one source or more. A heading has none.
    pub sources: Vec<(BlockId, Source)>,
}

/// The text of a fact in the note. An action names its owner, or says that it has none.
fn fact_text(fact: &Fact) -> String {
    if fact.kind != FactKind::Action {
        return fact.text.clone();
    }
    let owner = fact.owner.as_deref().unwrap_or("no owner");
    match &fact.due {
        Some(due) => format!("{} ({owner}, due {due})", fact.text),
        None => format!("{} ({owner})", fact.text),
    }
}

/// The note for the facts: a heading and a list for each section of the template that has a fact
/// (`Template::note_sections`).
pub fn render(facts: &[Fact], template: &Template) -> GeneratedNote {
    let mut content = vec![];
    let mut blocks = vec![];
    let mut sources = vec![];
    let mut block = |id: String, text: &str| {
        blocks.push(NoteBlock {
            block_id: BlockId(id),
            typed_at_s: None,
            text: text.into(),
        });
    };
    for kind in template.note_sections() {
        let (slug, title) = (kind.slug(), kind.title());
        let of_kind: Vec<(usize, &Fact)> = facts
            .iter()
            .enumerate()
            .filter(|(_, fact)| fact.kind == kind)
            .collect();
        if of_kind.is_empty() {
            continue;
        }
        let heading = format!("e_h_{slug}");
        content.push(json!({
            "type": "heading",
            "attrs": { "blockId": heading, "level": 2, "typedAt": null },
            "content": [{ "type": "text", "text": title }],
        }));
        block(heading, title);
        let mut items = vec![];
        for (index, fact) in of_kind {
            let id = format!("e_{}", index + 1);
            let text = fact_text(fact);
            items.push(json!({
                "type": "listItem",
                "attrs": { "blockId": id, "typedAt": null },
                "content": [{ "type": "paragraph", "content": [{ "type": "text", "text": text }] }],
            }));
            block(id.clone(), &text);
            for source in &fact.evidence {
                sources.push((BlockId(id.clone()), source.clone()));
            }
        }
        content.push(json!({ "type": "bulletList", "content": items }));
    }
    if content.is_empty() {
        content.push(json!({
            "type": "paragraph",
            "attrs": { "blockId": "e_none", "typedAt": null },
            "content": [{ "type": "text", "text": template.nothing }],
        }));
        block("e_none".into(), template.nothing);
    }
    GeneratedNote {
        doc_json: json!({ "type": "doc", "content": content }),
        blocks,
        sources,
    }
}

/// What the model reads for one meeting.
pub struct Reading {
    pub transcript: Vec<facts::Line>,
    pub notes: Vec<facts::Line>,
    /// The revision of the typed notes that `notes` comes from.
    pub note_revision: Option<NoteRevisionId>,
}

/// The lines of a meeting, or the reason why it cannot get an enhanced note now.
pub fn reading(store: &Store, id: &MeetingId) -> Result<Reading> {
    if store.meeting(id)?.state == MeetingState::Recording {
        return Err(Error::Invalid(
            "the meeting records. Stop the recording first.".into(),
        ));
    }
    let (segments, participants) = match store.latest_revision(id)? {
        Some(revision) => (
            store.segments(revision.id)?,
            store.participants(revision.id)?,
        ),
        None => (vec![], vec![]),
    };
    let typed = store.latest_notes(id)?.map(|(revision, _)| revision);
    let blocks = typed.as_ref().map_or(&[][..], |r| &r.blocks);
    let (transcript, notes) = facts::lines(
        &segments,
        &echo::find_echoes(&segments),
        &participants,
        blocks,
    );
    if transcript.is_empty() && notes.is_empty() {
        return Err(Error::Invalid(
            "the meeting has no transcript and no notes".into(),
        ));
    }
    Ok(Reading {
        transcript,
        notes,
        note_revision: typed.map(|r| r.id),
    })
}

/// The work of the job kind `enhance`.
pub struct Enhancer {
    pub store: Arc<Mutex<Store>>,
    pub llm: Llm,
    pub models: Arc<ModelStore>,
}

impl JobHandler for Enhancer {
    fn run(&self, job: &Job, steps: &Steps<'_>) -> Result<()> {
        let (reading, template) = {
            let store = lock(&self.store);
            (
                reading(&store, &job.meeting_id)?,
                store.template(&job.meeting_id)?.template(),
            )
        };
        let model = self.models.usable().ok_or_else(|| {
            Error::Model(
                "the notes model is not on this Mac. Download it in \"Notes model\".".into(),
            )
        })?;
        let spec = self.models.spec();
        let provenance = Provenance {
            model_id: spec.id.clone(),
            model_revision: model.revision.clone(),
            quantisation: spec.quantisation.clone(),
            prompt_version: template.prompt_version.into(),
        };
        let schema = facts::schema(template.sections);
        // The server starts for the first request that has no stored answer. A job that only reads stored
        // answers does not load the model.
        let mut session: Option<LlmSession> = None;
        // One part for each request. A part of a second attempt that has its answer counts at once.
        let parts = facts::requests(&reading.transcript) as u32;
        steps.progress(JobProgress { done: 0, of: parts })?;
        let extraction = facts::extract(&reading.transcript, &reading.notes, |index, user| {
            let answer = steps.run(&format!("facts-{index}"), &provenance, user, || {
                let running = match &mut session {
                    Some(running) => running,
                    None => {
                        steps.model_may_start()?;
                        session.insert(self.llm.session(&model.files[0])?)
                    }
                };
                let call = steps.model_call(running.stopper())?;
                let answer = running.complete(Completion {
                    system: template.system,
                    user,
                    schema: &schema,
                    max_tokens: facts::MAX_ANSWER_TOKENS,
                });
                let stopped = call.stopped();
                drop(call);
                if stopped {
                    // A recording ended the server. A failure of the request says only that.
                    session = None;
                }
                match answer {
                    Ok(answer) => Ok(answer.text),
                    Err(_) if stopped => Err(Error::Interrupted),
                    Err(e) => Err(e),
                }
            })?;
            steps.progress(JobProgress {
                done: index as u32 + 1,
                of: parts,
            })?;
            Ok(answer)
        })?;
        drop(session);
        log::info!(
            "job {}: {} facts, {} without evidence, {} moved citations",
            job.id,
            extraction.facts.len(),
            extraction.without_evidence.len(),
            extraction.moved_citations
        );
        let note = render(&extraction.facts, template);
        let sources: Vec<(BlockId, StoredSource)> = note
            .sources
            .into_iter()
            .filter_map(|(block, source)| {
                let stored = match source {
                    Source::Segment(id) => StoredSource::Segment(id),
                    Source::Note(from) => StoredSource::Note {
                        revision: reading.note_revision?,
                        block: from,
                    },
                };
                Some((block, stored))
            })
            .collect();
        lock(&self.store).save_generated_note(
            &job.meeting_id,
            GeneratedTarget::Job(job.id, template.id),
            &note.doc_json,
            &note.blocks,
            &sources,
            now_ms(),
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::templates::TemplateId;

    fn fact(
        kind: FactKind,
        text: &str,
        owner: Option<&str>,
        due: Option<&str>,
        segment: &str,
    ) -> Fact {
        Fact {
            kind,
            text: text.into(),
            owner: owner.map(Into::into),
            due: due.map(Into::into),
            evidence: vec![Source::Segment(SegmentId(segment.into()))],
        }
    }

    #[test]
    fn the_note_has_a_section_for_each_kind_with_a_fact_and_each_fact_keeps_its_sources() {
        let mut signup = fact(
            FactKind::Action,
            "Update the signup page.",
            Some("You"),
            Some("Monday"),
            "s3",
        );
        signup.evidence.push(Source::Note(BlockId("b1".into())));
        let facts = [
            fact(
                FactKind::Proposal,
                "Move the beta to March 15.",
                None,
                None,
                "s1",
            ),
            signup,
            fact(
                FactKind::Decision,
                "The free tier is three projects.",
                None,
                None,
                "s2",
            ),
            fact(
                FactKind::Action,
                "Update the onboarding docs.",
                None,
                None,
                "s4",
            ),
            fact(
                FactKind::Action,
                "Send the QA numbers.",
                Some("Priya"),
                None,
                "s5",
            ),
        ];
        let note = render(&facts, TemplateId::Meeting.template());
        assert_eq!(
            note.blocks
                .iter()
                .map(|b| (b.block_id.0.as_str(), b.text.as_str()))
                .collect::<Vec<_>>(),
            [
                ("e_h_decision", "Decisions"),
                ("e_3", "The free tier is three projects."),
                ("e_h_action", "Action items"),
                ("e_2", "Update the signup page. (You, due Monday)"),
                ("e_4", "Update the onboarding docs. (no owner)"),
                ("e_5", "Send the QA numbers. (Priya)"),
                ("e_h_proposal", "Suggested, not agreed"),
                ("e_1", "Move the beta to March 15."),
            ]
        );
        assert_eq!(
            note.sources,
            [
                (
                    BlockId("e_3".into()),
                    Source::Segment(SegmentId("s2".into()))
                ),
                (
                    BlockId("e_2".into()),
                    Source::Segment(SegmentId("s3".into()))
                ),
                (BlockId("e_2".into()), Source::Note(BlockId("b1".into()))),
                (
                    BlockId("e_4".into()),
                    Source::Segment(SegmentId("s4".into()))
                ),
                (
                    BlockId("e_5".into()),
                    Source::Segment(SegmentId("s5".into()))
                ),
                (
                    BlockId("e_1".into()),
                    Source::Segment(SegmentId("s1".into()))
                ),
            ]
        );
        assert_eq!(
            note.doc_json["content"][0],
            json!({
                "type": "heading",
                "attrs": { "blockId": "e_h_decision", "level": 2, "typedAt": null },
                "content": [{ "type": "text", "text": "Decisions" }],
            })
        );
        assert_eq!(
            note.doc_json["content"][1],
            json!({
                "type": "bulletList",
                "content": [{
                    "type": "listItem",
                    "attrs": { "blockId": "e_3", "typedAt": null },
                    "content": [{
                        "type": "paragraph",
                        "content": [{ "type": "text", "text": "The free tier is three projects." }],
                    }],
                }],
            })
        );
    }

    #[test]
    fn a_meeting_with_no_fact_gets_a_note_that_says_so() {
        let note = render(&[], TemplateId::Meeting.template());
        assert_eq!(
            note.blocks,
            [NoteBlock {
                block_id: BlockId("e_none".into()),
                typed_at_s: None,
                text: "The model found no decision, action, question, blocker, suggestion or date in this meeting."
                    .into(),
            }]
        );
        assert_eq!(note.sources, []);
    }

    #[test]
    fn a_note_has_the_sections_of_its_template_in_the_order_of_the_template() {
        let facts = [
            fact(
                FactKind::OpenQuestion,
                "Who pays for the ports?",
                None,
                None,
                "s1",
            ),
            fact(
                FactKind::Prediction,
                "The conflict gets worse next year.",
                None,
                None,
                "s2",
            ),
            fact(
                FactKind::Point,
                "Sanctions alone do not end the conflict.",
                None,
                None,
                "s3",
            ),
            // The talk template has no section for a decision.
            fact(
                FactKind::Decision,
                "The show moves to Friday.",
                None,
                None,
                "s4",
            ),
        ];
        let note = render(&facts, TemplateId::Talk.template());
        assert_eq!(
            note.blocks
                .iter()
                .map(|b| (b.block_id.0.as_str(), b.text.as_str()))
                .collect::<Vec<_>>(),
            [
                ("e_h_point", "Main points"),
                ("e_3", "Sanctions alone do not end the conflict."),
                ("e_h_prediction", "Predictions"),
                ("e_2", "The conflict gets worse next year."),
                ("e_h_open_question", "Open questions"),
                ("e_1", "Who pays for the ports?"),
            ]
        );
        assert_eq!(
            render(&[], TemplateId::Talk.template()).blocks[0].text,
            "The model found no main point, prediction, advice or open question in this recording."
        );
    }

    #[test]
    fn a_decision_that_became_a_proposal_stays_in_a_note_whose_template_has_decisions() {
        let facts = [
            fact(
                FactKind::Next,
                "Lena renews the certificate.",
                None,
                None,
                "s1",
            ),
            // `facts::extract` made this decision a proposal: the line only suggests it.
            fact(
                FactKind::Proposal,
                "Move the beta to March 15.",
                None,
                None,
                "s2",
            ),
            fact(FactKind::Decision, "No rollback.", None, None, "s3"),
            fact(
                FactKind::OpenQuestion,
                "Who owns pricing?",
                None,
                None,
                "s4",
            ),
        ];
        let headings = |template: TemplateId| -> Vec<String> {
            render(&facts, template.template())
                .blocks
                .into_iter()
                .filter(|b| b.block_id.0.starts_with("e_h_"))
                .map(|b| b.text)
                .collect()
        };
        assert_eq!(
            headings(TemplateId::Standup),
            [
                "Next",
                "Decisions",
                "Suggested, not agreed",
                "Open questions"
            ]
        );
        // The meeting template has its own place for proposals.
        assert_eq!(
            headings(TemplateId::Meeting),
            ["Decisions", "Open questions", "Suggested, not agreed"]
        );
        // A template without decisions gets no proposal from the code.
        assert_eq!(headings(TemplateId::Talk), ["Open questions"]);
    }
}
