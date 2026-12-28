//! The events the core emits to the UI (docs/architecture.md, "Core API").

use serde::Serialize;

use crate::domain::{
    AppRef, Gap, Job, Levels, LiveScope, MeetingId, MeetingState, ModelStatus, Pause, RevisionId,
    Segment, Sleep, Track, Word,
};
use crate::models::LanguageModelStatus;

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum CoreEvent {
    State(StatePayload),
    Level(LevelPayload),
    Segments(SegmentsPayload),
    Provisional(ProvisionalPayload),
    Gap(GapPayload),
    Warning(WarningPayload),
    Sleep(SleepPayload),
    Scope(ScopePayload),
    LanguageModel(LanguageModelStatus),
    Job(Job),
    Mic(MicPayload),
    Import(ImportPayload),
}

impl CoreEvent {
    pub fn name(&self) -> &'static str {
        match self {
            CoreEvent::State(_) => "capture:state",
            CoreEvent::Level(_) => "capture:level",
            CoreEvent::Segments(_) => "capture:segments",
            CoreEvent::Provisional(_) => "capture:provisional",
            CoreEvent::Gap(_) => "capture:gap",
            CoreEvent::Warning(_) => "capture:warning",
            CoreEvent::Sleep(_) => "capture:sleep",
            CoreEvent::Scope(_) => "capture:scope",
            CoreEvent::LanguageModel(_) => "model:status",
            CoreEvent::Job(_) => "job:state",
            CoreEvent::Mic(_) => "mic:apps",
            CoreEvent::Import(_) => "import:state",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StatePayload {
    pub meeting_id: MeetingId,
    pub state: MeetingState,
    /// Null outside a span.
    pub pause: Option<Pause>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<ModelStatus>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LevelPayload {
    pub meeting_id: MeetingId,
    pub t: f64,
    pub levels: Levels,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SegmentsPayload {
    pub meeting_id: MeetingId,
    pub revision_id: RevisionId,
    pub upserted: Vec<Segment>,
    /// The whole revision's echo map, recomputed because a new system segment can mark an older mic segment.
    pub echoes: crate::echo::Echoes,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProvisionalPayload {
    pub meeting_id: MeetingId,
    pub track: Track,
    pub words: Vec<Word>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GapPayload {
    pub meeting_id: MeetingId,
    pub gap: Gap,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WarningPayload {
    pub meeting_id: MeetingId,
    pub code: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SleepPayload {
    pub meeting_id: MeetingId,
    pub sleep: Sleep,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScopePayload {
    pub meeting_id: MeetingId,
    #[serde(flatten)]
    pub scope: LiveScope,
}

/// The apps that use a microphone now (docs/architecture.md, "Call prompt"). Empty while the watch is off.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MicPayload {
    pub apps: Vec<AppRef>,
}

/// One file of an import of audio files (docs/architecture.md, "Import of audio files").
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportPayload {
    /// The name of the file, without its folder.
    pub file: String,
    /// The place of the file in the import, from 1.
    pub position: usize,
    /// The number of files in the import.
    pub of: usize,
    #[serde(flatten)]
    pub state: ImportState,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(
    tag = "state",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum ImportState {
    /// The core reads the file now.
    Running,
    /// The file is the meeting `meeting_id`, with its transcript.
    Done { meeting_id: MeetingId },
    /// With a `meeting_id`, the audio is in that meeting and only the transcript failed.
    Failed {
        reason: String,
        meeting_id: Option<MeetingId>,
    },
}

pub trait EventSink: Send + Sync {
    fn emit(&self, event: CoreEvent);
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::domain::{ModelState, PauseReason};

    #[test]
    fn the_state_event_has_the_pause_of_a_span_and_null_outside_one() {
        let state = |pause| StatePayload {
            meeting_id: MeetingId("m1".into()),
            state: MeetingState::Recording,
            pause,
            model: Some(ModelStatus {
                state: ModelState::Ready,
                progress: None,
            }),
        };
        assert_eq!(
            serde_json::to_value(state(Some(Pause {
                reason: PauseReason::Private,
                since_s: 41.2
            })))
            .unwrap(),
            json!({
                "meetingId": "m1",
                "state": "recording",
                "pause": {"reason": "private", "sinceS": 41.2},
                "model": {"state": "ready"}
            })
        );
        assert_eq!(
            serde_json::to_value(state(None)).unwrap(),
            json!({"meetingId": "m1", "state": "recording", "pause": null, "model": {"state": "ready"}})
        );
    }

    #[test]
    fn the_sleep_event_has_the_sleep_as_capture_sleeps_stores_it() {
        let event = CoreEvent::Sleep(SleepPayload {
            meeting_id: MeetingId("m1".into()),
            sleep: Sleep {
                at_s: 812.4,
                slept_s: 95.2,
                ended: false,
            },
        });
        assert_eq!(event.name(), "capture:sleep");
        assert_eq!(
            serde_json::to_value(event).unwrap(),
            json!({"meetingId": "m1", "sleep": {"atS": 812.4, "sleptS": 95.2, "ended": false}})
        );
    }
}
