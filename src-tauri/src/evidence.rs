//! Links each typed note block to the transcript segments that support it.

use std::collections::HashSet;

use crate::domain::{
    BlockId, BlockInput, EvidenceKind, EvidenceLink, NoteBlock, Segment, SegmentId, Sleep,
};

/// The policy that picks the segments behind a block typed at `typed_at_s` (meeting time).
pub type SelectEvidence = fn(typed_at_s: f64, segments: &[Segment]) -> Vec<SegmentId>;

/// How long people usually take between hearing a point and typing it.
const SETTLE_S: f64 = 4.0;
/// Talk older than this is not what a note is about, even after a long silence.
const MAX_LOOK_BACK_S: f64 = 15.0;

pub fn select_evidence(typed_at_s: f64, segments: &[Segment]) -> Vec<SegmentId> {
    let heard: Vec<&Segment> = segments
        .iter()
        .filter(|s| s.start_s <= typed_at_s && s.end_s >= typed_at_s - MAX_LOOK_BACK_S)
        .collect();
    // The window ends where speech last stopped, or at the keystroke while someone is still talking.
    let Some(last_speech_s) = heard
        .iter()
        .map(|s| s.end_s.min(typed_at_s))
        .reduce(f64::max)
    else {
        return vec![];
    };
    heard
        .into_iter()
        .filter(|s| s.end_s >= last_speech_s - SETTLE_S)
        .map(|s| s.id.clone())
        .collect()
}

/// Converts the UI's wall-clock stamps to meeting time with the meeting's sleeps. A block typed before any capture
/// has no meeting time.
pub fn to_note_blocks(
    blocks: Vec<BlockInput>,
    started_at_ms: Option<i64>,
    sleeps: &[Sleep],
) -> Vec<NoteBlock> {
    blocks
        .into_iter()
        .map(|b| NoteBlock {
            block_id: b.block_id,
            typed_at_s: b
                .typed_at_ms
                .zip(started_at_ms)
                .map(|(typed, origin)| session_time_s(typed, origin, sleeps)),
            text: b.text,
        })
        .collect()
}

/// The session time of a wall-clock stamp. Session time stood still during each sleep, so a stamp after a sleep
/// loses its `slept_s`, and a stamp inside one is the sleep's `at_s`. `sleeps` are in time order.
pub fn session_time_s(typed_at_ms: i64, started_at_ms: i64, sleeps: &[Sleep]) -> f64 {
    // Seconds since the origin, less the sleeps passed so far, so each sleep compares on session time.
    let mut t = (typed_at_ms - started_at_ms) as f64 / 1000.0;
    for sleep in sleeps {
        if t < sleep.at_s + sleep.slept_s {
            return t.min(sleep.at_s);
        }
        t -= sleep.slept_s;
    }
    t
}

/// Runs `select` for every block with a meeting time. Each (block, segment) pair appears once.
pub fn link_blocks(
    blocks: &[NoteBlock],
    segments: &[Segment],
    select: SelectEvidence,
) -> Vec<EvidenceLink> {
    let mut seen: HashSet<(BlockId, SegmentId)> = HashSet::new();
    let mut links = Vec::new();
    for block in blocks {
        let Some(typed_at_s) = block.typed_at_s else {
            continue;
        };
        for segment_id in select(typed_at_s, segments) {
            if seen.insert((block.block_id.clone(), segment_id.clone())) {
                links.push(EvidenceLink {
                    block_id: block.block_id.clone(),
                    segment_id,
                    kind: EvidenceKind::TypedDuring,
                });
            }
        }
    }
    links
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::Track;

    fn segment(id: &str, start_s: f64, end_s: f64) -> Segment {
        Segment {
            id: SegmentId(id.into()),
            track: Track::Mic,
            start_s,
            end_s,
            text: String::new(),
            words: vec![],
            speaker: None,
            closed: true,
        }
    }

    fn block(id: &str, typed_at_s: Option<f64>) -> NoteBlock {
        NoteBlock {
            block_id: BlockId(id.into()),
            typed_at_s,
            text: id.into(),
        }
    }

    fn link(block: &str, segment: &str) -> EvidenceLink {
        EvidenceLink {
            block_id: BlockId(block.into()),
            segment_id: SegmentId(segment.into()),
            kind: EvidenceKind::TypedDuring,
        }
    }

    /// Picks every segment that starts at or before the whole second of `typed_at_s`, twice over.
    fn stub_policy(typed_at_s: f64, segments: &[Segment]) -> Vec<SegmentId> {
        let picked: Vec<SegmentId> = segments
            .iter()
            .filter(|s| s.start_s <= typed_at_s.floor())
            .map(|s| s.id.clone())
            .collect();
        picked.iter().chain(picked.iter()).cloned().collect()
    }

    fn ids(picked: Vec<SegmentId>) -> Vec<String> {
        picked.into_iter().map(|id| id.0).collect()
    }

    #[test]
    fn a_note_typed_while_the_user_answers_cites_the_answer_and_the_question_not_older_talk() {
        let segments = [
            segment("beta", 1.52, 4.88),
            segment("pricing", 6.16, 9.52),
            segment("answer", 10.72, 13.84),
        ];
        assert_eq!(ids(select_evidence(13.0, &segments)), ["pricing", "answer"]);
    }

    #[test]
    fn a_note_typed_after_a_silence_cites_the_last_exchange() {
        let segments = [
            segment("intro", 0.0, 1.6),
            segment("question", 2.0, 6.0),
            segment("answer", 7.0, 10.0),
        ];
        assert_eq!(
            ids(select_evidence(16.0, &segments)),
            ["question", "answer"]
        );
    }

    #[test]
    fn a_note_cites_nothing_from_long_ago_or_from_after_the_keystroke() {
        let segments = [segment("old", 0.0, 10.0), segment("later", 31.0, 35.0)];
        assert_eq!(ids(select_evidence(30.0, &segments)), Vec::<String>::new());
    }

    #[test]
    fn wall_clock_stamps_become_meeting_seconds() {
        let blocks = vec![
            BlockInput {
                block_id: BlockId("b1".into()),
                typed_at_ms: Some(1_764_190_012_500),
                text: "beta".into(),
            },
            BlockInput {
                block_id: BlockId("b2".into()),
                typed_at_ms: None,
                text: "agenda".into(),
            },
        ];
        assert_eq!(
            to_note_blocks(blocks.clone(), Some(1_764_190_000_000), &[]),
            vec![
                NoteBlock {
                    block_id: BlockId("b1".into()),
                    typed_at_s: Some(12.5),
                    text: "beta".into()
                },
                NoteBlock {
                    block_id: BlockId("b2".into()),
                    typed_at_s: None,
                    text: "agenda".into()
                },
            ]
        );
        assert_eq!(to_note_blocks(blocks, None, &[])[0].typed_at_s, None);
    }

    const ORIGIN_MS: i64 = 1_764_190_000_000;

    fn sleep(at_s: f64, slept_s: f64) -> Sleep {
        Sleep {
            at_s,
            slept_s,
            ended: false,
        }
    }

    #[test]
    fn without_sleeps_a_stamp_is_its_distance_from_the_origin() {
        assert_eq!(session_time_s(ORIGIN_MS + 12_500, ORIGIN_MS, &[]), 12.5);
    }

    #[test]
    fn a_stamp_after_a_sleep_loses_the_time_the_mac_slept() {
        let slept = [sleep(20.0, 95.0)];
        assert_eq!(session_time_s(ORIGIN_MS + 123_000, ORIGIN_MS, &slept), 28.0);
        assert_eq!(session_time_s(ORIGIN_MS + 19_000, ORIGIN_MS, &slept), 19.0);
    }

    #[test]
    fn a_stamp_inside_a_sleep_is_the_time_the_mac_fell_asleep() {
        let slept = [sleep(20.0, 95.0)];
        assert_eq!(session_time_s(ORIGIN_MS + 60_000, ORIGIN_MS, &slept), 20.0);
        assert_eq!(session_time_s(ORIGIN_MS + 114_999, ORIGIN_MS, &slept), 20.0);
    }

    #[test]
    fn a_second_sleep_starts_on_the_wall_clock_after_the_first_one() {
        let slept = [sleep(20.0, 95.0), sleep(30.0, 50.0)];
        let at = |wall_s: i64| session_time_s(ORIGIN_MS + wall_s * 1000, ORIGIN_MS, &slept);
        assert_eq!(
            [at(120), at(150), at(175), at(180)],
            [25.0, 30.0, 30.0, 35.0]
        );
    }

    #[test]
    fn only_timed_blocks_get_links_and_each_pair_appears_once() {
        let segments = [
            segment("s1", 1.0, 5.0),
            segment("s2", 11.0, 14.7),
            segment("s3", 16.5, 19.4),
        ];
        let blocks = [
            block("early", Some(12.4)),
            block("untimed", None),
            block("late", Some(17.0)),
        ];
        assert_eq!(
            link_blocks(&blocks, &segments, stub_policy),
            vec![
                link("early", "s1"),
                link("early", "s2"),
                link("late", "s1"),
                link("late", "s2"),
                link("late", "s3")
            ]
        );
    }
}
