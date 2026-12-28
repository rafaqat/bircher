# Search queries with labels

`queries.tsv` holds queries for the meetings in `../facts/` (all but `long-all-hands`, which repeats four of
them). `src-tauri/tests/search.rs` runs each query and prints how many find a labelled line.

Each row has a kind, the query, and the gold lines. A gold line is `meeting: words`, where `words` is in
exactly one line of that meeting. A line is gold when a person who types the query wants to see that line.

| Kind | What the query is |
|---|---|
| `keyword` | Words that the line holds |
| `inflected` | Another form of a word of the line ("deliveries" for "delivery") |
| `paraphrase` | The meaning of the line in other words. A keyword search can find these only by accident |
| `none` | A topic that no meeting has. No text must hold all its words |

Rules for a new row:

- Write the query as a person types it: 1 to 6 words, no quotation from the line for `paraphrase`.
- Label each line that answers the query, not the lines near it.
- A query that a keyword search cannot find stays in the file. It is the measure for the vector search.
