//! The templates of the enhanced note (docs/architecture.md, "Note templates").
//!
//! A template says what the language model looks for in a meeting and which sections the note has. Each
//! meeting has one template. The model, the request and the evidence check are the same for each template
//! (`facts.rs`): only the system prompt and the kinds of fact change.

use serde::{Deserialize, Serialize};

use crate::facts::{self, FactKind};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TemplateId {
    #[default]
    Meeting,
    Talk,
    Standup,
    OneToOne,
}

pub struct Template {
    pub id: TemplateId,
    pub name: &'static str,
    /// What the note holds, in words for the window.
    pub about: &'static str,
    /// Changes with the system prompt or the sections: a stored answer of another version is not used again.
    pub prompt_version: &'static str,
    pub system: &'static str,
    /// The kinds of fact that the model can give, in the order of their sections in the note.
    pub sections: &'static [FactKind],
    /// The text of a note with no fact.
    pub nothing: &'static str,
}

impl Template {
    /// The sections of the note. The code makes a decision that people only suggested a proposal
    /// (`facts::extract`). So a template with decisions and without proposals gets the section for proposals
    /// after its decisions, and no such line is lost.
    pub fn note_sections(&self) -> Vec<FactKind> {
        let mut sections = self.sections.to_vec();
        if !sections.contains(&FactKind::Proposal) {
            if let Some(at) = sections.iter().position(|k| *k == FactKind::Decision) {
                sections.insert(at + 1, FactKind::Proposal);
            }
        }
        sections
    }
}

/// A template as the window shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NoteTemplate {
    pub id: TemplateId,
    pub name: &'static str,
    pub about: &'static str,
}

const TALK_SYSTEM: &str = r#"You read the transcript of a talk, an interview, a podcast or a video and list what a listener writes down after it. Each line starts with its number in square brackets, then the speaker. "You" is the user of the app.

Kinds of fact:
- point: a main statement of a speaker. A claim, a finding or an explanation that the talk is about.
- prediction: what a speaker expects to happen in the future.
- advice: what a speaker tells the listeners to do or not to do.
- open_question: a question that the talk asked and did not answer.

Rules:
- Report only what the transcript says. Greetings, jokes and small talk have no facts. A talk can have no facts.
- Report the most important facts, not each sentence: at most 12 for these lines.
- Report each thing one time, with one kind. A statement about the future is a prediction, not a point.
- Write each fact as one full sentence that a person understands without the transcript.
- A question that got its answer in the talk is not an open question.
- owner: always null.
- due: always null.
- evidence: the line that supports the fact best, and a quote of 4 to 10 words from that line, copied exactly."#;

const STANDUP_SYSTEM: &str = r#"You read the transcript of a stand-up meeting. Each person says what they finished, what they do next and what stops them. You list what the team writes down after it. Each line starts with its number in square brackets, then the speaker. "You" is the user of the app.

Kinds of fact:
- done: work that a person finished since the last stand-up.
- next: work that a person will do next.
- blocker: something that stops the work of a person now.
- decision: the meeting agreed on something.
- open_question: a question that the meeting did not answer.

Rules:
- Report only what the transcript says. Small talk has no facts. A meeting can have no facts.
- Start each done, next and blocker fact with the name of the person, as the transcript gives it. For the speaker "You", write "You".
- When the meeting changed its mind, report only the final state.
- A question that got its answer in the meeting is not an open question.
- Report each thing one time, with one kind. Work that a person continues is next, not done.
- owner: always null.
- due: always null.
- evidence: the line that supports the fact best, and a quote of 4 to 10 words from that line, copied exactly."#;

const ONE_TO_ONE_SYSTEM: &str = r#"You read the transcript of a one-to-one meeting between two people, for example a manager and a person of the team. You list what the two write down after it. Each line starts with its number in square brackets, then the speaker. "You" is the user of the app.

Kinds of fact:
- update: news about the work or about a person. Progress, a result, a problem or a change.
- feedback: praise, criticism or advice that one person gives to the other about their work.
- decision: the two agreed on something.
- action: a task that a person will do after the meeting.
- open_question: a question that the meeting did not answer.

Rules:
- Report only what the transcript says. Small talk has no facts. A meeting can have no facts.
- When the meeting changed its mind, report only the final state.
- A question that got its answer in the meeting is not an open question.
- Report each thing one time, with one kind. A request that a person accepts is one action: the owner is the person who accepted, and the due day can come from the request.
- In an update and in feedback, name the person that it is about.
- owner: the person who will do an action, with the name from the transcript. null when nobody took the task, and null for the other kinds.
- due: the day or time by which an action must be done, in the words of the transcript. null when the transcript gives none, and null for the other kinds.
- evidence: the line that supports the fact best, and a quote of 4 to 10 words from that line, copied exactly."#;

static TEMPLATES: [Template; 4] = [
    Template {
        id: TemplateId::Meeting,
        name: "Meeting",
        about: "decisions, action items, open questions, blockers, suggestions and dates",
        prompt_version: facts::PROMPT_VERSION,
        system: facts::SYSTEM,
        sections: &[
            FactKind::Decision,
            FactKind::Action,
            FactKind::OpenQuestion,
            FactKind::Blocker,
            FactKind::Proposal,
            FactKind::Date,
        ],
        nothing: "The model found no decision, action, question, blocker, suggestion or date in this meeting.",
    },
    Template {
        id: TemplateId::Talk,
        name: "Talk or video",
        about: "main points, predictions, advice and open questions",
        prompt_version: "facts-2+talk-1",
        system: TALK_SYSTEM,
        sections: &[
            FactKind::Point,
            FactKind::Prediction,
            FactKind::Advice,
            FactKind::OpenQuestion,
        ],
        nothing: "The model found no main point, prediction, advice or open question in this recording.",
    },
    Template {
        id: TemplateId::Standup,
        name: "Stand-up",
        about: "what each person finished, what they do next, blockers, decisions and open questions",
        prompt_version: "facts-2+standup-1",
        system: STANDUP_SYSTEM,
        sections: &[
            FactKind::Done,
            FactKind::Next,
            FactKind::Blocker,
            FactKind::Decision,
            FactKind::OpenQuestion,
        ],
        nothing: "The model found no finished work, next work, blocker, decision or question in this meeting.",
    },
    Template {
        id: TemplateId::OneToOne,
        name: "One-to-one",
        about: "updates, feedback, decisions, action items and open questions",
        prompt_version: "facts-2+one-to-one-1",
        system: ONE_TO_ONE_SYSTEM,
        sections: &[
            FactKind::Update,
            FactKind::Feedback,
            FactKind::Decision,
            FactKind::Action,
            FactKind::OpenQuestion,
        ],
        nothing: "The model found no update, feedback, decision, action or question in this meeting.",
    },
];

impl TemplateId {
    /// The id as the database and the window have it.
    pub fn as_str(self) -> &'static str {
        match self {
            TemplateId::Meeting => "meeting",
            TemplateId::Talk => "talk",
            TemplateId::Standup => "standup",
            TemplateId::OneToOne => "one_to_one",
        }
    }

    pub fn parse(s: &str) -> Option<TemplateId> {
        TEMPLATES
            .iter()
            .map(|template| template.id)
            .find(|id| id.as_str() == s)
    }

    pub fn template(self) -> &'static Template {
        TEMPLATES
            .iter()
            .find(|template| template.id == self)
            .expect("each template id has its row")
    }
}

/// The templates in the order of the list in the window.
pub fn all() -> Vec<NoteTemplate> {
    TEMPLATES
        .iter()
        .map(|template| NoteTemplate {
            id: template.id,
            name: template.name,
            about: template.about,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The code checks each quote against its line (`facts::extract`), so each prompt must ask for one.
    const EVIDENCE_RULE: &str = "- evidence: the line that supports the fact best, and a quote of 4 to 10 words from that line, copied exactly.";

    #[test]
    fn each_template_id_has_one_row_and_the_same_text_as_its_json() {
        for id in [
            TemplateId::Meeting,
            TemplateId::Talk,
            TemplateId::Standup,
            TemplateId::OneToOne,
        ] {
            assert_eq!(TEMPLATES.iter().filter(|t| t.id == id).count(), 1);
            assert_eq!(id.template().id, id);
            assert_eq!(serde_json::to_value(id).unwrap(), id.as_str());
            assert_eq!(TemplateId::parse(id.as_str()), Some(id));
        }
        assert_eq!(TemplateId::parse("sales"), None);
        assert_eq!(TemplateId::default(), TemplateId::Meeting);
    }

    #[test]
    fn the_prompt_of_a_template_defines_each_kind_of_its_sections_and_no_other_kind() {
        for template in &TEMPLATES {
            for kind in FactKind::ALL {
                let defined = template.system.contains(&format!("\n- {}: ", kind.slug()));
                assert_eq!(
                    defined,
                    template.sections.contains(&kind),
                    "{} and the kind {}",
                    template.name,
                    kind.slug()
                );
            }
            assert!(
                template.system.ends_with(EVIDENCE_RULE),
                "{}",
                template.name
            );
        }
    }

    #[test]
    fn two_templates_with_another_prompt_have_another_prompt_version() {
        for (i, a) in TEMPLATES.iter().enumerate() {
            for b in &TEMPLATES[i + 1..] {
                assert_ne!(a.prompt_version, b.prompt_version);
                assert_ne!(a.system, b.system);
            }
        }
    }

    #[test]
    fn the_meeting_template_keeps_the_prompt_and_the_schema_of_the_labelled_meetings() {
        let meeting = TemplateId::Meeting.template();
        assert_eq!(meeting.prompt_version, "facts-2");
        assert_eq!(
            facts::schema(meeting.sections)["properties"]["facts"]["items"]["properties"]["kind"]
                ["enum"],
            serde_json::json!([
                "decision",
                "proposal",
                "action",
                "blocker",
                "date",
                "open_question"
            ])
        );
    }

    #[test]
    fn the_window_gets_the_templates_with_the_meeting_first() {
        let list = serde_json::to_value(all()).unwrap();
        assert_eq!(
            list[0],
            serde_json::json!({
                "id": "meeting",
                "name": "Meeting",
                "about": "decisions, action items, open questions, blockers, suggestions and dates",
            })
        );
        assert_eq!(list[1]["id"], "talk");
        assert_eq!(list.as_array().unwrap().len(), 4);
    }
}
