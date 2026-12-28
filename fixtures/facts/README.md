# Labelled meetings for the fact extraction

Synthetic meetings with the facts that a careful reader takes from them. `src-tauri/tests/real_facts.rs`
gives each meeting to the real model and compares the result with the labels.

Format of a `.txt` file:

- `# title`
- One line for each transcript segment: `Speaker: text`. `You` is the microphone track.
- `note: text` is a note that the user typed in the meeting. It is not a transcript line.
- A line or a note that supports a labelled fact starts with `{id}` or `{id,id}`.
- After `== gold`, one line for each fact: `id kind owner=<name or -> due=<text or -> :: what the fact is`.
  `-` means that the result must have no owner or no due day. `*` means that the label does not check it.
  `due=Friday|the 12th` allows two texts.
  `kind|kind` allows two kinds. A `?` before the kind marks an optional fact: a result that reports it is not counted as right or wrong.
  A fact can have several marked lines. A result must cite one of them.
  `has=<word>` after the due day tells two facts of one line apart: the label is only about a result whose
  text has that word.

Kinds: `decision`, `proposal`, `action`, `blocker`, `date`, `open_question`.

Each meeting has traps. The label text names them: a suggestion that nobody agreed to, a decision that the
meeting took back, a question that got its answer, a task with no owner, a meeting with no fact.
`long-all-hands` is made from four of the other files by `make-long.py`, so its line numbers go above 150.
`launch-review` is the meeting of `scripts/fake-capture.mjs`. The first note that the app wrote for it gave
the suggestion in "Agreed. Priya suggested we move the beta" as a decision, so the meeting is a label now.
