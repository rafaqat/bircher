//! Search in the text of all meetings: titles, transcripts, typed notes and enhanced notes
//! (docs/architecture.md, "Search"). The index is an FTS5 table in the encrypted database.

use std::collections::HashSet;

use crate::domain::*;
use crate::echo;
use crate::error::Result;
use crate::facts;
use crate::store::{SearchRow, SearchText, Store, Within, SNIPPET_END, SNIPPET_START};

/// How the words of a query must be in a text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Words {
    All,
    Any,
}

/// The words of a query: each run of letters and digits.
fn words(query: &str) -> Vec<&str> {
    query
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect()
}

/// The FTS5 expression for a query, or `None` for a query with no word. Each word is a quoted string, so no
/// character of the query is FTS5 syntax. The last word also matches as the start of a longer word, because
/// the user can be in the middle of it.
pub fn expression(query: &str, how: Words) -> Option<String> {
    let words = words(query);
    let (last, before) = words.split_last()?;
    let mut terms: Vec<String> = before.iter().map(|word| format!("\"{word}\"")).collect();
    terms.push(format!("\"{last}\"*"));
    Some(terms.join(match how {
        Words::All => " AND ",
        Words::Any => " OR ",
    }))
}

/// The texts of one meeting that the search can find: its title, the transcript lines that are not an echo,
/// the typed notes and the enhanced note.
pub(crate) fn texts(store: &Store, id: &MeetingId) -> Result<Vec<SearchText>> {
    let mut texts = vec![];
    let title = store.meeting(id)?.title;
    if !title.trim().is_empty() {
        texts.push(SearchText {
            kind: SearchKind::Title,
            reference: None,
            start_s: None,
            who: None,
            body: title,
        });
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
    for line in transcript {
        let Source::Segment(segment) = &line.source else {
            continue;
        };
        texts.push(SearchText {
            kind: SearchKind::Segment,
            reference: Some(segment.0.clone()),
            start_s: segments
                .iter()
                .find(|s| s.id == *segment)
                .map(|s| s.start_s),
            who: Some(line.who),
            body: line.text,
        });
    }
    let note = |kind, block: &BlockId, text: &str| SearchText {
        kind,
        reference: Some(block.0.clone()),
        start_s: None,
        who: None,
        body: text.into(),
    };
    for line in &notes {
        if let Source::Note(block) = &line.source {
            texts.push(note(SearchKind::Note, block, &line.text));
        }
    }
    if let Some(enhanced) = store.latest_generated_note(id)? {
        for block in &enhanced.revision.blocks {
            if !block.text.trim().is_empty() {
                texts.push(note(SearchKind::Enhanced, &block.block_id, &block.text));
            }
        }
    }
    Ok(texts)
}

/// Writes the index of each meeting whose text changed after the last search.
pub fn refresh(store: &mut Store) -> Result<()> {
    for id in store.stale_search_meetings()? {
        let texts = texts(store, &id)?;
        store.replace_search_texts(&id, &texts)?;
    }
    Ok(())
}

fn parts(snippet: &str) -> Vec<SnippetPart> {
    let mut parts = vec![];
    let mut rest = snippet;
    while let Some(start) = rest.find(SNIPPET_START) {
        let after = &rest[start + SNIPPET_START.len_utf8()..];
        let Some(end) = after.find(SNIPPET_END) else {
            break;
        };
        parts.push((&rest[..start], false));
        parts.push((&after[..end], true));
        rest = &after[end + SNIPPET_END.len_utf8()..];
    }
    parts.push((rest, false));
    parts
        .into_iter()
        .filter(|(text, _)| !text.is_empty())
        .map(|(text, hit)| SnippetPart {
            text: text.into(),
            hit,
        })
        .collect()
}

/// The most words of a text that a hit shows, as in the snippet of a keyword hit.
const SNIPPET_WORDS: usize = 24;

fn start_of(text: &str) -> String {
    let mut words = text.split_whitespace();
    let mut start: Vec<&str> = words.by_ref().take(SNIPPET_WORDS).collect();
    if words.next().is_some() {
        start.push("…");
    }
    start.join(" ")
}

/// The vector of a text or of a query, in the form that the index stores: the first `VECTOR_DIMS` numbers
/// of the embedding, with length 1, each as one signed byte. The model is trained so that the first
/// numbers of an embedding are an embedding of their own. `tests/search_model.rs` measures what this form
/// costs against the whole embedding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Vector(Vec<i8>);

pub const VECTOR_DIMS: usize = 256;

impl Vector {
    /// `None` for an embedding with fewer numbers than `VECTOR_DIMS`, or with no length.
    pub fn of(embedding: &[f32]) -> Option<Vector> {
        let start = embedding.get(..VECTOR_DIMS)?;
        let length = start.iter().map(|x| x * x).sum::<f32>().sqrt();
        if !length.is_normal() {
            return None;
        }
        Some(Vector(
            start
                .iter()
                .map(|x| (x / length * 127.0).round() as i8)
                .collect(),
        ))
    }

    pub fn bytes(&self) -> Vec<u8> {
        self.0.iter().map(|x| *x as u8).collect()
    }

    pub fn from_bytes(bytes: &[u8]) -> Option<Vector> {
        (bytes.len() == VECTOR_DIMS).then(|| Vector(bytes.iter().map(|b| *b as i8).collect()))
    }

    /// Higher for two texts with a nearer meaning: 127 * 127 for the same direction. `stored` is the
    /// `bytes` of the other vector. `None` when it is not a vector of this form.
    fn nearness(&self, stored: &[u8]) -> Option<i32> {
        (stored.len() == VECTOR_DIMS).then(|| {
            self.0
                .iter()
                .zip(stored)
                .map(|(a, b)| i32::from(*a) * i32::from(*b as i8))
                .sum()
        })
    }
}

/// The texts whose meaning is nearest to the query, nearest first, `limit` at most. Each hit has
/// `Match::Meaning`. A text with no vector is not in the result. The nearest text is a hit even when no
/// text is about the query: the model gives no limit that tells the two cases apart.
pub fn by_meaning(store: &mut Store, query: &Vector, limit: usize) -> Result<Vec<SearchHit>> {
    refresh(store)?;
    let rows = nearest(store, query, None, limit)?;
    Ok(store
        .search_rows(&rows)?
        .into_iter()
        .map(|row| hit(row, Match::Meaning))
        .collect())
}

/// The rows of the `limit` texts whose vectors are nearest to `query`, nearest first. With `meeting`, only
/// the texts of that meeting.
fn nearest(
    store: &Store,
    query: &Vector,
    meeting: Option<&MeetingId>,
    limit: usize,
) -> Result<Vec<i64>> {
    let mut near: Vec<(i32, i64)> = store
        .vectors(meeting)?
        .iter()
        .filter_map(|(row, bytes)| Some((query.nearness(bytes)?, *row)))
        .collect();
    // The lower row first for two texts at the same place: the same result for the same index.
    near.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    near.truncate(limit);
    Ok(near.into_iter().map(|(_, row)| row).collect())
}

/// The most texts that are hits only by their meaning. The model gives a nearest text for each query, also for
/// a topic that no meeting has, and no limit on the nearness separates the two cases in the measurement. So
/// the list is short. With the labelled queries, 12 is the shortest list that has the line of each query: the
/// lines that are not in the first five are at the places 10, 10 and 12. That is a start value from 24 queries.
pub const MEANING_HITS: usize = 12;

/// The texts for a query when the search model gave `query_vector` for it, `limit` at most: the texts
/// that hold all the words of the query, best first, then the `MEANING_HITS` texts whose meaning is nearest
/// to the query.
/// The texts that hold only some of the words are not in this result: in the measurement they moved the
/// lines that answer a query down (docs/architecture.md, "Search").
pub fn with_meaning(
    store: &mut Store,
    query: &str,
    query_vector: &Vector,
    limit: usize,
) -> Result<Vec<SearchHit>> {
    let Some(all) = expression(query, Words::All) else {
        return Ok(vec![]);
    };
    refresh(store)?;
    let with_all = store.search_texts(&all, Within::All, limit)?;
    let have: HashSet<i64> = with_all.iter().map(|row| row.row).collect();
    let mut hits: Vec<SearchHit> = with_all
        .into_iter()
        .map(|row| hit(row, Match::AllWords))
        .collect();
    let mut near = nearest(store, query_vector, None, MEANING_HITS + have.len())?;
    near.retain(|row| !have.contains(row));
    near.truncate(MEANING_HITS.min(limit - hits.len()));
    let rows = store.search_rows(&near)?;
    hits.extend(rows.into_iter().map(|row| hit(row, Match::Meaning)));
    Ok(hits)
}

/// The texts that the notes model reads for a question of the meeting chat, the most useful first: the texts
/// with all the words of the question, then the nearest texts by meaning when the search model gave
/// `vector`, then the texts with some of the words. The model reads each of them, so the three lists make
/// one list, and a text is in it one time. With `meeting`, only the texts of that meeting. Call `refresh`
/// first.
pub fn for_question(
    store: &Store,
    question: &str,
    vector: Option<&Vector>,
    meeting: Option<&MeetingId>,
) -> Result<Vec<SearchRow>> {
    const WITH_ALL: usize = 6;
    const WITH_SOME: usize = 8;
    let within = meeting.map_or(Within::All, Within::Meeting);
    let mut rows: Vec<SearchRow> = vec![];
    if let Some(all) = expression(question, Words::All) {
        rows.extend(store.search_texts(&all, within, WITH_ALL)?);
    }
    if let Some(vector) = vector {
        let near = nearest(store, vector, meeting, MEANING_HITS)?;
        rows.extend(store.search_rows(&near)?);
    }
    if let Some(any) = expression(question, Words::Any) {
        rows.extend(store.search_texts(&any, within, WITH_SOME)?);
    }
    let mut have = HashSet::new();
    rows.retain(|row| have.insert(row.row));
    Ok(rows)
}

fn hit(row: SearchRow, matched: Match) -> SearchHit {
    SearchHit {
        meeting_id: row.meeting_id,
        meeting_title: row.meeting_title,
        meeting_at_ms: row.meeting_at_ms,
        kind: row.kind,
        reference: row.reference,
        start_s: row.start_s,
        who: row.who,
        snippet: match matched {
            // No word of the query to show: the start of the text.
            Match::Meaning => vec![SnippetPart {
                text: start_of(&row.snippet),
                hit: false,
            }],
            Match::AllWords | Match::SomeWords => parts(&row.snippet),
        },
        matched,
    }
}

/// The texts that hold the words of the query, best first, `limit` at most. The texts with all the words
/// come first. The texts with some of the words follow them.
pub fn search(store: &mut Store, query: &str, limit: usize) -> Result<Vec<SearchHit>> {
    search_within(store, query, Within::All, limit)
}

/// As `search`, in the meetings of `within` only.
pub fn search_within(
    store: &mut Store,
    query: &str,
    within: Within<'_>,
    limit: usize,
) -> Result<Vec<SearchHit>> {
    let (Some(all), Some(any)) = (expression(query, Words::All), expression(query, Words::Any))
    else {
        return Ok(vec![]);
    };
    refresh(store)?;
    let with_all = store.search_texts(&all, within, limit)?;
    let mut with_some = vec![];
    if with_all.len() < limit && all != any {
        let have: HashSet<i64> = with_all.iter().map(|row| row.row).collect();
        with_some = store.search_texts(&any, within, limit)?;
        with_some.retain(|row| !have.contains(&row.row));
        with_some.truncate(limit - with_all.len());
    }
    let hits = with_all.into_iter().map(|row| hit(row, Match::AllWords));
    Ok(hits
        .chain(with_some.into_iter().map(|row| hit(row, Match::SomeWords)))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_query_becomes_quoted_words_and_the_last_word_can_be_a_start() {
        assert_eq!(
            expression("free tier", Words::All).as_deref(),
            Some("\"free\" AND \"tier\"*")
        );
        assert_eq!(
            expression("free tier", Words::Any).as_deref(),
            Some("\"free\" OR \"tier\"*")
        );
        // The characters of the FTS5 syntax are not words.
        assert_eq!(
            expression("\"budget\" OR (NEAR* -q3: café", Words::All).as_deref(),
            Some("\"budget\" AND \"OR\" AND \"NEAR\" AND \"q3\" AND \"café\"*")
        );
        assert_eq!(expression("  ?! ", Words::All), None);
    }

    #[test]
    fn a_vector_is_the_start_of_the_embedding_with_length_one() {
        let mut embedding = vec![0.0f32; VECTOR_DIMS + 10];
        embedding[0] = 3.0;
        embedding[1] = -4.0;
        // After the part that the vector keeps: it changes nothing.
        embedding[VECTOR_DIMS] = 100.0;
        let vector = Vector::of(&embedding).unwrap();
        assert_eq!(vector.0[..3], [76, -102, 0]);
        assert_eq!(Vector::from_bytes(&vector.bytes()), Some(vector.clone()));
        // The length of the embedding changes nothing.
        let longer: Vec<f32> = embedding.iter().map(|x| x * 20.0).collect();
        assert_eq!(Vector::of(&longer), Some(vector.clone()));
        assert_eq!(vector.nearness(&vector.bytes()), Some(76 * 76 + 102 * 102));
        assert_eq!(vector.nearness(&[1; VECTOR_DIMS - 1]), None);

        assert_eq!(Vector::of(&[1.0; VECTOR_DIMS - 1]), None);
        assert_eq!(Vector::of(&[0.0; VECTOR_DIMS]), None);
        assert_eq!(Vector::of(&[f32::NAN; VECTOR_DIMS]), None);
        assert_eq!(Vector::from_bytes(&[1; VECTOR_DIMS - 1]), None);
    }

    #[test]
    fn a_long_text_shows_its_first_words() {
        assert_eq!(start_of("We  move the\nbeta."), "We move the beta.");
        let long = vec!["word"; SNIPPET_WORDS + 1].join(" ");
        let shown = start_of(&long);
        assert_eq!(shown.split(' ').count(), SNIPPET_WORDS + 1);
        assert!(shown.ends_with("word …"));
    }

    #[test]
    fn a_snippet_becomes_its_parts() {
        let part = |text: &str, hit| SnippetPart {
            text: text.into(),
            hit,
        };
        assert_eq!(
            parts("…renew the \u{2}staging\u{3} \u{2}certificate\u{3} right after"),
            [
                part("…renew the ", false),
                part("staging", true),
                part(" ", false),
                part("certificate", true),
                part(" right after", false),
            ]
        );
        assert_eq!(parts("\u{2}Budget\u{3}"), [part("Budget", true)]);
        assert_eq!(parts("no mark"), [part("no mark", false)]);
    }
}
