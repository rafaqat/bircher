//! The NDJSON events the capture sidecar writes to stdout (docs/capture-protocol.md), parsed at the boundary, and
//! the commands `record` reads on stdin after the key line.

use std::collections::BTreeMap;
use std::io::{self, Write};

use serde::{Deserialize, Serialize};

use crate::domain::{
    AppRef, CalendarAccess, CalendarEvent, GapReason, Levels, ModelState, PauseReason, RunningApp,
    ScopeApp, SpeakerSpan, Track, Word,
};

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "lowercase",
    rename_all_fields = "camelCase"
)]
pub enum SidecarEvent {
    Started {
        started_at_unix_ms: i64,
        sample_rate: u32,
        tracks: Vec<Track>,
        model: String,
        audio_dir: String,
        /// The tracks that get `speakers` events.
        #[serde(default)]
        speakers: Vec<Track>,
    },
    Model {
        state: ModelState,
        progress: Option<f64>,
        name: Option<String>,
    },
    Level {
        t: f64,
        levels: Levels,
    },
    Words {
        track: Track,
        committed: Vec<Word>,
        provisional: Vec<Word>,
    },
    Gap {
        track: Track,
        start: f64,
        end: f64,
        reason: GapReason,
    },
    Pause {
        t: f64,
        reason: PauseReason,
    },
    Resume {
        t: f64,
    },
    /// The Mac slept at `t` for `slept_s` seconds of wall-clock time. With `ended`, `stopped` follows.
    Sleep {
        t: f64,
        slept_s: f64,
        ended: bool,
    },
    Warning {
        code: String,
        message: String,
    },
    Error {
        code: String,
        message: String,
        fatal: bool,
    },
    Stopped {
        duration_s: f64,
        #[serde(default)]
        files: BTreeMap<String, String>,
    },
    /// Who spoke on `track` from `start` to `end`. The windows of a track follow each other with no space
    /// between them, so a span that ends at `end` can go on in the next window.
    Speakers {
        track: Track,
        start: f64,
        end: f64,
        spans: Vec<SpeakerSpan>,
    },
    /// What the system track holds now.
    Scope {
        all: bool,
        apps: Vec<ScopeApp>,
    },
    /// The only event of `bircher-capture apps`.
    Apps {
        apps: Vec<RunningApp>,
    },
    /// Each event of `bircher-capture mic`: the apps that use a microphone now.
    Mic {
        apps: Vec<AppRef>,
    },
    /// The only event of `bircher-capture calendar`.
    Calendar {
        access: CalendarAccess,
        #[serde(default)]
        event: Option<CalendarEvent>,
    },
    Check {
        mic: String,
        system_audio: String,
        default_input: Option<String>,
        default_output: Option<String>,
        #[serde(default)]
        models: BTreeMap<String, String>,
    },
    /// Any `type` this build does not know. The protocol says to log and skip it.
    #[serde(other)]
    Unknown,
}

pub fn parse_line(line: &str) -> Result<SidecarEvent, serde_json::Error> {
    serde_json::from_str(line)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(tag = "cmd", rename_all = "lowercase")]
pub enum SidecarCommand {
    Pause {
        reason: PauseReason,
    },
    Resume,
    /// The last command. The sidecar reads nothing after it.
    Stop,
}

impl SidecarCommand {
    pub fn write_to(self, out: &mut impl Write) -> io::Result<()> {
        let mut line = serde_json::to_vec(&self)?;
        line.push(b'\n');
        out.write_all(&line)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str = include_str!("../../fixtures/capture-session.ndjson");

    #[test]
    fn every_fixture_line_parses_to_a_known_event() {
        let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
        for (n, line) in FIXTURE.lines().enumerate() {
            let event = parse_line(line).unwrap_or_else(|e| panic!("line {}: {e}: {line}", n + 1));
            let kind = match event {
                SidecarEvent::Started { .. } => "started",
                SidecarEvent::Model { .. } => "model",
                SidecarEvent::Level { .. } => "level",
                SidecarEvent::Words { .. } => "words",
                SidecarEvent::Gap { .. } => "gap",
                SidecarEvent::Pause { .. } => "pause",
                SidecarEvent::Resume { .. } => "resume",
                SidecarEvent::Sleep { .. } => "sleep",
                SidecarEvent::Warning { .. } => "warning",
                SidecarEvent::Error { .. } => "error",
                SidecarEvent::Stopped { .. } => "stopped",
                SidecarEvent::Check { .. } => "check",
                SidecarEvent::Scope { .. } => "scope",
                SidecarEvent::Speakers { .. } => "speakers",
                SidecarEvent::Apps { .. } => "apps",
                SidecarEvent::Mic { .. } => "mic",
                SidecarEvent::Calendar { .. } => "calendar",
                SidecarEvent::Unknown => panic!("line {} has an unknown type: {line}", n + 1),
            };
            *counts.entry(kind).or_default() += 1;
        }
        assert_eq!(
            counts,
            BTreeMap::from([
                ("gap", 1),
                ("level", 80),
                ("model", 2),
                ("started", 1),
                ("stopped", 1),
                ("words", 74),
            ])
        );
    }

    #[test]
    fn parses_the_documented_examples_field_by_field() {
        assert_eq!(
            parse_line(r#"{"type":"words","track":"mic","committed":[{"w":"Hello","s":1.20,"e":1.45,"c":0.93}],"provisional":[{"w":"wor","s":1.50,"e":1.62,"c":0.51}]}"#).unwrap(),
            SidecarEvent::Words {
                track: Track::Mic,
                committed: vec![Word { w: "Hello".into(), s: 1.20, e: 1.45, c: 0.93 }],
                provisional: vec![Word { w: "wor".into(), s: 1.50, e: 1.62, c: 0.51 }],
            }
        );
        assert_eq!(
            parse_line(r#"{"type":"model","state":"downloading","progress":0.42}"#).unwrap(),
            SidecarEvent::Model {
                state: ModelState::Downloading,
                progress: Some(0.42),
                name: None
            }
        );
        assert_eq!(
            parse_line(r#"{"type":"gap","track":"system","start":40.10,"end":41.35,"reason":"device_change"}"#).unwrap(),
            SidecarEvent::Gap { track: Track::System, start: 40.10, end: 41.35, reason: GapReason::DeviceChange }
        );
        assert_eq!(
            parse_line(r#"{"type":"level","t":12.3,"levels":{"system":0.204}}"#).unwrap(),
            SidecarEvent::Level {
                t: 12.3,
                levels: Levels {
                    mic: None,
                    system: Some(0.204)
                }
            }
        );
        assert_eq!(
            parse_line(r#"{"type":"speakers","track":"system","start":12,"end":14,"spans":[{"speaker":0,"start":12,"end":12.96},{"speaker":2,"start":13.2,"end":14}]}"#).unwrap(),
            SidecarEvent::Speakers {
                track: Track::System,
                start: 12.0,
                end: 14.0,
                spans: vec![
                    SpeakerSpan { speaker: 0, start: 12.0, end: 12.96 },
                    SpeakerSpan { speaker: 2, start: 13.2, end: 14.0 },
                ],
            }
        );
        assert_eq!(
            parse_line(r#"{"type":"stopped","durationS":123.4,"files":{}}"#).unwrap(),
            SidecarEvent::Stopped {
                duration_s: 123.4,
                files: BTreeMap::new()
            }
        );
    }

    #[test]
    fn pause_and_resume_lines_parse_to_their_events() {
        assert_eq!(
            parse_line(r#"{"type":"pause","t":41.20,"reason":"private"}"#).unwrap(),
            SidecarEvent::Pause {
                t: 41.20,
                reason: PauseReason::Private
            }
        );
        assert_eq!(
            parse_line(r#"{"type":"pause","t":5.5,"reason":"paused"}"#).unwrap(),
            SidecarEvent::Pause {
                t: 5.5,
                reason: PauseReason::Paused
            }
        );
        assert_eq!(
            parse_line(r#"{"type":"resume","t":63.05}"#).unwrap(),
            SidecarEvent::Resume { t: 63.05 }
        );
    }

    #[test]
    fn the_documented_sleep_example_and_a_sleep_that_ends_the_recording_parse() {
        assert_eq!(
            parse_line(r#"{"type":"sleep","t":812.4,"sleptS":95.2,"ended":false}"#).unwrap(),
            SidecarEvent::Sleep {
                t: 812.4,
                slept_s: 95.2,
                ended: false
            }
        );
        assert_eq!(
            parse_line(r#"{"type":"sleep","t":20.0,"sleptS":28800,"ended":true}"#).unwrap(),
            SidecarEvent::Sleep {
                t: 20.0,
                slept_s: 28800.0,
                ended: true
            }
        );
        assert!(parse_line(r#"{"type":"sleep","t":20.0,"sleptS":95.2}"#).is_err());
    }

    #[test]
    fn the_documented_scope_and_apps_examples_parse() {
        let app = |bundle_id: &str, name: &str, running, playing| ScopeApp {
            bundle_id: bundle_id.into(),
            name: name.into(),
            running,
            playing,
        };
        assert_eq!(
            parse_line(r#"{"type":"scope","all":false,"apps":[{"bundleId":"us.zoom.xos","name":"zoom.us","running":true,"playing":true},{"bundleId":"com.google.Chrome","name":"Google Chrome","running":false,"playing":false}]}"#).unwrap(),
            SidecarEvent::Scope {
                all: false,
                apps: vec![
                    app("us.zoom.xos", "zoom.us", true, true),
                    app("com.google.Chrome", "Google Chrome", false, false)
                ]
            }
        );
        assert_eq!(
            parse_line(r#"{"type":"scope","all":true,"apps":[{"bundleId":"","name":"afplay","running":true,"playing":true}]}"#).unwrap(),
            SidecarEvent::Scope {
                all: true,
                apps: vec![app("", "afplay", true, true)]
            }
        );
        assert_eq!(
            parse_line(r#"{"type":"calendar","access":"granted","event":{"title":"Launch review","startMs":1772532000000,"endMs":1772533800000,"people":["Priya Shah","Omar"]}}"#).unwrap(),
            SidecarEvent::Calendar {
                access: CalendarAccess::Granted,
                event: Some(CalendarEvent {
                    title: "Launch review".into(),
                    start_ms: 1_772_532_000_000,
                    end_ms: 1_772_533_800_000,
                    people: vec!["Priya Shah".into(), "Omar".into()],
                }),
            }
        );
        assert_eq!(
            parse_line(r#"{"type":"calendar","access":"not_asked"}"#).unwrap(),
            SidecarEvent::Calendar {
                access: CalendarAccess::NotAsked,
                event: None
            }
        );
        assert_eq!(
            parse_line(r#"{"type":"calendar","access":"denied"}"#).unwrap(),
            SidecarEvent::Calendar {
                access: CalendarAccess::Denied,
                event: None
            }
        );
        assert_eq!(
            parse_line(r#"{"type":"apps","apps":[{"bundleId":"us.zoom.xos","name":"zoom.us","playing":false},{"bundleId":"com.google.Chrome","name":"Google Chrome","playing":true}]}"#).unwrap(),
            SidecarEvent::Apps {
                apps: vec![
                    RunningApp {
                        bundle_id: "us.zoom.xos".into(),
                        name: "zoom.us".into(),
                        playing: false
                    },
                    RunningApp {
                        bundle_id: "com.google.Chrome".into(),
                        name: "Google Chrome".into(),
                        playing: true
                    }
                ]
            }
        );
    }

    #[test]
    fn a_mic_event_parses_and_an_app_with_an_invalid_bundle_id_is_an_error() {
        assert_eq!(
            parse_line(r#"{"type":"mic","apps":[{"bundleId":"us.zoom.xos","name":"zoom.us"}]}"#)
                .unwrap(),
            SidecarEvent::Mic {
                apps: vec![AppRef {
                    bundle_id: crate::domain::BundleId::parse("us.zoom.xos").unwrap(),
                    name: "zoom.us".into()
                }]
            }
        );
        assert_eq!(
            parse_line(r#"{"type":"mic","apps":[]}"#).unwrap(),
            SidecarEvent::Mic { apps: vec![] }
        );
        assert!(parse_line(r#"{"type":"mic","apps":[{"bundleId":"-x","name":"X"}]}"#).is_err());
    }

    #[test]
    fn a_gap_of_a_paused_or_private_span_parses() {
        assert_eq!(
            parse_line(
                r#"{"type":"gap","track":"mic","start":41.2,"end":63.05,"reason":"private"}"#
            )
            .unwrap(),
            SidecarEvent::Gap {
                track: Track::Mic,
                start: 41.2,
                end: 63.05,
                reason: GapReason::Private
            }
        );
        assert_eq!(
            parse_line(
                r#"{"type":"gap","track":"system","start":5.5,"end":10.0,"reason":"paused"}"#
            )
            .unwrap(),
            SidecarEvent::Gap {
                track: Track::System,
                start: 5.5,
                end: 10.0,
                reason: GapReason::Paused
            }
        );
    }

    #[test]
    fn a_pause_or_a_gap_with_an_unknown_reason_is_an_error() {
        assert!(parse_line(r#"{"type":"pause","t":5.5,"reason":"lunch"}"#).is_err());
        assert!(parse_line(
            r#"{"type":"gap","track":"mic","start":5.5,"end":10.0,"reason":"lunch"}"#
        )
        .is_err());
    }

    #[test]
    fn unknown_fields_are_ignored() {
        assert_eq!(
            parse_line(r#"{"type":"warning","code":"mic_silent","message":"quiet","severity":2}"#)
                .unwrap(),
            SidecarEvent::Warning {
                code: "mic_silent".into(),
                message: "quiet".into()
            }
        );
    }

    #[test]
    fn an_unknown_type_is_a_skip_not_an_error() {
        assert_eq!(
            parse_line(r#"{"type":"vad","t":3.0}"#).unwrap(),
            SidecarEvent::Unknown
        );
    }

    #[test]
    fn a_known_type_with_a_missing_field_is_an_error() {
        assert!(parse_line(r#"{"type":"words","track":"mic"}"#).is_err());
        assert!(parse_line("not json").is_err());
    }
}
