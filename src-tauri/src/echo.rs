//! Finds mic segments that are the meeting audio leaking from the speakers into the microphone.
//!
//! The system track is a clean reference: a mic segment whose words were also said on the system track at the
//! same moment is echo, not the user. Echo is derived on read, so a late system segment can still mark an
//! earlier mic segment, and nothing is deleted.

use std::collections::BTreeMap;

use crate::domain::{Segment, SegmentId, Track};

/// Mic segment id to the system segment it repeats.
pub type Echoes = BTreeMap<SegmentId, SegmentId>;

/// Speaker-to-mic delay plus the two tracks' independent ASR timing error.
const SAME_MOMENT_S: f64 = 1.0;
const MIN_WORDS: usize = 2;
/// Below this share the mic segment holds enough of the user's own words to keep.
const MIN_REPEATED_SHARE: f64 = 0.6;

pub fn find_echoes(segments: &[Segment]) -> Echoes {
    let mut reference: Vec<(f64, String, &SegmentId)> = segments
        .iter()
        .filter(|s| s.track == Track::System)
        .flat_map(|s| s.words.iter().map(move |w| (w.s, normalize(&w.w), &s.id)))
        .collect();
    reference.sort_by(|a, b| a.0.total_cmp(&b.0));

    let mut echoes = Echoes::new();
    for mic in segments
        .iter()
        .filter(|s| s.track == Track::Mic && s.words.len() >= MIN_WORDS)
    {
        let mut repeated: BTreeMap<&SegmentId, usize> = BTreeMap::new();
        for word in &mic.words {
            let text = normalize(&word.w);
            let from = reference.partition_point(|(s, _, _)| *s < word.s - SAME_MOMENT_S);
            let hit = reference[from..]
                .iter()
                .take_while(|(s, _, _)| *s <= word.s + SAME_MOMENT_S)
                .find(|(_, w, _)| *w == text);
            if let Some((_, _, id)) = hit {
                *repeated.entry(id).or_default() += 1;
            }
        }
        let total: usize = repeated.values().sum();
        if total as f64 >= MIN_REPEATED_SHARE * mic.words.len() as f64 {
            if let Some((id, _)) = repeated.into_iter().max_by_key(|(_, n)| *n) {
                echoes.insert(mic.id.clone(), id.clone());
            }
        }
    }
    echoes
}

fn normalize(word: &str) -> String {
    word.chars()
        .filter(|c| c.is_alphanumeric() || *c == '\'')
        .flat_map(char::to_lowercase)
        .collect()
}

/// The segments a note can cite: echo mic segments only repeat a system segment that is already there.
pub fn without_echoes(segments: Vec<Segment>) -> Vec<Segment> {
    let echoes = find_echoes(&segments);
    segments
        .into_iter()
        .filter(|s| !echoes.contains_key(&s.id))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{Track, Word};

    /// Words start at `start` and are 0.3 s apart.
    fn segment(id: &str, track: Track, start: f64, text: &str) -> Segment {
        let words: Vec<Word> = text
            .split(' ')
            .enumerate()
            .map(|(i, w)| Word {
                w: w.into(),
                s: start + 0.3 * i as f64,
                e: start + 0.3 * i as f64 + 0.25,
                c: 0.9,
            })
            .collect();
        Segment {
            id: SegmentId(id.into()),
            track,
            start_s: start,
            end_s: words.last().map_or(start, |w| w.e),
            text: text.into(),
            words,
            speaker: None,
            closed: true,
        }
    }

    fn echoes(pairs: &[(&str, &str)]) -> Echoes {
        pairs
            .iter()
            .map(|(m, s)| (SegmentId((*m).into()), SegmentId((*s).into())))
            .collect()
    }

    #[test]
    fn a_mic_segment_repeating_system_words_at_the_same_time_is_echo() {
        let segments = [
            segment(
                "sys",
                Track::System,
                6.0,
                "Can someone send the revised proposal by Friday?",
            ),
            segment(
                "mic",
                Track::Mic,
                6.2,
                "can someone send the revised proposal by Friday",
            ),
        ];
        assert_eq!(find_echoes(&segments), echoes(&[("mic", "sys")]));
    }

    #[test]
    fn the_same_words_at_another_time_are_the_user_quoting_not_echo() {
        let segments = [
            segment(
                "sys",
                Track::System,
                6.0,
                "Can someone send the revised proposal by Friday?",
            ),
            segment(
                "mic",
                Track::Mic,
                40.0,
                "Can someone send the revised proposal by Friday?",
            ),
        ];
        assert_eq!(find_echoes(&segments), echoes(&[]));
    }

    #[test]
    fn the_user_talking_over_the_meeting_keeps_their_segment() {
        let segments = [
            segment(
                "sys",
                Track::System,
                6.0,
                "Can someone send the revised proposal",
            ),
            segment(
                "mic",
                Track::Mic,
                6.0,
                "I will take that one and also draft the pricing page tonight okay",
            ),
        ];
        assert_eq!(find_echoes(&segments), echoes(&[]));
    }

    #[test]
    fn echo_picks_the_system_segment_with_the_most_matching_words() {
        let segments = [
            segment("sys1", Track::System, 1.0, "Thanks for joining everyone"),
            segment("sys2", Track::System, 2.5, "let's review the launch plan"),
            segment(
                "mic",
                Track::Mic,
                1.0,
                "Thanks for joining everyone let's review the launch plan",
            ),
        ];
        assert_eq!(find_echoes(&segments), echoes(&[("mic", "sys2")]));
    }

    #[test]
    fn a_one_word_mic_segment_is_never_called_echo() {
        let segments = [
            segment("sys", Track::System, 3.0, "Okay"),
            segment("mic", Track::Mic, 3.0, "Okay"),
        ];
        assert_eq!(find_echoes(&segments), echoes(&[]));
    }

    #[test]
    fn citable_segments_drop_echo_and_keep_order() {
        let segments = vec![
            segment(
                "sys",
                Track::System,
                6.0,
                "Can someone send the revised proposal by Friday?",
            ),
            segment(
                "mic",
                Track::Mic,
                6.2,
                "Can someone send the revised proposal by Friday?",
            ),
            segment("me", Track::Mic, 12.0, "I can send it tomorrow"),
        ];
        let ids: Vec<String> = without_echoes(segments)
            .into_iter()
            .map(|s| s.id.0)
            .collect();
        assert_eq!(ids, ["sys", "me"]);
    }
}
