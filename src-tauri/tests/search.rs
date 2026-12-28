//! The search over all meetings: what the index holds after each change of a meeting, and how many of the
//! labelled queries in `fixtures/search/queries.tsv` find their line.

use std::collections::BTreeMap;
use std::path::Path;

use bircher_lib::domain::*;
use bircher_lib::keys::DataKey;
use bircher_lib::search::{self, expression, Vector, Words, VECTOR_DIMS};
use bircher_lib::store::{GeneratedTarget, Store, Within};
use serde_json::json;

fn stopped(id: &str, title: &str) -> Meeting {
    Meeting {
        id: MeetingId(id.into()),
        title: title.into(),
        created_at_ms: 1,
        started_at_ms: Some(1_764_190_000_000),
        ended_at_ms: Some(1_764_190_040_000),
        timezone: "UTC".into(),
        state: MeetingState::Stopped,
        audio_dir: String::new(),
        recording_mode: None,
        audio: MeetingAudio::None,
        capture_scope: None,
        program_access: false,
    }
}

fn segment(id: &str, track: Track, start_s: f64, text: &str) -> Segment {
    Segment {
        id: SegmentId(id.into()),
        track,
        start_s,
        end_s: start_s + 2.0,
        text: text.into(),
        words: vec![],
        speaker: None,
        closed: true,
    }
}

fn note(block: &str, text: &str) -> NoteBlock {
    NoteBlock {
        block_id: BlockId(block.into()),
        typed_at_s: None,
        text: text.into(),
    }
}

/// (meeting, kind, reference, the text of the snippet) of each hit.
fn found(store: &mut Store, query: &str) -> Vec<(String, SearchKind, Option<String>, String)> {
    search::search(store, query, 10)
        .unwrap()
        .into_iter()
        .map(|hit| {
            let text: String = hit.snippet.iter().map(|part| part.text.as_str()).collect();
            (hit.meeting_id.0, hit.kind, hit.reference, text)
        })
        .collect()
}

/// The kind, the reference, the start and the speaker of a hit.
type Shown<'a> = (SearchKind, Option<&'a str>, Option<f64>, Option<&'a str>);

#[test]
fn a_search_finds_titles_segments_typed_notes_and_the_enhanced_note() {
    let mut store = Store::open_in_memory().unwrap();
    let m = stopped("m1", "Platform standup");
    store.insert_meeting(&m).unwrap();
    let revision = store
        .insert_revision(&m.id, RevisionSource::Live, None, 1)
        .unwrap();
    let segments = [
        segment(
            "s1",
            Track::System,
            4.0,
            "The certificate for staging expired.",
        ),
        segment(
            "s2",
            Track::Mic,
            9.0,
            "I'll renew the staging certificate today.",
        ),
    ];
    store.upsert_segments(revision, &segments).unwrap();
    let lena = Participant {
        track: Track::System,
        speaker: 0,
        name: "Lena".into(),
    };
    store.set_participants(revision, &[lena]).unwrap();
    store
        .save_notes(
            &m.id,
            &json!({}),
            &[note("b1", "Ask Omar about the dashboards")],
            &[],
            2,
        )
        .unwrap();
    let job = store.enqueue_job(&m.id, JobKind::Enhance, 3).unwrap();
    store
        .save_generated_note(
            &m.id,
            GeneratedTarget::Job(job.id, bircher_lib::templates::TemplateId::Meeting),
            &json!({}),
            &[note("e_1", "Renew the certificate. (You)")],
            &[],
            3,
        )
        .unwrap();

    let hits = search::search(&mut store, "certificates", 10).unwrap();
    let shown: Vec<Shown> = hits
        .iter()
        .map(|hit| {
            (
                hit.kind,
                hit.reference.as_deref(),
                hit.start_s,
                hit.who.as_deref(),
            )
        })
        .collect();
    assert!(
        shown.contains(&(SearchKind::Segment, Some("s1"), Some(4.0), Some("Them"))),
        "{shown:?}"
    );
    assert!(
        shown.contains(&(SearchKind::Segment, Some("s2"), Some(9.0), Some("You"))),
        "{shown:?}"
    );
    assert!(
        shown.contains(&(SearchKind::Enhanced, Some("e_1"), None, None)),
        "{shown:?}"
    );
    let first = &hits[0];
    assert_eq!(
        (
            first.meeting_id.0.as_str(),
            first.meeting_title.as_str(),
            first.meeting_at_ms
        ),
        ("m1", "Platform standup", 1_764_190_000_000)
    );
    // The word of the query is a part of its own in the snippet.
    assert!(
        first
            .snippet
            .iter()
            .any(|part| part.hit && part.text.to_lowercase() == "certificate"),
        "{:?}",
        first.snippet
    );

    assert_eq!(
        found(&mut store, "standup"),
        [(
            "m1".to_string(),
            SearchKind::Title,
            None,
            "Platform standup".to_string()
        )]
    );
    assert_eq!(
        found(&mut store, "dashboards"),
        [(
            "m1".to_string(),
            SearchKind::Note,
            Some("b1".to_string()),
            "Ask Omar about the dashboards".to_string()
        )]
    );
    // The texts with all the words come first. A text with some of the words says so.
    let both = search::search(&mut store, "staging certificate", 10).unwrap();
    let order: Vec<(Option<&str>, Match)> = both
        .iter()
        .map(|hit| (hit.reference.as_deref(), hit.matched))
        .collect();
    assert_eq!(order.len(), 3, "{order:?}");
    assert!(
        order[..2].iter().all(|(_, m)| *m == Match::AllWords),
        "{order:?}"
    );
    assert_eq!(order[2], (Some("e_1"), Match::SomeWords));
    let some = search::search(&mut store, "staging kubernetes", 10).unwrap();
    assert_eq!(some.len(), 2);
    assert!(some.iter().all(|hit| hit.matched == Match::SomeWords));

    // The start of a word that the user types.
    assert_eq!(found(&mut store, "dashb").len(), 1);
    // The characters of the FTS5 syntax in a query are not an error.
    assert_eq!(found(&mut store, "\"staging OR (").len(), 2);
    assert_eq!(found(&mut store, " ?! "), []);
    assert_eq!(found(&mut store, "kubernetes"), []);
}

#[test]
fn the_index_follows_each_change_of_a_meeting() {
    let mut store = Store::open_in_memory().unwrap();
    let m = stopped("m1", "Vendor call");
    store.insert_meeting(&m).unwrap();
    let other = stopped("m2", "Hiring debrief");
    store.insert_meeting(&other).unwrap();
    let live = store
        .insert_revision(&m.id, RevisionSource::Live, None, 1)
        .unwrap();
    store
        .upsert_segments(
            live,
            &[segment("s1", Track::System, 1.0, "No depot in the north.")],
        )
        .unwrap();
    assert_eq!(found(&mut store, "depot").len(), 1);

    // The words of a segment change while the recording runs.
    store
        .upsert_segments(
            live,
            &[segment(
                "s1",
                Track::System,
                1.0,
                "No warehouse in the north.",
            )],
        )
        .unwrap();
    assert_eq!(found(&mut store, "depot"), []);
    assert_eq!(found(&mut store, "warehouse").len(), 1);

    // A rebuild of the transcript: the old revision is not in the index.
    store
        .insert_batch_revision(
            &m.id,
            None,
            &[segment(
                "r1",
                Track::System,
                1.0,
                "No storage site in the north.",
            )],
            &[],
            5,
        )
        .unwrap();
    assert_eq!(found(&mut store, "warehouse"), []);
    assert_eq!(found(&mut store, "storage")[0].2.as_deref(), Some("r1"));

    // A name for the speaker.
    let latest = store.latest_revision(&m.id).unwrap().unwrap();
    let named = Participant {
        track: Track::System,
        speaker: 0,
        name: "Dana".into(),
    };
    let mut with_slot = segment("r1", Track::System, 1.0, "No storage site in the north.");
    with_slot.speaker = Some(0);
    store.upsert_segments(latest.id, &[with_slot]).unwrap();
    store.set_participants(latest.id, &[named]).unwrap();
    let hit = &search::search(&mut store, "storage", 10).unwrap()[0];
    assert_eq!(hit.who.as_deref(), Some("Dana"));

    // Only the latest typed notes.
    store
        .save_notes(
            &m.id,
            &json!({}),
            &[note("b1", "pilot in two cities")],
            &[],
            6,
        )
        .unwrap();
    assert_eq!(found(&mut store, "pilot").len(), 1);
    store
        .save_notes(
            &m.id,
            &json!({}),
            &[note("b1", "trial in two cities")],
            &[],
            7,
        )
        .unwrap();
    assert_eq!(found(&mut store, "pilot"), []);
    assert_eq!(found(&mut store, "trial").len(), 1);

    // A new title.
    store.rename_meeting(&m.id, "Logistics provider").unwrap();
    assert_eq!(found(&mut store, "vendor"), []);
    assert_eq!(found(&mut store, "logistics").len(), 1);

    // A deleted meeting. The other meeting stays.
    store.delete_meeting(&m.id).unwrap();
    assert_eq!(found(&mut store, "storage north trial logistics"), []);
    assert_eq!(found(&mut store, "hiring").len(), 1);
    assert_eq!(store.stale_search_meetings().unwrap(), vec![]);
}

/// A vector that points along the first two axes.
fn vector(x: f32, y: f32) -> Vector {
    let mut embedding = vec![0.0; VECTOR_DIMS];
    embedding[0] = x;
    embedding[1] = y;
    Vector::of(&embedding).unwrap()
}

/// Gives each text of the meeting that has no vector the vector that `of` gives for its text.
fn give_vectors(store: &mut Store, meeting: &MeetingId, of: impl Fn(&str) -> Option<Vector>) {
    let vectors: Vec<(i64, Vec<u8>)> = store
        .texts_without_vector(meeting, 100)
        .unwrap()
        .into_iter()
        .filter_map(|(row, text)| Some((row, of(&text)?.bytes())))
        .collect();
    store.set_vectors(&vectors).unwrap();
}

#[test]
fn a_text_keeps_its_vector_when_the_index_is_written_again() {
    let mut store = Store::open_in_memory().unwrap();
    let m = stopped("m1", "Vendor call");
    store.insert_meeting(&m).unwrap();
    let revision = store
        .insert_revision(&m.id, RevisionSource::Live, None, 1)
        .unwrap();
    let first = segment("s1", Track::System, 1.0, "No depot in the north.");
    let second = segment("s2", Track::Mic, 5.0, "We start with a pilot.");
    store.upsert_segments(revision, &[first, second]).unwrap();
    search::refresh(&mut store).unwrap();
    assert_eq!(store.vector_counts(&m.id).unwrap(), (0, 3));
    assert_eq!(
        store.meetings_without_vectors().unwrap(),
        std::slice::from_ref(&m.id)
    );
    give_vectors(&mut store, &m.id, |_| Some(vector(1.0, 0.0)));
    assert_eq!(store.vector_counts(&m.id).unwrap(), (3, 3));
    assert_eq!(store.meetings_without_vectors().unwrap(), []);

    // One text changes and one text is new. The title and the other segment keep their vectors.
    store
        .upsert_segments(
            revision,
            &[
                segment("s2", Track::Mic, 5.0, "We start with a trial."),
                segment("s3", Track::System, 9.0, "Two cities."),
            ],
        )
        .unwrap();
    search::refresh(&mut store).unwrap();
    assert_eq!(store.vector_counts(&m.id).unwrap(), (2, 4));
    let unread: Vec<String> = store
        .texts_without_vector(&m.id, 100)
        .unwrap()
        .into_iter()
        .map(|(_, text)| text)
        .collect();
    assert_eq!(unread, ["We start with a trial.", "Two cities."]);
    assert_eq!(found(&mut store, "pilot"), []);

    // The vectors of another model cannot stay. The same model changes nothing.
    store.use_vector_model("model-a").unwrap();
    assert_eq!(store.vector_counts(&m.id).unwrap(), (0, 4));
    give_vectors(&mut store, &m.id, |_| Some(vector(1.0, 0.0)));
    store.use_vector_model("model-a").unwrap();
    assert_eq!(store.vector_counts(&m.id).unwrap(), (4, 4));
    store.use_vector_model("model-b").unwrap();
    assert_eq!(store.vector_counts(&m.id).unwrap(), (0, 4));
    assert_eq!(store.vector_model().unwrap().as_deref(), Some("model-b"));

    // A vector for a row that left the index goes nowhere.
    store.set_vectors(&[(9_999, vec![1; VECTOR_DIMS])]).unwrap();
    assert_eq!(store.vector_counts(&m.id).unwrap(), (0, 4));
}

#[test]
fn the_search_with_meaning_gives_the_texts_with_all_the_words_and_then_a_few_related_texts() {
    let mut store = Store::open_in_memory().unwrap();
    let m = stopped("m1", "Budget");
    store.insert_meeting(&m).unwrap();
    let revision = store
        .insert_revision(&m.id, RevisionSource::Live, None, 1)
        .unwrap();
    // Line 0 is the nearest to the query, line 19 the farthest. Lines 3 and 15 have the word of the query.
    let segments: Vec<Segment> = (0..20)
        .map(|n| {
            let text = match n {
                3 | 15 => format!("Line {n} is about the invoice."),
                _ => format!("Line {n} is about other work."),
            };
            segment(&format!("s{n:02}"), Track::System, n as f64, &text)
        })
        .collect();
    store.upsert_segments(revision, &segments).unwrap();
    search::refresh(&mut store).unwrap();
    give_vectors(&mut store, &m.id, |text| {
        let n: f32 = text.split(' ').nth(1)?.parse().ok()?;
        Some(vector(1.0, n / 10.0))
    });

    let hits = search::with_meaning(&mut store, "invoices", &vector(1.0, 0.0), 30).unwrap();
    let found: Vec<(&str, Match)> = hits
        .iter()
        .map(|hit| (hit.reference.as_deref().unwrap(), hit.matched))
        .collect();
    let related = [
        "s00", "s01", "s02", "s04", "s05", "s06", "s07", "s08", "s09", "s10", "s11", "s12",
    ];
    assert_eq!(related.len(), search::MEANING_HITS);
    let mut expected = vec![("s03", Match::AllWords), ("s15", Match::AllWords)];
    expected.extend(related.map(|id| (id, Match::Meaning)));
    assert_eq!(found, expected);

    // The limit of the caller counts for the two groups together.
    let hits = search::with_meaning(&mut store, "invoices", &vector(1.0, 0.0), 3).unwrap();
    let found: Vec<&str> = hits
        .iter()
        .map(|hit| hit.reference.as_deref().unwrap())
        .collect();
    assert_eq!(found, ["s03", "s15", "s00"]);
}

#[test]
fn the_search_by_meaning_gives_the_nearest_texts_first() {
    let mut store = Store::open_in_memory().unwrap();
    let m = stopped("m1", "Budget");
    store.insert_meeting(&m).unwrap();
    let revision = store
        .insert_revision(&m.id, RevisionSource::Live, None, 1)
        .unwrap();
    let long = vec!["cloud"; 40].join(" ");
    store
        .upsert_segments(
            revision,
            &[
                segment("far", Track::System, 1.0, "And the offsite?"),
                segment("near", Track::Mic, 5.0, &long),
                segment(
                    "nearest",
                    Track::System,
                    9.0,
                    "The cloud bill went up again.",
                ),
                segment("unread", Track::System, 12.0, "No vector yet."),
            ],
        )
        .unwrap();
    search::refresh(&mut store).unwrap();
    give_vectors(&mut store, &m.id, |text| match text {
        "And the offsite?" => Some(vector(0.0, 1.0)),
        "The cloud bill went up again." => Some(vector(1.0, 0.0)),
        text if text.starts_with("cloud") => Some(vector(0.8, 0.6)),
        _ => None,
    });

    let hits = search::by_meaning(&mut store, &vector(1.0, 0.1), 10).unwrap();
    let order: Vec<&str> = hits
        .iter()
        .map(|hit| hit.reference.as_deref().unwrap())
        .collect();
    assert_eq!(order, ["nearest", "near", "far"]);
    assert!(hits.iter().all(|hit| hit.matched == Match::Meaning));
    let nearest = &hits[0];
    assert_eq!(
        (nearest.kind, nearest.start_s, nearest.who.as_deref()),
        (SearchKind::Segment, Some(9.0), Some("Them"))
    );
    assert_eq!(
        nearest.snippet,
        [SnippetPart {
            text: "The cloud bill went up again.".into(),
            hit: false
        }]
    );
    // A long text shows its first words.
    assert!(hits[1].snippet[0].text.ends_with("cloud …"));

    let two = search::by_meaning(&mut store, &vector(0.0, 1.0), 2).unwrap();
    let order: Vec<&str> = two
        .iter()
        .map(|hit| hit.reference.as_deref().unwrap())
        .collect();
    assert_eq!(order, ["far", "near"]);

    // A text that left the meeting is not a hit.
    let rebuilt = [segment("b1", Track::Mic, 1.0, "New words.")];
    store
        .insert_batch_revision(&m.id, None, &rebuilt, &[], 5)
        .unwrap();
    assert_eq!(
        search::by_meaning(&mut store, &vector(1.0, 0.0), 10).unwrap(),
        []
    );
}

#[test]
fn a_mic_segment_that_repeats_the_speakers_is_not_a_second_hit() {
    let mut store = Store::open_in_memory().unwrap();
    let m = stopped("m1", "Call");
    store.insert_meeting(&m).unwrap();
    let revision = store
        .insert_revision(&m.id, RevisionSource::Live, None, 1)
        .unwrap();
    let said = "Our procurement deadline is June 30 this year.";
    // The echo check compares the times of the words.
    let with_words = |id: &str, track, start_s: f64| {
        let mut spoken = segment(id, track, start_s, said);
        spoken.words = said
            .split_whitespace()
            .enumerate()
            .map(|(i, word)| Word {
                w: word.into(),
                s: start_s + i as f64 * 0.3,
                e: start_s + i as f64 * 0.3 + 0.25,
                c: 1.0,
            })
            .collect();
        spoken
    };
    store
        .upsert_segments(
            revision,
            &[
                with_words("sys", Track::System, 10.0),
                with_words("mic", Track::Mic, 10.3),
            ],
        )
        .unwrap();
    let hits = found(&mut store, "procurement");
    assert_eq!(hits.len(), 1, "{hits:?}");
    assert_eq!(hits[0].2.as_deref(), Some("sys"));
}

#[test]
fn the_database_file_holds_no_plain_word_of_the_index() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("bircher.db");
    let mut store = Store::open(&path, &DataKey::generate().unwrap()).unwrap();
    let m = stopped("m1", "Zanzibar planning");
    store.insert_meeting(&m).unwrap();
    let revision = store
        .insert_revision(&m.id, RevisionSource::Live, None, 1)
        .unwrap();
    store
        .upsert_segments(
            revision,
            &[segment(
                "s1",
                Track::Mic,
                1.0,
                "The xylophone budget is approved.",
            )],
        )
        .unwrap();
    assert_eq!(found(&mut store, "xylophone").len(), 1);
    store.checkpoint().unwrap();
    drop(store);
    for entry in std::fs::read_dir(dir.path()).unwrap() {
        let bytes = std::fs::read(entry.unwrap().path()).unwrap();
        for word in ["xylophone", "xylophon", "Zanzibar", "zanzibar"] {
            assert!(
                !bytes.windows(word.len()).any(|w| w == word.as_bytes()),
                "the file holds `{word}`"
            );
        }
    }
}

/// Prints the time of the first search after an update of the app (each meeting is stale) and of the next
/// searches. `BIRCHER_SEARCH_MEETINGS` gives the number of meetings (default 100), each with 300 lines.
#[test]
#[ignore = "a measure, not a check: run it by name with --nocapture"]
fn the_time_of_a_search_over_many_meetings() {
    let meetings: usize = std::env::var("BIRCHER_SEARCH_MEETINGS")
        .ok()
        .and_then(|n| n.parse().ok())
        .unwrap_or(100);
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(
        &dir.path().join("bircher.db"),
        &DataKey::generate().unwrap(),
    )
    .unwrap();
    let source = fixture_meetings(&mut Store::open_in_memory().unwrap());
    let lines: Vec<&str> = source
        .values()
        .flatten()
        .map(|(_, text)| text.as_str())
        .collect();
    for n in 0..meetings {
        let m = stopped(&format!("m{n}"), &format!("Meeting {n}"));
        store.insert_meeting(&m).unwrap();
        let revision = store
            .insert_revision(&m.id, RevisionSource::Live, None, 1)
            .unwrap();
        let segments: Vec<Segment> = (0..300)
            .map(|i| {
                let text = lines[(n * 7 + i) % lines.len()];
                let track = if i % 3 == 0 {
                    Track::Mic
                } else {
                    Track::System
                };
                segment(&format!("m{n}_{i}"), track, i as f64 * 6.0, text)
            })
            .collect();
        store.upsert_segments(revision, &segments).unwrap();
    }
    let timed = |store: &mut Store, query: &str| {
        let start = std::time::Instant::now();
        let hits = search::search(store, query, 30).unwrap().len();
        (start.elapsed(), hits)
    };
    let (first, hits) = timed(&mut store, "staging certificate");
    println!("{meetings} meetings, {} lines", meetings * 300);
    println!("first search (writes the index): {first:?}, {hits} hits");
    for query in [
        "staging certificate",
        "pricing",
        "who owns the launch date",
        "cert",
    ] {
        let (next, hits) = timed(&mut store, query);
        println!("`{query}`: {next:?}, {hits} hits");
    }
    // One meeting changed, as during a recording.
    let revision = store
        .latest_revision(&MeetingId("m0".into()))
        .unwrap()
        .unwrap();
    store
        .upsert_segments(
            revision.id,
            &[segment(
                "m0_new",
                Track::Mic,
                2000.0,
                "A new line about pricing.",
            )],
        )
        .unwrap();
    let (after_change, _) = timed(&mut store, "pricing");
    println!("search after a change of one meeting: {after_change:?}");

    // Each text gets a vector. The numbers have no meaning: the time does not depend on them.
    for n in 0..meetings {
        let id = MeetingId(format!("m{n}"));
        let vectors: Vec<(i64, Vec<u8>)> = store
            .texts_without_vector(&id, 1000)
            .unwrap()
            .into_iter()
            .map(|(row, _)| {
                let bytes = (0..VECTOR_DIMS).map(|i| (row as usize * 31 + i * 7) as u8);
                (row, bytes.collect())
            })
            .collect();
        store.set_vectors(&vectors).unwrap();
    }
    let query = vector(0.6, 0.8);
    for _ in 0..3 {
        let start = std::time::Instant::now();
        let hits = search::by_meaning(&mut store, &query, 30).unwrap().len();
        let took = start.elapsed();
        let count = store.vectors(None).unwrap().len();
        println!("search by meaning over {count} vectors: {took:?}, {hits} hits");
    }
}

/// The meetings of `fixtures/facts`, all but the long one. A segment has the id `<meeting>_<line>`, where
/// `line` is the number of the line in the file. A `note:` line is a block of the typed notes.
fn fixture_meetings(store: &mut Store) -> BTreeMap<String, Vec<(String, String)>> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../fixtures/facts");
    let mut files: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|e| e == "txt"))
        .filter(|path| !path.ends_with("long-all-hands.txt"))
        .collect();
    files.sort();
    let mut lines_of = BTreeMap::new();
    for file in files {
        let name = file.file_stem().unwrap().to_str().unwrap().to_string();
        let text = std::fs::read_to_string(&file).unwrap();
        let (body, _) = text.split_once("== gold\n").unwrap();
        let mut rows = body.lines();
        let title = rows.next().unwrap().trim_start_matches("# ");
        let m = stopped(&name, title);
        store.insert_meeting(&m).unwrap();
        let revision = store
            .insert_revision(&m.id, RevisionSource::Live, None, 1)
            .unwrap();
        let (mut segments, mut notes, mut names, mut lines) = (vec![], vec![], vec![], vec![]);
        for (index, raw) in rows.enumerate() {
            let line = match raw.strip_prefix('{') {
                Some(marked) => marked.split_once("} ").unwrap().1,
                None => raw,
            };
            let Some((who, said)) = line.split_once(": ") else {
                continue;
            };
            let id = format!("{name}_{}", index + 2);
            lines.push((id.clone(), said.to_string()));
            if who == "note" {
                notes.push(note(&id, said));
                continue;
            }
            let mut spoken = segment(&id, Track::Mic, index as f64 * 5.0, said);
            if who != "You" {
                let slot = names.iter().position(|n| *n == who).unwrap_or_else(|| {
                    names.push(who);
                    names.len() - 1
                });
                spoken.track = Track::System;
                spoken.speaker = Some(slot as u8);
            }
            segments.push(spoken);
        }
        store.upsert_segments(revision, &segments).unwrap();
        let participants: Vec<Participant> = names
            .iter()
            .enumerate()
            .map(|(slot, name)| Participant {
                track: Track::System,
                speaker: slot as u8,
                name: name.to_string(),
            })
            .collect();
        store.set_participants(revision, &participants).unwrap();
        if !notes.is_empty() {
            store.save_notes(&m.id, &json!({}), &notes, &[], 2).unwrap();
        }
        lines_of.insert(name, lines);
    }
    lines_of
}

struct Query {
    kind: String,
    text: String,
    /// The ids of the gold lines.
    gold: Vec<String>,
}

fn labelled_queries(lines_of: &BTreeMap<String, Vec<(String, String)>>) -> Vec<Query> {
    let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("../fixtures/search/queries.tsv");
    std::fs::read_to_string(file)
        .unwrap()
        .lines()
        .filter(|row| !row.starts_with('#') && !row.trim().is_empty())
        .map(|row| {
            let fields: Vec<&str> = row.split('\t').collect();
            assert_eq!(fields.len(), 3, "{row}");
            let gold = fields[2]
                .split(" | ")
                .filter(|label| *label != "-")
                .map(|label| {
                    let (meeting, words) = label.split_once(": ").unwrap();
                    let with: Vec<&(String, String)> = lines_of[meeting]
                        .iter()
                        .filter(|(_, text)| text.contains(words))
                        .collect();
                    assert_eq!(with.len(), 1, "`{label}` must be in one line");
                    with[0].0.clone()
                })
                .collect();
            Query {
                kind: fields[0].into(),
                text: fields[1].into(),
                gold,
            }
        })
        .collect()
}

/// For each kind of query: how many queries, how many have a gold line as the first hit, and how many have
/// one in the first five hits.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
struct Score {
    queries: u32,
    first: u32,
    in_five: u32,
}

#[test]
fn the_labelled_queries_find_their_lines() {
    let mut store = Store::open_in_memory().unwrap();
    let lines_of = fixture_meetings(&mut store);
    let queries = labelled_queries(&lines_of);
    search::refresh(&mut store).unwrap();

    // Three ways to use the words of a query: all words, any word, and what the app does (the texts with all
    // words, then the texts with any word).
    let ranked = |store: &mut Store, query: &str, way: &str| -> Vec<Option<String>> {
        match way {
            "app" => search::search(store, query, 5)
                .unwrap()
                .into_iter()
                .map(|hit| hit.reference)
                .collect(),
            _ => {
                let how = if way == "all" { Words::All } else { Words::Any };
                store
                    .search_texts(&expression(query, how).unwrap(), Within::All, 5)
                    .unwrap()
                    .into_iter()
                    .map(|row| row.reference)
                    .collect()
            }
        }
    };
    let mut scores: BTreeMap<(&str, String), Score> = BTreeMap::new();
    let mut misses = vec![];
    for way in ["all", "any", "app"] {
        for query in queries.iter().filter(|q| q.kind != "none") {
            let hits = ranked(&mut store, &query.text, way);
            let is_gold =
                |hit: &Option<String>| hit.as_ref().is_some_and(|id| query.gold.contains(id));
            let score = scores.entry((way, query.kind.clone())).or_default();
            score.queries += 1;
            score.first += hits.first().is_some_and(is_gold) as u32;
            score.in_five += hits.iter().any(is_gold) as u32;
            if way == "app" && !hits.first().is_some_and(is_gold) {
                let place = match hits.iter().position(is_gold) {
                    Some(at) => format!("hit {}", at + 1),
                    None => "not in the first five".into(),
                };
                misses.push(format!("{}: {} ({place})", query.kind, query.text));
            }
        }
    }
    println!(
        "{:<6} {:<11} {:>7} {:>7} {:>9}",
        "words", "kind", "queries", "first", "in five"
    );
    for ((way, kind), score) in &scores {
        println!(
            "{way:<6} {kind:<11} {:>7} {:>7} {:>9}",
            score.queries, score.first, score.in_five
        );
    }
    println!("the first hit of the app is not a gold line:");
    for miss in &misses {
        println!("  {miss}");
    }
    // A topic that no meeting has: the app shows no text as a text with all the words. The second number is
    // how many of these queries show texts with some of the words.
    let nothing: Vec<&Query> = queries.iter().filter(|q| q.kind == "none").collect();
    let (mut empty, mut with_some) = (0, 0);
    for query in &nothing {
        let hits = search::search(&mut store, &query.text, 5).unwrap();
        empty += hits.iter().all(|hit| hit.matched == Match::SomeWords) as usize;
        with_some += !hits.is_empty() as usize;
    }
    println!(
        "{empty} of {} queries of kind `none` have no text with all their words; {with_some} show texts with some of the words",
        nothing.len()
    );

    let app = |kind: &str| scores[&("app", kind.to_string())];
    assert_eq!(empty, nothing.len());
    assert_eq!(app("keyword"), EXPECTED_KEYWORD, "keyword");
    assert_eq!(app("inflected"), EXPECTED_INFLECTED, "inflected");
    assert_eq!(app("paraphrase"), EXPECTED_PARAPHRASE, "paraphrase");
}

struct NoEvents;

impl bircher_lib::events::EventSink for NoEvents {
    fn emit(&self, _: bircher_lib::events::CoreEvent) {}
}

/// The labelled queries with the real search model: the `embed` job reads the fixture meetings, and each
/// query goes through `search::with_meaning`. It needs the model in the models folder (`BIRCHER_MODELS_DIR`
/// names another folder) and the llama-server of the app. It takes about 20 s.
#[test]
#[ignore = "needs the search model and llama-server"]
fn the_labelled_queries_find_their_lines_with_the_search_model() {
    use bircher_lib::embed::{Embedder, Indexer};
    use bircher_lib::jobs::{JobHandler, Jobs};
    use bircher_lib::llm::{Llm, LlmCommand};
    use bircher_lib::models::{self, ModelSpec, ModelStore};
    use bircher_lib::scheduler::Scheduler;
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    let store = Arc::new(Mutex::new(Store::open_in_memory().unwrap()));
    let lines_of = fixture_meetings(&mut store.lock().unwrap());
    let queries = labelled_queries(&lines_of);
    let sink = Arc::new(NoEvents);
    let scheduler = Arc::new(Scheduler::default());
    let model_store = Arc::new(ModelStore::new(
        &models::models_dir().unwrap(),
        ModelSpec::qwen3_embedding_0_6b(),
        models::installed_memory_bytes(),
        sink.clone(),
    ));
    let llama = Path::new(env!("CARGO_MANIFEST_DIR")).join("binaries/llama/llama-server");
    let embedder = Arc::new(Embedder::new(
        Llm::new(LlmCommand::at(llama)),
        model_store,
        scheduler.clone(),
        Duration::from_secs(60),
    ));
    assert!(
        embedder.model().is_some(),
        "the search model is not in the models folder"
    );
    let indexer: Arc<dyn JobHandler> = Arc::new(Indexer {
        store: store.clone(),
        embedder: embedder.clone(),
    });
    let handlers = std::collections::HashMap::from([(JobKind::Embed, indexer)]);
    let jobs = Jobs::start(store.clone(), handlers, sink, scheduler).unwrap();

    let began = Instant::now();
    for meeting in lines_of.keys() {
        jobs.enqueue(&MeetingId(meeting.clone()), JobKind::Embed)
            .unwrap();
    }
    let deadline = Instant::now() + Duration::from_secs(300);
    loop {
        let states: Vec<Job> = lines_of
            .keys()
            .map(|meeting| jobs.list(&MeetingId(meeting.clone())).unwrap()[0].clone())
            .collect();
        if let Some(failed) = states.iter().find(|job| job.state == JobState::Failed) {
            panic!("an embed job failed: {:?}", failed.error);
        }
        if states.iter().all(|job| job.state == JobState::Done) {
            break;
        }
        assert!(Instant::now() < deadline, "the embed jobs did not end");
        std::thread::sleep(Duration::from_millis(100));
    }
    let texts = store.lock().unwrap().vectors(None).unwrap().len();
    println!(
        "the search model read {texts} texts in {:?}",
        began.elapsed()
    );
    assert_eq!(
        store.lock().unwrap().texts_without_vector_count().unwrap(),
        0
    );

    let mut scores: BTreeMap<String, Score> = BTreeMap::new();
    let mut misses = vec![];
    let mut query_time = Duration::ZERO;
    for query in queries.iter().filter(|q| q.kind != "none") {
        let asked = Instant::now();
        let vector = embedder.query_vector(&query.text).unwrap();
        let hits =
            search::with_meaning(&mut store.lock().unwrap(), &query.text, &vector, 5).unwrap();
        query_time += asked.elapsed();
        let is_gold = |hit: &SearchHit| {
            hit.reference
                .as_ref()
                .is_some_and(|id| query.gold.contains(id))
        };
        let score = scores.entry(query.kind.clone()).or_default();
        score.queries += 1;
        score.first += hits.first().is_some_and(is_gold) as u32;
        score.in_five += hits.iter().any(is_gold) as u32;
        if !hits.iter().any(is_gold) {
            // Where the line is in the list by meaning alone.
            let near = search::by_meaning(&mut store.lock().unwrap(), &vector, 30).unwrap();
            let place = near.iter().position(is_gold).map(|at| at + 1);
            misses.push(format!("{}: {} (place {place:?})", query.kind, query.text));
        }
    }
    println!(
        "{:<11} {:>7} {:>7} {:>9}",
        "kind", "queries", "first", "in five"
    );
    for (kind, score) in &scores {
        println!(
            "{kind:<11} {:>7} {:>7} {:>9}",
            score.queries, score.first, score.in_five
        );
    }
    println!("no gold line in the first five hits: {misses:?}");
    println!("one query takes {:?}", query_time / 44);
    // What the first hit is for a topic that no meeting has: the model always gives a nearest text.
    for query in queries.iter().filter(|q| q.kind == "none") {
        let vector = embedder.query_vector(&query.text).unwrap();
        let hits =
            search::with_meaning(&mut store.lock().unwrap(), &query.text, &vector, 5).unwrap();
        let first = hits
            .first()
            .map(|hit| (hit.matched, hit.snippet[0].text.clone()));
        println!("none: {} -> {first:?}", query.text);
    }
    assert_eq!(scores["keyword"], WITH_MODEL_KEYWORD, "keyword");
    assert_eq!(scores["inflected"], WITH_MODEL_INFLECTED, "inflected");
    assert_eq!(scores["paraphrase"], WITH_MODEL_PARAPHRASE, "paraphrase");
}

// The result with the search model. The prototype of unit 5.2, a second implementation of the ranking in
// Python, gave the same place for the gold line of each of these queries.
const WITH_MODEL_KEYWORD: Score = Score {
    queries: 20,
    first: 20,
    in_five: 20,
};
const WITH_MODEL_INFLECTED: Score = Score {
    queries: 9,
    first: 8,
    in_five: 9,
};
const WITH_MODEL_PARAPHRASE: Score = Score {
    queries: 15,
    first: 9,
    in_five: 12,
};

// The measured result of the keyword search (docs/architecture.md, "Search"). A change of the index, of the
// query or of the labels changes these numbers: write the new numbers here and in the document.
const EXPECTED_KEYWORD: Score = Score {
    queries: 20,
    first: 20,
    in_five: 20,
};
const EXPECTED_INFLECTED: Score = Score {
    queries: 9,
    first: 7,
    in_five: 9,
};
const EXPECTED_PARAPHRASE: Score = Score {
    queries: 15,
    first: 2,
    in_five: 4,
};
