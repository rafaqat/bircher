//! Gives each committed word of a track its speaker (docs/architecture.md, "Speakers").

use std::collections::VecDeque;

use std::collections::BTreeMap;

use crate::domain::{Participant, Segment, SpeakerSpan, Track, Word};

/// Parakeet word times run early against the audio. A word is compared with the speaker spans this much later.
/// Measured on two meetings of three voices: 0.25 s gives 1 and 0 wrong words of 287.
pub const WORD_SHIFT_S: f64 = 0.25;
/// Session seconds a committed word waits for the window it is in. After that it goes on without a speaker,
/// so a speaker model that is still in its download does not stop the transcript.
pub const MAX_WAIT_S: f64 = 5.0;
const EPS: f64 = 1e-6;

/// A committed word and the speaker slot that said it, when the speaker model knows.
#[derive(Debug, Clone, PartialEq)]
pub struct SpokenWord {
    pub word: Word,
    pub speaker: Option<u8>,
}

impl From<&Word> for SpokenWord {
    fn from(word: &Word) -> SpokenWord {
        SpokenWord {
            word: word.clone(),
            speaker: None,
        }
    }
}

impl From<SpokenWord> for Word {
    fn from(spoken: SpokenWord) -> Word {
        spoken.word
    }
}

/// The speaker spans of one track, from the `speakers` windows received so far.
#[derive(Debug, Default)]
pub struct SpeakerTimeline {
    spans: Vec<SpeakerSpan>,
    through_s: f64,
}

impl SpeakerTimeline {
    /// Adds the window that ends at `end_s`. The windows of a track arrive in time order.
    pub fn add(&mut self, end_s: f64, spans: &[SpeakerSpan]) {
        self.spans.extend_from_slice(spans);
        self.through_s = self.through_s.max(end_s);
    }

    /// True when every window that `word` can overlap is here.
    pub fn covers(&self, word: &Word) -> bool {
        word.e + WORD_SHIFT_S <= self.through_s + EPS
    }

    /// The speaker with the most speech during `word`. `None` when no speaker spoke then.
    pub fn speaker_of(&self, word: &Word) -> Option<u8> {
        let (start, end) = (word.s + WORD_SHIFT_S, word.e + WORD_SHIFT_S);
        let mut overlap = [0.0_f64; 256];
        // The windows come in time order and are a few seconds long, so a span that ended 60 s before the
        // word ends the search.
        for span in self
            .spans
            .iter()
            .rev()
            .take_while(|span| span.end + 60.0 > start)
        {
            overlap[usize::from(span.speaker)] +=
                (end.min(span.end) - start.max(span.start)).max(0.0);
        }
        (0..=u8::MAX)
            .filter(|&speaker| overlap[usize::from(speaker)] > 0.0)
            .max_by(|&a, &b| {
                overlap[usize::from(a)]
                    .total_cmp(&overlap[usize::from(b)])
                    .then(b.cmp(&a))
            })
    }

    pub fn label(&self, word: Word) -> SpokenWord {
        SpokenWord {
            speaker: self.speaker_of(&word),
            word,
        }
    }
}

/// The committed words of one track on their way to the segmenter. On a track with a speaker model, a word
/// waits until the model has reported the window the word is in. Words leave in the order they came.
#[derive(Debug, Default)]
pub struct SpeakerGate {
    timeline: SpeakerTimeline,
    /// Each word with the session time at which it came.
    waiting: VecDeque<(Word, f64)>,
    /// The sidecar said that this track gets `speakers` events, and has not said that they stopped.
    expects_windows: bool,
}

impl SpeakerGate {
    pub fn expect_windows(&mut self) {
        self.expects_windows = true;
    }

    /// No more windows come: the speaker model failed, or the capture ended. Returns the words that waited.
    pub fn give_up(&mut self, now_s: f64) -> Vec<SpokenWord> {
        self.expects_windows = false;
        self.release(now_s)
    }

    pub fn words(&mut self, words: Vec<Word>, now_s: f64) -> Vec<SpokenWord> {
        self.waiting.extend(words.into_iter().map(|w| (w, now_s)));
        self.release(now_s)
    }

    pub fn window(&mut self, end_s: f64, spans: &[SpeakerSpan], now_s: f64) -> Vec<SpokenWord> {
        self.timeline.add(end_s, spans);
        self.release(now_s)
    }

    /// The session clock moved to `now_s`. Returns the words that waited too long.
    pub fn clock(&mut self, now_s: f64) -> Vec<SpokenWord> {
        self.release(now_s)
    }

    /// The committed words that still wait, in order.
    pub fn waiting(&self) -> impl Iterator<Item = &Word> {
        self.waiting.iter().map(|(word, _)| word)
    }

    fn release(&mut self, now_s: f64) -> Vec<SpokenWord> {
        let mut released = Vec::new();
        while let Some((word, since_s)) = self.waiting.front() {
            let ready = !self.expects_windows
                || self.timeline.covers(word)
                || now_s - since_s + EPS >= MAX_WAIT_S;
            if !ready {
                break;
            }
            let (word, _) = self.waiting.pop_front().expect("front is some");
            released.push(self.timeline.label(word));
        }
        released
    }
}

/// The names of `old` for the speaker slots of `new`, a later transcript of the same audio. A name goes to
/// the slot that speaks for the longest time while its old slot speaks. Each name goes to one slot at most.
pub fn carry_names(
    old: &[Segment],
    old_names: &[Participant],
    new: &[Segment],
) -> Vec<Participant> {
    let mut shared: BTreeMap<(Track, u8, u8), f64> = BTreeMap::new();
    for a in old {
        let Some(from) = a.speaker.filter(|&speaker| {
            old_names
                .iter()
                .any(|p| (p.track, p.speaker) == (a.track, speaker))
        }) else {
            continue;
        };
        for b in new.iter().filter(|b| b.track == a.track) {
            let seconds = a.end_s.min(b.end_s) - a.start_s.max(b.start_s);
            if let (Some(to), true) = (b.speaker, seconds > 0.0) {
                *shared.entry((a.track, from, to)).or_default() += seconds;
            }
        }
    }
    let mut pairs: Vec<_> = shared.into_iter().collect();
    pairs.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    let mut carried: Vec<Participant> = Vec::new();
    let mut used: Vec<(Track, u8)> = Vec::new();
    for ((track, from, to), _) in pairs {
        if used.contains(&(track, from))
            || carried.iter().any(|p| (p.track, p.speaker) == (track, to))
        {
            continue;
        }
        let Some(name) = old_names
            .iter()
            .find(|p| (p.track, p.speaker) == (track, from))
        else {
            continue;
        };
        used.push((track, from));
        carried.push(Participant {
            track,
            speaker: to,
            name: name.name.clone(),
        });
    }
    carried.sort_by_key(|p| (p.track, p.speaker));
    carried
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

    fn span(speaker: u8, start: f64, end: f64) -> SpeakerSpan {
        SpeakerSpan {
            speaker,
            start,
            end,
        }
    }

    fn said(words: &[SpokenWord]) -> Vec<(&str, Option<u8>)> {
        words
            .iter()
            .map(|w| (w.word.w.as_str(), w.speaker))
            .collect()
    }

    #[test]
    fn a_word_gets_the_speaker_with_the_most_speech_in_its_shifted_time() {
        let mut timeline = SpeakerTimeline::default();
        timeline.add(2.0, &[span(0, 0.5, 1.3)]);
        timeline.add(4.0, &[span(1, 1.35, 2.9), span(0, 3.9, 4.0)]);

        // Shifted to 1.05-1.25: all of it is speaker 0.
        assert_eq!(timeline.speaker_of(&w("date.", 0.8, 1.0)), Some(0));
        // Shifted to 1.25-1.65: 0.05 s of speaker 0 and 0.3 s of speaker 1.
        assert_eq!(timeline.speaker_of(&w("Engineering", 1.0, 1.4)), Some(1));
        // Shifted to 3.25-3.55: nobody speaks.
        assert_eq!(timeline.speaker_of(&w("um", 3.0, 3.3)), None);
        // A span that goes on over two windows counts as one speaker.
        timeline.add(6.0, &[span(0, 4.0, 4.6)]);
        assert_eq!(timeline.speaker_of(&w("Then", 3.7, 4.2)), Some(0));
    }

    fn segment(track: Track, speaker: Option<u8>, start_s: f64, end_s: f64) -> Segment {
        Segment {
            id: crate::domain::SegmentId(format!("{start_s}")),
            track,
            start_s,
            end_s,
            text: String::new(),
            words: vec![],
            speaker,
            closed: true,
        }
    }

    fn named(speaker: u8, name: &str) -> Participant {
        Participant {
            track: Track::System,
            speaker,
            name: name.into(),
        }
    }

    #[test]
    fn a_name_goes_to_the_new_slot_that_speaks_longest_in_the_time_of_its_old_slot() {
        let old = [
            segment(Track::System, Some(0), 0.0, 10.0),
            segment(Track::System, Some(1), 10.0, 14.0),
            segment(Track::System, Some(2), 14.0, 20.0),
            segment(Track::Mic, None, 3.0, 5.0),
        ];
        let new = [
            // Slot 3 has 8 s of old slot 0. Slot 0 has 2 s of old slot 0 and all 4 s of old slot 1.
            segment(Track::System, Some(3), 0.0, 8.0),
            segment(Track::System, Some(0), 8.0, 14.0),
            segment(Track::System, None, 14.0, 20.0),
            segment(Track::Mic, None, 3.0, 5.0),
        ];
        let names = [named(0, "Ada"), named(1, "Grace"), named(2, "Edsger")];

        // Old slot 2 spoke only where the new transcript has no speaker, so its name is not carried.
        assert_eq!(
            carry_names(&old, &names, &new),
            vec![named(0, "Grace"), named(3, "Ada")]
        );
        // An old slot with no name carries nothing, and its time does not take a slot from another name.
        assert_eq!(carry_names(&old, &names[..1], &new), vec![named(3, "Ada")]);
    }

    #[test]
    fn without_a_speaker_model_words_pass_at_once_with_no_speaker() {
        let mut gate = SpeakerGate::default();
        let out = gate.words(vec![w("Hello", 1.0, 1.3), w("there.", 1.3, 1.6)], 2.0);
        assert_eq!(said(&out), vec![("Hello", None), ("there.", None)]);
        assert_eq!(gate.waiting().count(), 0);
    }

    #[test]
    fn a_word_waits_for_the_window_it_is_in_and_leaves_in_order() {
        let mut gate = SpeakerGate::default();
        gate.expect_windows();
        gate.window(2.0, &[span(0, 0.5, 2.0)], 3.0);

        // "launch" ends at 1.6 and is compared up to 1.85: the window to 2.0 covers it. "date." needs 2.25.
        let out = gate.words(vec![w("launch", 1.2, 1.6), w("date.", 1.7, 2.0)], 3.0);
        assert_eq!(said(&out), vec![("launch", Some(0))]);
        assert_eq!(
            gate.waiting().map(|w| w.w.as_str()).collect::<Vec<_>>(),
            vec!["date."]
        );

        // A later word is covered first, but it stays behind "date.".
        assert_eq!(gate.words(vec![w("Yes.", 2.6, 2.9)], 3.5), vec![]);
        let out = gate.window(4.0, &[span(0, 2.0, 2.3), span(1, 2.8, 3.4)], 4.9);
        assert_eq!(said(&out), vec![("date.", Some(0)), ("Yes.", Some(1))]);
    }

    #[test]
    fn a_word_that_waited_five_seconds_goes_on_without_its_window() {
        let mut gate = SpeakerGate::default();
        gate.expect_windows();
        assert_eq!(gate.words(vec![w("Hello", 1.0, 1.3)], 6.0), vec![]);
        assert_eq!(gate.clock(10.9), vec![]);
        assert_eq!(said(&gate.clock(11.0)), vec![("Hello", None)]);
    }

    #[test]
    fn when_the_speaker_model_stops_the_waiting_words_go_on_and_later_words_do_not_wait() {
        let mut gate = SpeakerGate::default();
        gate.expect_windows();
        gate.window(2.0, &[span(2, 1.0, 2.0)], 2.5);
        gate.words(vec![w("one", 1.2, 1.5), w("two", 2.4, 2.7)], 3.0);

        assert_eq!(said(&gate.give_up(3.1)), vec![("two", None)]);
        let out = gate.words(vec![w("three", 3.0, 3.3)], 3.5);
        assert_eq!(said(&out), vec![("three", None)]);
    }
}
