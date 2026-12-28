//! Groups committed words into transcript segments (docs/architecture.md, "Transcript segmentation").

use std::collections::BTreeMap;

use crate::domain::{Segment, SegmentId, Track, Word};
use crate::speakers::SpokenWord;

pub const PAUSE_S: f64 = 1.0;
pub const SENTENCE_PAUSE_S: f64 = 0.4;
pub const MAX_SEGMENT_S: f64 = 30.0;
/// Parakeet can stretch the last word before a silence over that silence, mostly on a quiet track.
/// Real words in our recordings last at most 0.88 s; stretched ones lasted 1.44 s and 2.08 s.
const MAX_WORD_S: f64 = 1.0;
/// Word times arrive as two-decimal floats; `3.3 - 2.3` is `0.9999999999999998`, which is "1.0 s or more".
const EPS: f64 = 1e-6;

/// A segment before it has a stored id. `index` counts the segments of one track from 0, so
/// `(track, index)` names the same segment across updates.
#[derive(Debug, Clone, PartialEq)]
pub struct SegmentDraft {
    pub track: Track,
    pub index: u32,
    pub words: Vec<Word>,
    /// The speaker of the words whose speaker is known. A segment never holds two known speakers.
    pub speaker: Option<u8>,
    pub closed: bool,
}

impl SegmentDraft {
    pub fn start_s(&self) -> f64 {
        self.words.first().map_or(0.0, |w| w.s)
    }

    pub fn end_s(&self) -> f64 {
        self.words.last().map_or(0.0, spoken_end)
    }

    pub fn text(&self) -> String {
        self.words
            .iter()
            .map(|w| w.w.as_str())
            .collect::<Vec<_>>()
            .join(" ")
    }

    pub fn into_segment(self, id: SegmentId) -> Segment {
        Segment {
            id,
            track: self.track,
            start_s: self.start_s(),
            end_s: self.end_s(),
            text: self.text(),
            words: self.words,
            speaker: self.speaker,
            closed: self.closed,
        }
    }
}

#[derive(Debug, Default)]
struct TrackState {
    next_index: u32,
    open: Option<Vec<Word>>,
    /// The speaker of the open segment, from its first word with a known speaker.
    speaker: Option<u8>,
}

impl TrackState {
    fn close(&mut self, track: Track) -> Option<SegmentDraft> {
        let words = self.open.take()?;
        let closed = draft(track, self.next_index, words, self.speaker.take(), true);
        self.next_index += 1;
        Some(closed)
    }
}

#[derive(Debug, Default)]
pub struct Segmenter {
    tracks: BTreeMap<Track, TrackState>,
}

impl Segmenter {
    /// Appends committed words to `track`. Returns the final state of every segment they touched, in order:
    /// segments they closed, then the open segment if it changed. A word with a known speaker closes a
    /// segment of another known speaker. A word with no known speaker stays with the words before it.
    pub fn push(
        &mut self,
        track: Track,
        committed: impl IntoIterator<Item = impl Into<SpokenWord>>,
    ) -> Vec<SegmentDraft> {
        let state = self.tracks.entry(track).or_default();
        let mut changed = Vec::new();
        let mut pushed = false;
        for spoken in committed {
            let SpokenWord { word, speaker } = spoken.into();
            pushed = true;
            let other_speaker = matches!((state.speaker, speaker), (Some(a), Some(b)) if a != b);
            if state
                .open
                .as_ref()
                .is_some_and(|open| other_speaker || closes_before(open, &word))
            {
                changed.extend(state.close(track));
            }
            state.speaker = state.speaker.or(speaker);
            let open = state.open.get_or_insert_with(Vec::new);
            open.push(word);
            if span(open) + EPS >= MAX_SEGMENT_S {
                changed.extend(state.close(track));
            }
        }
        if let (Some(open), true) = (&state.open, pushed) {
            changed.push(draft(
                track,
                state.next_index,
                open.clone(),
                state.speaker,
                false,
            ));
        }
        changed
    }

    /// Closes the open segment of every track (the sidecar stopped).
    pub fn finish(&mut self) -> Vec<SegmentDraft> {
        let mut closed = Vec::new();
        for (&track, state) in &mut self.tracks {
            closed.extend(state.close(track));
        }
        closed
    }
}

/// Segments a complete word list of one track. Every returned segment is closed.
pub fn segment_all(
    track: Track,
    words: impl IntoIterator<Item = impl Into<SpokenWord>>,
) -> Vec<SegmentDraft> {
    let mut segmenter = Segmenter::default();
    let mut drafts: Vec<SegmentDraft> = segmenter
        .push(track, words)
        .into_iter()
        .filter(|d| d.closed)
        .collect();
    drafts.extend(segmenter.finish());
    drafts
}

fn closes_before(open: &[Word], next: &Word) -> bool {
    let Some(last) = open.last() else {
        return false;
    };
    let pause = next.s - spoken_end(last) + EPS;
    pause >= PAUSE_S || (ends_sentence(&last.w) && pause >= SENTENCE_PAUSE_S)
}

fn spoken_end(word: &Word) -> f64 {
    word.e.min(word.s + MAX_WORD_S)
}

fn ends_sentence(word: &str) -> bool {
    word.trim_end().ends_with(['.', '?', '!'])
}

fn span(words: &[Word]) -> f64 {
    match (words.first(), words.last()) {
        (Some(first), Some(last)) => spoken_end(last) - first.s,
        _ => 0.0,
    }
}

fn draft(
    track: Track,
    index: u32,
    words: Vec<Word>,
    speaker: Option<u8>,
    closed: bool,
) -> SegmentDraft {
    SegmentDraft {
        track,
        index,
        words,
        speaker,
        closed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(text: &str, s: f64, e: f64) -> Word {
        Word {
            w: text.into(),
            s,
            e,
            c: 0.9,
        }
    }

    fn summary(drafts: &[SegmentDraft]) -> Vec<(u32, String, f64, f64, bool)> {
        drafts
            .iter()
            .map(|d| (d.index, d.text(), d.start_s(), d.end_s(), d.closed))
            .collect()
    }

    fn by(speaker: Option<u8>, text: &str, s: f64, e: f64) -> SpokenWord {
        SpokenWord {
            word: w(text, s, e),
            speaker,
        }
    }

    #[test]
    fn a_word_of_another_known_speaker_closes_the_segment_with_no_pause() {
        let mut seg = Segmenter::default();
        let drafts = seg.push(
            Track::System,
            [
                by(Some(0), "Ship", 0.5, 0.8),
                by(None, "it", 0.8, 1.0),
                by(Some(0), "Friday.", 1.0, 1.5),
                by(Some(1), "Agreed.", 1.7, 2.2),
            ],
        );
        assert_eq!(
            drafts
                .iter()
                .map(|d| (d.index, d.speaker, d.text(), d.closed))
                .collect::<Vec<_>>(),
            vec![
                (0, Some(0), "Ship it Friday.".into(), true),
                (1, Some(1), "Agreed.".into(), false),
            ]
        );
    }

    #[test]
    fn words_with_no_known_speaker_stay_together_and_take_the_first_known_speaker() {
        let mut seg = Segmenter::default();
        let open = seg.push(Track::System, [by(None, "So", 0.5, 0.7)]);
        assert_eq!((open[0].speaker, open[0].closed), (None, false));

        let open = seg.push(
            Track::System,
            [by(None, "the", 0.7, 0.8), by(Some(2), "plan", 0.8, 1.1)],
        );
        assert_eq!(
            (open.len(), open[0].index, open[0].speaker, open[0].text()),
            (1, 0, Some(2), "So the plan".into())
        );
    }

    #[test]
    fn the_open_segment_grows_in_place_until_a_long_pause_closes_it() {
        let mut seg = Segmenter::default();
        assert_eq!(
            summary(&seg.push(Track::Mic, &[w("Can", 16.5, 16.73)])),
            vec![(0, "Can".into(), 16.5, 16.73, false)]
        );
        assert_eq!(
            summary(&seg.push(
                Track::Mic,
                &[w("someone", 16.8, 17.17), w("send", 17.25, 17.51)]
            )),
            vec![(0, "Can someone send".into(), 16.5, 17.51, false)]
        );
        assert_eq!(
            summary(&seg.push(Track::Mic, &[w("Later", 18.6, 18.9)])),
            vec![
                (0, "Can someone send".into(), 16.5, 17.51, true),
                (1, "Later".into(), 18.6, 18.9, false),
            ]
        );
    }

    #[test]
    fn a_sentence_end_closes_on_a_short_pause_but_not_on_a_tiny_one() {
        let mut seg = Segmenter::default();
        let drafts = seg.push(
            Track::System,
            &[
                w("Thanks", 1.0, 1.33),
                w("for", 1.41, 1.64),
                w("joining.", 1.72, 2.12),
                w("Let's", 2.2, 2.49),
                w("go.", 2.57, 2.9),
                w("Next", 3.3, 3.5),
            ],
        );
        assert_eq!(
            summary(&drafts),
            vec![
                (0, "Thanks for joining. Let's go.".into(), 1.0, 2.9, true),
                (1, "Next".into(), 3.3, 3.5, false),
            ]
        );
    }

    #[test]
    fn a_pause_without_a_sentence_end_must_reach_one_second() {
        let drafts = segment_all(
            Track::Mic,
            &[
                w("we", 1.0, 1.5),
                w("should", 2.4, 2.8),
                w("ship", 3.79, 4.0),
                w("it", 5.0, 5.2),
            ],
        );
        assert_eq!(
            summary(&drafts),
            vec![
                (0, "we should ship".into(), 1.0, 4.0, true),
                (1, "it".into(), 5.0, 5.2, true),
            ]
        );
    }

    #[test]
    fn a_word_stretched_over_a_silence_still_closes_its_segment() {
        let drafts = segment_all(
            Track::Mic,
            &[
                w("March", 4.08, 4.40),
                w("15.", 4.48, 6.56),
                w("We", 6.56, 6.80),
                w("have", 6.88, 7.04),
            ],
        );
        assert_eq!(
            summary(&drafts),
            vec![
                (0, "March 15.".into(), 4.08, 5.48, true),
                (1, "We have".into(), 6.56, 7.04, true),
            ]
        );
    }

    #[test]
    fn a_pause_of_exactly_one_second_closes_despite_float_error() {
        let drafts = segment_all(Track::Mic, &[w("one", 2.0, 2.3), w("two", 3.3, 3.6)]);
        assert_eq!(
            summary(&drafts),
            vec![
                (0, "one".into(), 2.0, 2.3, true),
                (1, "two".into(), 3.3, 3.6, true)
            ]
        );
    }

    #[test]
    fn a_segment_closes_when_it_reaches_thirty_seconds() {
        let words: Vec<Word> = (0..40).map(|i| w("la", i as f64, i as f64 + 0.8)).collect();
        let drafts = segment_all(Track::System, &words);
        assert_eq!(
            drafts
                .iter()
                .map(|d| (d.index, d.words.len(), d.start_s(), d.end_s()))
                .collect::<Vec<_>>(),
            vec![(0, 31, 0.0, 30.8), (1, 9, 31.0, 39.8)]
        );
    }

    #[test]
    fn tracks_segment_independently_and_finish_closes_every_open_segment() {
        let mut seg = Segmenter::default();
        seg.push(Track::Mic, &[w("Sure.", 6.2, 6.5)]);
        seg.push(Track::System, &[w("Agreed.", 6.4, 6.8)]);
        seg.push(Track::Mic, &[w("I", 6.58, 6.73)]);
        assert_eq!(
            seg.finish()
                .iter()
                .map(|d| (d.track, d.index, d.text(), d.closed))
                .collect::<Vec<_>>(),
            vec![
                (Track::Mic, 0, "Sure. I".to_string(), true),
                (Track::System, 0, "Agreed.".to_string(), true),
            ]
        );
        assert_eq!(seg.finish(), vec![]);
        assert_eq!(seg.push(Track::Mic, &[w("Again", 20.0, 20.3)])[0].index, 1);
    }

    #[test]
    fn pushing_no_words_changes_nothing() {
        let mut seg = Segmenter::default();
        seg.push(Track::Mic, &[w("Hi", 1.0, 1.2)]);
        assert_eq!(seg.push(Track::Mic, &[] as &[Word]), vec![]);
    }
}
