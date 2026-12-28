use std::fmt;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Track {
    Mic,
    System,
}

impl Track {
    pub const ALL: [Track; 2] = [Track::Mic, Track::System];

    pub fn as_str(self) -> &'static str {
        match self {
            Track::Mic => "mic",
            Track::System => "system",
        }
    }

    pub fn parse(s: &str) -> Option<Track> {
        Track::ALL.into_iter().find(|t| t.as_str() == s)
    }
}

/// One recognised word, in the capture protocol's shape. Times are seconds since the session origin.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Word {
    pub w: String,
    pub s: f64,
    pub e: f64,
    pub c: f64,
}

/// One stretch of speech of one speaker on a track, in the capture protocol's shape. `speaker` is the output
/// slot of the speaker model. It names one voice for one recording.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SpeakerSpan {
    pub speaker: u8,
    pub start: f64,
    pub end: f64,
}

macro_rules! text_id {
    ($name:ident) => {
        #[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(pub String);

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }
    };
}

text_id!(MeetingId);
text_id!(SegmentId);
text_id!(BlockId);

impl MeetingId {
    pub fn generate() -> Self {
        MeetingId(ulid::Ulid::new().to_string())
    }
}

/// The identifier of a folder of meetings.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct FolderId(pub String);

impl FolderId {
    pub fn generate() -> Self {
        FolderId(format!("fld_{}", ulid::Ulid::new()))
    }
}

impl std::fmt::Display for FolderId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// A folder of meetings. A meeting is in one folder or in none.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Folder {
    pub id: FolderId,
    pub name: String,
    pub created_at_ms: i64,
}

/// The most characters of a folder name.
pub const MAX_FOLDER_NAME_CHARS: usize = 60;

impl SegmentId {
    pub fn generate() -> Self {
        SegmentId(format!("seg_{}", ulid::Ulid::new()))
    }
}

pub type RevisionId = i64;
pub type NoteRevisionId = i64;
pub type JobId = i64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MeetingState {
    Draft,
    Recording,
    Stopped,
    Interrupted,
}

/// What can happen to a meeting's capture. `MeetingState::apply` is the only place that decides transitions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lifecycle {
    StartCapture,
    /// The sidecar emitted `stopped` without a fatal error.
    CaptureEnded,
    /// The sidecar died, was killed, failed fatally, or the app found the meeting still recording at launch.
    CaptureLost,
    /// The audio of a file is the audio of the meeting: there was no capture.
    Imported,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidTransition {
    pub from: MeetingState,
    pub event: Lifecycle,
}

impl fmt::Display for InvalidTransition {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let action = match self.event {
            Lifecycle::StartCapture => "start recording",
            Lifecycle::CaptureEnded => "end the recording of",
            Lifecycle::CaptureLost => "interrupt",
            Lifecycle::Imported => "import audio into",
        };
        write!(
            f,
            "cannot {action} a meeting that is {}",
            self.from.as_str()
        )
    }
}

impl std::error::Error for InvalidTransition {}

impl MeetingState {
    pub fn apply(self, event: Lifecycle) -> Result<MeetingState, InvalidTransition> {
        use Lifecycle::*;
        use MeetingState::*;
        match (self, event) {
            (Draft, StartCapture) => Ok(Recording),
            (Recording, CaptureEnded) => Ok(Stopped),
            (Recording, CaptureLost) => Ok(Interrupted),
            (Draft, Imported) => Ok(Stopped),
            (from, event) => Err(InvalidTransition { from, event }),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            MeetingState::Draft => "draft",
            MeetingState::Recording => "recording",
            MeetingState::Stopped => "stopped",
            MeetingState::Interrupted => "interrupted",
        }
    }

    pub fn parse(s: &str) -> Option<MeetingState> {
        [
            Self::Draft,
            Self::Recording,
            Self::Stopped,
            Self::Interrupted,
        ]
        .into_iter()
        .find(|m| m.as_str() == s)
    }
}

/// How much audio a recording keeps (docs/architecture.md, "Recording modes and audio retention").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecordingMode {
    /// Sealed track files, until the retention policy deletes them.
    Recoverable,
    /// No audio on disk. The sidecar transcribes from memory.
    MemoryOnly,
}

impl RecordingMode {
    pub fn as_str(self) -> &'static str {
        match self {
            RecordingMode::Recoverable => "recoverable",
            RecordingMode::MemoryOnly => "memory_only",
        }
    }

    pub fn parse(s: &str) -> Option<RecordingMode> {
        [Self::Recoverable, Self::MemoryOnly]
            .into_iter()
            .find(|m| m.as_str() == s)
    }
}

/// How long a meeting's audio stays after the meeting ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Retention {
    Days { days: u32 },
    Forever,
}

/// A macOS bundle ID that `--system-apps` accepts (docs/capture-protocol.md, "Capture scope"). It goes on the
/// sidecar's command line, so only `parse` makes one.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct BundleId(String);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvalidBundleId(pub String);

impl fmt::Display for InvalidBundleId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            r#"{:?} is not a bundle ID: a bundle ID has 1 to 255 characters from A-Z, a-z, 0-9, "." and "-", and does not start with "-" or ".""#,
            self.0
        )
    }
}

impl std::error::Error for InvalidBundleId {}

impl BundleId {
    pub fn parse(s: &str) -> Result<BundleId, InvalidBundleId> {
        let allowed = |b: u8| b.is_ascii_alphanumeric() || b == b'.' || b == b'-';
        let valid =
            (1..=255).contains(&s.len()) && !s.starts_with(['-', '.']) && s.bytes().all(allowed);
        if valid {
            Ok(BundleId(s.into()))
        } else {
            Err(InvalidBundleId(s.into()))
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for BundleId {
    type Error = InvalidBundleId;

    fn try_from(s: String) -> Result<BundleId, InvalidBundleId> {
        BundleId::parse(&s)
    }
}

impl From<BundleId> for String {
    fn from(id: BundleId) -> String {
        id.0
    }
}

/// An app the user picked. `name` is the display name they saw, so the UI can show it while the app does not run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppRef {
    pub bundle_id: BundleId,
    pub name: String,
}

/// Which apps the system track records (docs/architecture.md, "Capture scope").
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CaptureScope {
    All,
    Apps { apps: Vec<AppRef> },
}

/// An entry of the sidecar's `scope` event. Without `--system-apps`, a process without a bundle ID has an empty
/// `bundle_id`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScopeApp {
    pub bundle_id: String,
    pub name: String,
    pub running: bool,
    pub playing: bool,
}

/// What the system track of a running capture holds now, from the sidecar's latest `scope` event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LiveScope {
    pub all: bool,
    pub apps: Vec<ScopeApp>,
}

/// An entry of the sidecar's `apps` event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunningApp {
    pub bundle_id: String,
    pub name: String,
    pub playing: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    /// The mode a new recording starts with.
    pub recording_mode: RecordingMode,
    pub audio_retention: Retention,
    /// The scope a new recording starts with.
    pub capture_scope: CaptureScope,
    /// Write the enhanced note when a recording ends, with no click.
    pub auto_enhance: bool,
    /// Other programs on this Mac can read the meetings that the user opened to them (docs/architecture.md,
    /// "Access for other programs").
    #[serde(default)]
    pub program_access: bool,
    /// A new meeting with no title gets the title and the people of the calendar event that runs now
    /// (docs/architecture.md, "Calendar").
    #[serde(default)]
    pub calendar: bool,
    /// The app offers to record when another app starts to use a microphone (docs/architecture.md,
    /// "Call prompt"). While it is off, the app does not look at which apps use a microphone.
    #[serde(default)]
    pub call_prompt: bool,
}

impl Default for Settings {
    fn default() -> Settings {
        Settings {
            recording_mode: RecordingMode::Recoverable,
            audio_retention: Retention::Days { days: 7 },
            capture_scope: CaptureScope::All,
            auto_enhance: true,
            program_access: false,
            calendar: false,
            call_prompt: false,
        }
    }
}

impl Settings {
    /// Parses the settings the UI sends. A value the settings cannot hold is invalid input.
    pub fn from_json(json: serde_json::Value) -> crate::error::Result<Settings> {
        serde_json::from_value(json)
            .map_err(|e| crate::error::Error::Invalid(format!("the settings are not valid: {e}")))
    }
}

const DAY_MS: i64 = 86_400_000;

/// What audio a meeting has. Derived on every read by `MeetingAudio::of`, never stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(
    tag = "state",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum MeetingAudio {
    /// A draft: nothing recorded yet.
    None,
    Kept {
        delete_after_ms: Option<i64>,
    },
    Deleted {
        at_ms: i64,
    },
    NotKept,
}

impl MeetingAudio {
    /// `kept_from_ms`: the time from which the days of the retention count. It is the end of the meeting, or
    /// the import of its audio when the audio came from a file after that.
    pub fn of(
        state: MeetingState,
        mode: Option<RecordingMode>,
        kept_from_ms: Option<i64>,
        audio_deleted_at_ms: Option<i64>,
        retention: Retention,
    ) -> MeetingAudio {
        match (state, mode, audio_deleted_at_ms) {
            (MeetingState::Draft, ..) => MeetingAudio::None,
            (_, _, Some(at_ms)) => MeetingAudio::Deleted { at_ms },
            (_, Some(RecordingMode::MemoryOnly), None) => MeetingAudio::NotKept,
            // Without a mode, any files of the meeting stay under the retention policy.
            (state, Some(RecordingMode::Recoverable) | None, None) => MeetingAudio::Kept {
                delete_after_ms: match (state, retention) {
                    (MeetingState::Recording, _) | (_, Retention::Forever) => None,
                    (_, Retention::Days { days }) => {
                        kept_from_ms.map(|from| from + i64::from(days) * DAY_MS)
                    }
                },
            },
        }
    }

    /// Whether the sweep deletes this audio at `now_ms`.
    pub fn expired(self, now_ms: i64) -> bool {
        matches!(self, MeetingAudio::Kept { delete_after_ms: Some(at) } if at <= now_ms)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Meeting {
    pub id: MeetingId,
    pub title: String,
    pub created_at_ms: i64,
    pub started_at_ms: Option<i64>,
    pub ended_at_ms: Option<i64>,
    pub timezone: String,
    pub state: MeetingState,
    pub audio_dir: String,
    pub recording_mode: Option<RecordingMode>,
    pub audio: MeetingAudio,
    /// The scope the capture started with. `None` for a draft and for a meeting recorded before capture scope.
    pub capture_scope: Option<CaptureScope>,
    /// The user opened this meeting to other programs. They read it only while `Settings::program_access` is on.
    pub program_access: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MeetingSummary {
    pub id: MeetingId,
    pub title: String,
    pub created_at_ms: i64,
    pub state: MeetingState,
    /// The span of the running capture, as in `capture:state`.
    pub pause: Option<Pause>,
    /// The folder of the meeting. `None`: the meeting is in no folder.
    pub folder_id: Option<FolderId>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RevisionSource {
    Live,
    Batch,
}

impl RevisionSource {
    pub fn as_str(self) -> &'static str {
        match self {
            RevisionSource::Live => "live",
            RevisionSource::Batch => "batch",
        }
    }

    pub fn parse(s: &str) -> Option<RevisionSource> {
        [Self::Live, Self::Batch]
            .into_iter()
            .find(|r| r.as_str() == s)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TranscriptRevision {
    pub id: RevisionId,
    pub number: i64,
    pub source: RevisionSource,
    pub asr_model: Option<String>,
    pub created_at_ms: i64,
    /// The revision that this one corrects: the same words with a change by the user. `None` for the output
    /// of the ASR.
    pub corrects: Option<RevisionId>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Segment {
    pub id: SegmentId,
    pub track: Track,
    pub start_s: f64,
    pub end_s: f64,
    pub text: String,
    pub words: Vec<Word>,
    /// The speaker slot of the words, when the speaker model gave one. It names one voice in one revision.
    pub speaker: Option<u8>,
    pub closed: bool,
}

/// The name the user gave to one speaker slot of a transcript revision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Participant {
    pub track: Track,
    pub speaker: u8,
    pub name: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GapReason {
    DeviceChange,
    Dropout,
    Unavailable,
    Paused,
    Private,
}

impl GapReason {
    pub fn as_str(self) -> &'static str {
        match self {
            GapReason::DeviceChange => "device_change",
            GapReason::Dropout => "dropout",
            GapReason::Unavailable => "unavailable",
            GapReason::Paused => "paused",
            GapReason::Private => "private",
        }
    }

    pub fn parse(s: &str) -> Option<GapReason> {
        [
            Self::DeviceChange,
            Self::Dropout,
            Self::Unavailable,
            Self::Paused,
            Self::Private,
        ]
        .into_iter()
        .find(|r| r.as_str() == s)
    }
}

/// Why the user stopped the audio for a span (docs/architecture.md, "Pause and private spans").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PauseReason {
    /// A hold.
    Paused,
    /// Off the record.
    Private,
}

impl PauseReason {
    /// The reason of the gaps a span with this reason leaves.
    pub fn gap(self) -> GapReason {
        match self {
            PauseReason::Paused => GapReason::Paused,
            PauseReason::Private => GapReason::Private,
        }
    }
}

/// The span a running capture is in. It lives with the capture and is never stored.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Pause {
    pub reason: PauseReason,
    pub since_s: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Gap {
    pub track: Track,
    pub start_s: f64,
    pub end_s: f64,
    pub reason: GapReason,
}

/// The Mac slept at session time `at_s` for `slept_s` seconds of wall-clock time. Session time did not advance.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Sleep {
    pub at_s: f64,
    pub slept_s: f64,
    /// The sleep was too long, so the recording ended at `at_s`.
    pub ended: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ModelState {
    Downloading,
    Loading,
    Ready,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ModelStatus {
    pub state: ModelState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub progress: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct Levels {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mic: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system: Option<f64>,
}

/// A note block as the UI sends it to `save_notes`. `typed_at_ms` is the wall-clock time of the first keystroke.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BlockInput {
    pub block_id: BlockId,
    pub typed_at_ms: Option<i64>,
    pub text: String,
}

/// A stored note block. `typed_at_s` is meeting time.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NoteBlock {
    pub block_id: BlockId,
    pub typed_at_s: Option<f64>,
    pub text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceKind {
    TypedDuring,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EvidenceLink {
    pub block_id: BlockId,
    pub segment_id: SegmentId,
    pub kind: EvidenceKind,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NoteRevision {
    pub id: NoteRevisionId,
    pub number: i64,
    pub doc_json: serde_json::Value,
    pub blocks: Vec<NoteBlock>,
    pub created_at_ms: i64,
}

/// The text that holds the evidence of a fact or of a block of the enhanced note.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    Segment(SegmentId),
    /// A block of the notes that the user typed.
    Note(BlockId),
}

/// What a citation points at, with its text. A segment of an older transcript revision keeps its text and
/// its time, so a citation resolves after a rebuild of the transcript.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum Passage {
    Segment {
        segment_id: SegmentId,
        track: Track,
        start_s: f64,
        end_s: f64,
        text: String,
    },
    Note {
        note_revision_id: NoteRevisionId,
        note_block_id: BlockId,
        text: String,
    },
}

/// One source of one block of the enhanced note.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Citation {
    pub block_id: BlockId,
    #[serde(flatten)]
    pub passage: Passage,
}

/// The latest note that the language model wrote for a meeting, with the edits of the user.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EnhancedNote {
    pub revision: NoteRevision,
    /// The template that the model wrote this note with.
    pub template: crate::templates::TemplateId,
    /// In the order of the blocks.
    pub citations: Vec<Citation>,
}

/// A block of the enhanced note as the UI sends it to `save_enhanced_notes`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CitedBlockInput {
    pub block_id: BlockId,
    pub text: String,
    pub sources: Vec<Source>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MeetingDetail {
    pub meeting: Meeting,
    pub revision: Option<TranscriptRevision>,
    pub segments: Vec<Segment>,
    /// The speakers of `revision` that have a name.
    pub participants: Vec<Participant>,
    pub gaps: Vec<Gap>,
    /// In time order.
    pub sleeps: Vec<Sleep>,
    pub notes: Option<NoteRevision>,
    pub evidence: Vec<EvidenceLink>,
    pub enhanced: Option<EnhancedNote>,
    /// The latest job that writes the enhanced note, in any state.
    pub enhance_job: Option<Job>,
    pub echoes: crate::echo::Echoes,
    /// The span of the running capture, as in `capture:state`.
    pub pause: Option<Pause>,
    /// What the system track of the running capture holds, as in `capture:scope`. `None` when the meeting does
    /// not record.
    pub capturing: Option<LiveScope>,
    /// The names of the other people of the calendar event of the meeting. Empty with no event.
    pub invitees: Vec<String>,
    /// The template of the enhanced note that the meeting gets next.
    pub template: crate::templates::TemplateId,
}

#[cfg(test)]
mod tests {
    use super::*;
    use Lifecycle::*;
    use MeetingState::*;

    #[test]
    fn meeting_lifecycle_follows_the_state_machine() {
        assert_eq!(Draft.apply(StartCapture), Ok(Recording));
        assert_eq!(Recording.apply(CaptureEnded), Ok(Stopped));
        assert_eq!(Recording.apply(CaptureLost), Ok(Interrupted));
        assert_eq!(Draft.apply(Imported), Ok(Stopped));
    }

    #[test]
    fn only_a_draft_takes_the_audio_of_a_file() {
        for from in [Recording, Stopped, Interrupted] {
            assert_eq!(
                from.apply(Imported),
                Err(InvalidTransition {
                    from,
                    event: Imported
                })
            );
        }
    }

    #[test]
    fn a_recorded_meeting_cannot_record_again() {
        for from in [Recording, Stopped, Interrupted] {
            assert_eq!(
                from.apply(StartCapture),
                Err(InvalidTransition {
                    from,
                    event: StartCapture
                })
            );
        }
        assert_eq!(
            Draft.apply(CaptureEnded),
            Err(InvalidTransition {
                from: Draft,
                event: CaptureEnded
            })
        );
    }

    #[test]
    fn a_meetings_audio_follows_its_state_its_mode_and_the_retention() {
        use RecordingMode::*;
        let week = Retention::Days { days: 7 };
        let month = Retention::Days { days: 30 };
        let ended = Some(1_764_190_040_000);
        let deleted = Some(1_764_500_000_000);
        let kept = |delete_after_ms| MeetingAudio::Kept { delete_after_ms };
        for (state, mode, ended_at_ms, deleted_at_ms, retention, expected) in [
            (Draft, None, None, None, week, MeetingAudio::None),
            (Recording, Some(Recoverable), None, None, week, kept(None)),
            (
                Stopped,
                Some(Recoverable),
                ended,
                None,
                week,
                kept(Some(1_764_794_840_000)),
            ),
            (
                Interrupted,
                Some(Recoverable),
                ended,
                None,
                week,
                kept(Some(1_764_794_840_000)),
            ),
            (
                Stopped,
                Some(Recoverable),
                ended,
                None,
                month,
                kept(Some(1_766_782_040_000)),
            ),
            (
                Stopped,
                Some(Recoverable),
                ended,
                None,
                Retention::Forever,
                kept(None),
            ),
            (
                Stopped,
                Some(Recoverable),
                ended,
                deleted,
                week,
                MeetingAudio::Deleted {
                    at_ms: 1_764_500_000_000,
                },
            ),
            (
                Interrupted,
                Some(Recoverable),
                ended,
                deleted,
                Retention::Forever,
                MeetingAudio::Deleted {
                    at_ms: 1_764_500_000_000,
                },
            ),
            (
                Recording,
                Some(MemoryOnly),
                None,
                None,
                week,
                MeetingAudio::NotKept,
            ),
            (
                Stopped,
                Some(MemoryOnly),
                ended,
                None,
                week,
                MeetingAudio::NotKept,
            ),
            (
                Interrupted,
                Some(MemoryOnly),
                ended,
                None,
                week,
                MeetingAudio::NotKept,
            ),
        ] {
            assert_eq!(
                MeetingAudio::of(state, mode, ended_at_ms, deleted_at_ms, retention),
                expected,
                "{state:?} {mode:?} ended {ended_at_ms:?} deleted {deleted_at_ms:?} {retention:?}"
            );
        }
    }

    #[test]
    fn a_bundle_id_has_the_characters_and_the_length_the_protocol_allows() {
        let longest = "a".repeat(255);
        for valid in [
            "us.zoom.xos",
            "com.google.Chrome",
            "com.microsoft.teams2",
            "Z",
            "9-lives.app",
            longest.as_str(),
        ] {
            assert_eq!(
                BundleId::parse(valid).as_ref().map(BundleId::as_str),
                Ok(valid)
            );
        }
        let too_long = "a".repeat(256);
        for invalid in [
            "",
            "-us.zoom.xos",
            ".us.zoom.xos",
            "us.zoom.xos,com.google.Chrome",
            "us zoom",
            "../etc",
            "us/zoom",
            "us.zoom.xos\n",
            "us.zoom.xos?x=1",
            "us%2ezoom",
            "çom.apple.Safari",
            too_long.as_str(),
        ] {
            assert_eq!(
                BundleId::parse(invalid),
                Err(InvalidBundleId(invalid.into()))
            );
        }
        assert_eq!(
            InvalidBundleId("us zoom".into()).to_string(),
            r#""us zoom" is not a bundle ID: a bundle ID has 1 to 255 characters from A-Z, a-z, 0-9, "." and "-", and does not start with "-" or ".""#
        );
    }

    #[test]
    fn a_capture_scope_has_the_documented_json() {
        use serde_json::json;
        let apps = CaptureScope::Apps {
            apps: vec![AppRef {
                bundle_id: BundleId::parse("us.zoom.xos").unwrap(),
                name: "zoom.us".into(),
            }],
        };
        let apps_json =
            json!({"kind": "apps", "apps": [{"bundleId": "us.zoom.xos", "name": "zoom.us"}]});
        assert_eq!(serde_json::to_value(&apps).unwrap(), apps_json);
        assert_eq!(
            serde_json::from_value::<CaptureScope>(apps_json).unwrap(),
            apps
        );
        assert_eq!(
            serde_json::to_value(CaptureScope::All).unwrap(),
            json!({"kind": "all"})
        );
        assert!(serde_json::from_value::<CaptureScope>(
            json!({"kind": "apps", "apps": [{"bundleId": "us zoom", "name": "zoom.us"}]})
        )
        .is_err());
    }

    #[test]
    fn settings_from_json_refuse_an_invalid_bundle_id_as_invalid_input() {
        use serde_json::json;
        let with_scope = |capture_scope| {
            json!({
                "recordingMode": "recoverable",
                "audioRetention": {"kind": "days", "days": 7},
                "captureScope": capture_scope,
                "autoEnhance": true
            })
        };
        assert_eq!(
            Settings::from_json(with_scope(json!({"kind": "all"}))).unwrap(),
            Settings::default()
        );
        let e = Settings::from_json(with_scope(
            json!({"kind": "apps", "apps": [{"bundleId": "us.zoom.xos,-x", "name": "Zoom"}]}),
        ))
        .unwrap_err();
        assert!(matches!(e, crate::error::Error::Invalid(_)), "{e:?}");
        assert_eq!(
            e.to_string(),
            r#"invalid input: the settings are not valid: "us.zoom.xos,-x" is not a bundle ID: a bundle ID has 1 to 255 characters from A-Z, a-z, 0-9, "." and "-", and does not start with "-" or ".""#
        );
    }

    #[test]
    fn the_scope_the_sidecar_reports_and_the_running_apps_have_the_documented_json() {
        use serde_json::json;
        let scope = LiveScope {
            all: false,
            apps: vec![ScopeApp {
                bundle_id: "us.zoom.xos".into(),
                name: "zoom.us".into(),
                running: true,
                playing: false,
            }],
        };
        assert_eq!(
            serde_json::to_value(&scope).unwrap(),
            json!({"all": false, "apps": [{"bundleId": "us.zoom.xos", "name": "zoom.us", "running": true, "playing": false}]})
        );
        assert_eq!(
            serde_json::to_value(RunningApp {
                bundle_id: "com.google.Chrome".into(),
                name: "Google Chrome".into(),
                playing: true,
            })
            .unwrap(),
            json!({"bundleId": "com.google.Chrome", "name": "Google Chrome", "playing": true})
        );
    }

    #[test]
    fn settings_and_audio_states_have_the_documented_json() {
        use serde_json::json;
        let memory_only_forever = Settings {
            recording_mode: RecordingMode::MemoryOnly,
            audio_retention: Retention::Forever,
            capture_scope: CaptureScope::All,
            auto_enhance: false,
            program_access: true,
            calendar: false,
            call_prompt: true,
        };
        assert_eq!(
            serde_json::to_value(Settings::default()).unwrap(),
            json!({"recordingMode": "recoverable", "audioRetention": {"kind": "days", "days": 7}, "captureScope": {"kind": "all"}, "autoEnhance": true, "programAccess": false, "calendar": false, "callPrompt": false}),
            "the documented defaults"
        );
        assert_eq!(
            serde_json::to_value(&memory_only_forever).unwrap(),
            json!({"recordingMode": "memory_only", "audioRetention": {"kind": "forever"}, "captureScope": {"kind": "all"}, "autoEnhance": false, "programAccess": true, "calendar": false, "callPrompt": true})
        );
        assert_eq!(
            serde_json::from_value::<Settings>(
                json!({"recordingMode": "memory_only", "audioRetention": {"kind": "forever"}, "captureScope": {"kind": "all"}, "autoEnhance": false, "programAccess": true, "calendar": false, "callPrompt": true})
            )
            .unwrap(),
            memory_only_forever
        );
        // Settings that have no access for other programs: the access is off.
        let without = serde_json::from_value::<Settings>(
            json!({"recordingMode": "memory_only", "audioRetention": {"kind": "forever"}, "captureScope": {"kind": "all"}, "autoEnhance": false}),
        )
        .unwrap();
        assert!(!without.program_access);
        for (audio, expected) in [
            (MeetingAudio::None, json!({"state": "none"})),
            (
                MeetingAudio::Kept {
                    delete_after_ms: Some(1_764_794_840_000),
                },
                json!({"state": "kept", "deleteAfterMs": 1_764_794_840_000_i64}),
            ),
            (
                MeetingAudio::Kept {
                    delete_after_ms: None,
                },
                json!({"state": "kept", "deleteAfterMs": null}),
            ),
            (
                MeetingAudio::Deleted {
                    at_ms: 1_764_500_000_000,
                },
                json!({"state": "deleted", "atMs": 1_764_500_000_000_i64}),
            ),
            (MeetingAudio::NotKept, json!({"state": "not_kept"})),
        ] {
            assert_eq!(serde_json::to_value(audio).unwrap(), expected);
        }
    }

    #[test]
    fn a_meeting_summary_has_the_pause_of_its_capture_and_null_outside_a_span() {
        use serde_json::json;
        let summary = |pause| MeetingSummary {
            id: MeetingId("m1".into()),
            title: "Launch review".into(),
            created_at_ms: 1_764_190_000_000,
            state: Recording,
            pause,
            folder_id: None,
        };
        assert_eq!(
            serde_json::to_value(summary(Some(Pause {
                reason: PauseReason::Paused,
                since_s: 5.5
            })))
            .unwrap(),
            json!({
                "id": "m1",
                "title": "Launch review",
                "createdAtMs": 1_764_190_000_000_i64,
                "state": "recording",
                "pause": {"reason": "paused", "sinceS": 5.5},
                "folderId": null
            })
        );
        assert_eq!(
            serde_json::to_value(summary(None)).unwrap()["pause"],
            json!(null)
        );
    }

    #[test]
    fn the_sweep_takes_kept_audio_whose_delete_time_has_come() {
        let now = 1_764_794_840_000;
        let kept = |delete_after_ms| MeetingAudio::Kept { delete_after_ms };
        for (audio, expected) in [
            (kept(Some(now - 1)), true),
            (kept(Some(now)), true),
            (kept(Some(now + 1)), false),
            (kept(None), false),
            (MeetingAudio::Deleted { at_ms: now - 1 }, false),
            (MeetingAudio::NotKept, false),
            (MeetingAudio::None, false),
        ] {
            assert_eq!(audio.expired(now), expected, "{audio:?}");
        }
    }
}

/// Work on a meeting after its recording, for example the enhanced notes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobKind {
    /// Extract the facts of the meeting and write the generated note.
    Enhance,
    /// Give each text of the meeting in the search index its vector.
    Embed,
}

impl JobKind {
    pub fn as_str(self) -> &'static str {
        match self {
            JobKind::Enhance => "enhance",
            JobKind::Embed => "embed",
        }
    }

    pub fn parse(s: &str) -> Option<JobKind> {
        [Self::Enhance, Self::Embed]
            .into_iter()
            .find(|k| k.as_str() == s)
    }
}

/// `queued` to `running` to `done` or `failed`. A job found in `running` at app launch goes back to `queued`
/// once. The second time it goes to `failed`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobState {
    Queued,
    Running,
    Done,
    Failed,
}

impl JobState {
    pub fn as_str(self) -> &'static str {
        match self {
            JobState::Queued => "queued",
            JobState::Running => "running",
            JobState::Done => "done",
            JobState::Failed => "failed",
        }
    }

    pub fn parse(s: &str) -> Option<JobState> {
        [Self::Queued, Self::Running, Self::Done, Self::Failed]
            .into_iter()
            .find(|k| k.as_str() == s)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Job {
    pub id: JobId,
    pub meeting_id: MeetingId,
    pub kind: JobKind,
    pub state: JobState,
    /// How many times the job went to `running`.
    pub attempts: u32,
    /// Why the job is `failed`.
    pub error: Option<String>,
    pub created_at_ms: i64,
    pub started_at_ms: Option<i64>,
    pub finished_at_ms: Option<i64>,
    /// How far the job is, when its work has parts. It stays after the end of the job.
    pub progress: Option<JobProgress>,
    /// Grows with each change of the job. Of two reports of one job, the one with the higher number is the
    /// newer one: the state does not say it, because a recording puts a `running` job back to `queued`.
    pub version: u32,
}

/// Where the search found a text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SearchKind {
    Title,
    Segment,
    /// A block of the notes that the user typed.
    Note,
    /// A block of the enhanced note.
    Enhanced,
}

impl SearchKind {
    pub fn as_str(self) -> &'static str {
        match self {
            SearchKind::Title => "title",
            SearchKind::Segment => "segment",
            SearchKind::Note => "note",
            SearchKind::Enhanced => "enhanced",
        }
    }

    pub fn parse(s: &str) -> Option<SearchKind> {
        [
            SearchKind::Title,
            SearchKind::Segment,
            SearchKind::Note,
            SearchKind::Enhanced,
        ]
        .into_iter()
        .find(|kind| kind.as_str() == s)
    }
}

/// What the app can do with the calendar of the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CalendarAccess {
    Granted,
    Denied,
    /// macOS did not ask the user yet.
    NotAsked,
}

/// A calendar event, as the capture sidecar reads it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CalendarEvent {
    pub title: String,
    pub start_ms: i64,
    pub end_ms: i64,
    /// The names of the other people of the event.
    #[serde(default)]
    pub people: Vec<String>,
}

impl CalendarEvent {
    pub const MAX_TITLE_CHARS: usize = 200;
    pub const MAX_NAME_CHARS: usize = 80;
    pub const MAX_PEOPLE: usize = 20;

    /// The event with its title and each name as one line of a limited length, each name one time. Another
    /// person writes the text of an invitation, and the title of a meeting goes into the request for the
    /// chat model, so a title must not add lines to it.
    pub fn cleaned(self) -> CalendarEvent {
        let mut people: Vec<String> = vec![];
        for name in &self.people {
            let name = one_line(name, Self::MAX_NAME_CHARS);
            if !name.is_empty() && !people.contains(&name) && people.len() < Self::MAX_PEOPLE {
                people.push(name);
            }
        }
        CalendarEvent {
            title: one_line(&self.title, Self::MAX_TITLE_CHARS),
            people,
            ..self
        }
    }
}

/// `text` with each run of white space and control characters as one space, cut at `max_chars`.
fn one_line(text: &str, max_chars: usize) -> String {
    let spaced: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let line = spaced.split_whitespace().collect::<Vec<_>>().join(" ");
    line.chars()
        .take(max_chars)
        .collect::<String>()
        .trim_end()
        .to_owned()
}

/// The access to the calendar, and the event of a meeting that starts now: the event that runs now, or the
/// first event of the next 15 minutes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CalendarNow {
    pub access: CalendarAccess,
    pub event: Option<CalendarEvent>,
}

/// One text that a search found.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchHit {
    pub meeting_id: MeetingId,
    pub meeting_title: String,
    /// The start of the meeting, or its creation when it has no recording.
    pub meeting_at_ms: i64,
    pub kind: SearchKind,
    /// The segment or the note block. A title has none.
    pub reference: Option<String>,
    pub start_s: Option<f64>,
    /// The speaker of a segment.
    pub who: Option<String>,
    /// The text around the words of the query, in parts.
    pub snippet: Vec<SnippetPart>,
    pub matched: Match,
}

/// The answer of the search that uses the search model.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum MeaningSearch {
    /// The texts with all the words of the query, then the texts with the nearest meaning. `unread` is how
    /// many texts of all meetings the search model has not read yet: such a text is a hit only by its words.
    Ready { hits: Vec<SearchHit>, unread: u32 },
    /// The search model is not on this Mac.
    NoModel,
    /// A recording runs. The speech models come first, so the search model does not run.
    Recording,
}

/// What a question to the meeting chat is about.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ChatScope {
    Meeting { id: MeetingId },
    All,
}

/// One line of a meeting that the notes model read for a question: a transcript line or a block of the typed
/// notes.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatLine {
    pub meeting_id: MeetingId,
    pub meeting_title: String,
    pub meeting_at_ms: i64,
    /// `Segment` or `Note`.
    pub kind: SearchKind,
    /// The segment or the note block.
    pub reference: String,
    pub start_s: Option<f64>,
    /// The speaker of a transcript line.
    pub who: Option<String>,
    pub text: String,
}

/// A meeting that an answer cites.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatMeeting {
    pub meeting_id: MeetingId,
    pub title: String,
    pub at_ms: i64,
}

/// One statement of an answer, with the lines that it cites. Each statement has one line or more, and a
/// quote of the model is in each of them.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatStatement {
    pub text: String,
    pub lines: Vec<ChatLine>,
}

/// The answer of the meeting chat.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum ChatAnswer {
    /// `later` is set when the model says that the cited meetings do not agree: it is the latest of them.
    /// The code finds it from the dates, not the model.
    Answered {
        statements: Vec<ChatStatement>,
        later: Option<ChatMeeting>,
    },
    /// The lines that the model read do not answer the question, or no line has a word of it. `read` is how
    /// many lines the model read.
    NoAnswer { read: u32 },
    /// The notes model is not on this Mac.
    NoModel,
    /// A recording runs. The speech models come first, so the notes model does not run.
    Recording,
    /// The notes model writes an enhanced note now.
    Busy,
}

/// Why a text is a hit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Match {
    /// The text has each word of the query.
    AllWords,
    /// The text has some words of the query, not all of them.
    SomeWords,
    /// The search model puts the meaning of the text near the meaning of the query. The text can have no
    /// word of the query.
    Meaning,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SnippetPart {
    pub text: String,
    /// The part is a word of the query.
    pub hit: bool,
}

/// The parts of a job are its model calls: `done` of the `of` parts have their output.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JobProgress {
    pub done: u32,
    pub of: u32,
}

/// What produced the output of one model call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Provenance {
    pub model_id: String,
    pub model_revision: String,
    pub quantisation: String,
    pub prompt_version: String,
}

/// One model call of a job: its output, what produced it, and the SHA-256 of its input.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InferenceRun {
    pub job_id: JobId,
    /// The name of the call inside the job. A job has at most one run for each step.
    pub step: String,
    #[serde(flatten)]
    pub provenance: Provenance,
    pub input_hash: String,
    pub output: String,
    pub duration_ms: i64,
    pub created_at_ms: i64,
}
