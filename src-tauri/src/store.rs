//! SQLite persistence (docs/architecture.md, "Data model").

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use rusqlite::{params, Connection, ErrorCode, OptionalExtension, Row};
use serde::de::DeserializeOwned;

use crate::domain::*;
use crate::error::{Error, Result};
use crate::keys::DataKey;
use crate::templates::TemplateId;

/// Each entry upgrades the schema by one version. `PRAGMA user_version` records how many have run.
const MIGRATIONS: &[&str] = &[
    r#"
CREATE TABLE meetings (
  id TEXT PRIMARY KEY,
  title TEXT NOT NULL,
  created_at_ms INTEGER NOT NULL,
  started_at_ms INTEGER,
  ended_at_ms INTEGER,
  timezone TEXT NOT NULL,
  state TEXT NOT NULL CHECK (state IN ('draft', 'recording', 'stopped', 'interrupted')),
  audio_dir TEXT NOT NULL
);
CREATE TABLE capture_gaps (
  meeting_id TEXT NOT NULL REFERENCES meetings(id),
  track TEXT NOT NULL,
  start_s REAL NOT NULL,
  end_s REAL NOT NULL,
  reason TEXT NOT NULL
);
CREATE TABLE transcript_revisions (
  id INTEGER PRIMARY KEY,
  meeting_id TEXT NOT NULL REFERENCES meetings(id),
  number INTEGER NOT NULL,
  source TEXT NOT NULL CHECK (source IN ('live', 'batch')),
  asr_model TEXT,
  created_at_ms INTEGER NOT NULL,
  UNIQUE (meeting_id, number)
);
CREATE TABLE transcript_segments (
  id TEXT PRIMARY KEY,
  revision_id INTEGER NOT NULL REFERENCES transcript_revisions(id),
  track TEXT NOT NULL,
  start_s REAL NOT NULL,
  end_s REAL NOT NULL,
  text TEXT NOT NULL,
  words_json TEXT NOT NULL,
  closed INTEGER NOT NULL CHECK (closed IN (0, 1))
);
CREATE INDEX transcript_segments_revision ON transcript_segments (revision_id, start_s);
CREATE TABLE note_revisions (
  id INTEGER PRIMARY KEY,
  meeting_id TEXT NOT NULL REFERENCES meetings(id),
  number INTEGER NOT NULL,
  kind TEXT NOT NULL CHECK (kind IN ('human', 'generated')),
  doc_json TEXT NOT NULL,
  created_at_ms INTEGER NOT NULL,
  UNIQUE (meeting_id, number)
);
CREATE TABLE note_blocks (
  note_revision_id INTEGER NOT NULL REFERENCES note_revisions(id),
  block_id TEXT NOT NULL,
  typed_at_s REAL,
  text TEXT NOT NULL,
  PRIMARY KEY (note_revision_id, block_id)
);
CREATE TABLE evidence_links (
  note_revision_id INTEGER NOT NULL REFERENCES note_revisions(id),
  block_id TEXT NOT NULL,
  segment_id TEXT NOT NULL REFERENCES transcript_segments(id),
  kind TEXT NOT NULL CHECK (kind IN ('typed_during', 'cited')),
  PRIMARY KEY (note_revision_id, block_id, segment_id)
);
"#,
    r#"
ALTER TABLE note_revisions ADD COLUMN updated_at_ms INTEGER NOT NULL DEFAULT 0;
UPDATE note_revisions SET updated_at_ms = created_at_ms;
"#,
    r#"
ALTER TABLE meetings ADD COLUMN audio_key BLOB;
"#,
    r#"
ALTER TABLE meetings ADD COLUMN recording_mode TEXT CHECK (recording_mode IN ('recoverable', 'memory_only'));
ALTER TABLE meetings ADD COLUMN audio_deleted_at_ms INTEGER;
CREATE TABLE settings (
  key TEXT PRIMARY KEY,
  value TEXT NOT NULL
);
UPDATE meetings SET recording_mode = 'recoverable' WHERE state != 'draft';
"#,
    r#"
ALTER TABLE meetings ADD COLUMN capture_scope TEXT;
"#,
    r#"
CREATE TABLE capture_sleeps (
  meeting_id TEXT NOT NULL REFERENCES meetings(id),
  at_s REAL NOT NULL,
  slept_s REAL NOT NULL,
  ended INTEGER NOT NULL CHECK (ended IN (0, 1))
);
"#,
    r#"
ALTER TABLE transcript_segments ADD COLUMN speaker INTEGER;
ALTER TABLE transcript_revisions ADD COLUMN corrects INTEGER REFERENCES transcript_revisions(id);
CREATE TABLE participants (
  revision_id INTEGER NOT NULL REFERENCES transcript_revisions(id),
  track TEXT NOT NULL,
  speaker INTEGER NOT NULL,
  name TEXT NOT NULL,
  PRIMARY KEY (revision_id, track, speaker)
);
"#,
    r#"
CREATE TABLE jobs (
  id INTEGER PRIMARY KEY,
  meeting_id TEXT NOT NULL REFERENCES meetings(id),
  kind TEXT NOT NULL,
  state TEXT NOT NULL CHECK (state IN ('queued', 'running', 'done', 'failed')),
  attempts INTEGER NOT NULL DEFAULT 0,
  error TEXT,
  created_at_ms INTEGER NOT NULL,
  started_at_ms INTEGER,
  finished_at_ms INTEGER
);
CREATE UNIQUE INDEX jobs_one_open ON jobs (meeting_id, kind) WHERE state IN ('queued', 'running');
CREATE TABLE inference_runs (
  job_id INTEGER NOT NULL REFERENCES jobs(id),
  step TEXT NOT NULL,
  model_id TEXT NOT NULL,
  model_revision TEXT NOT NULL,
  quantisation TEXT NOT NULL,
  prompt_version TEXT NOT NULL,
  input_hash TEXT NOT NULL,
  output TEXT NOT NULL,
  duration_ms INTEGER NOT NULL,
  created_at_ms INTEGER NOT NULL,
  PRIMARY KEY (job_id, step)
);
"#,
    r#"
ALTER TABLE note_revisions ADD COLUMN job_id INTEGER REFERENCES jobs(id);
CREATE TABLE note_citations (
  note_revision_id INTEGER NOT NULL REFERENCES note_revisions(id),
  block_id TEXT NOT NULL,
  source_revision_id INTEGER NOT NULL REFERENCES note_revisions(id),
  source_block_id TEXT NOT NULL,
  PRIMARY KEY (note_revision_id, block_id, source_revision_id, source_block_id)
);
-- The id of a deleted job must not come back: work that still runs for it would write to the new job.
CREATE TABLE job_ids (last_id INTEGER NOT NULL);
INSERT INTO job_ids SELECT COALESCE(MAX(id), 0) FROM jobs;
"#,
    // 10: how far a job is. The parts are its model calls.
    r#"
ALTER TABLE jobs ADD COLUMN parts_done INTEGER;
ALTER TABLE jobs ADD COLUMN parts_total INTEGER;
"#,
    // 11: a job can go from `running` back to `queued`, so its state does not order two reports of it.
    r#"
ALTER TABLE jobs ADD COLUMN version INTEGER NOT NULL DEFAULT 0;
"#,
    // 12: the search index. Each write to a text of a meeting marks the index of that meeting stale, and
    // the search writes the index again before it reads it. A meeting from before this version starts stale.
    // `secure-delete` makes the index remove the words of a deleted row. Without it the index only marks them
    // as deleted, and they stay in the file until a later merge.
    r#"
ALTER TABLE meetings ADD COLUMN search_stale INTEGER NOT NULL DEFAULT 1;
CREATE VIRTUAL TABLE search_index USING fts5(
  body, meeting_id UNINDEXED, kind UNINDEXED, ref UNINDEXED, start_s UNINDEXED, who UNINDEXED,
  tokenize = 'porter unicode61 remove_diacritics 2'
);
INSERT INTO search_index (search_index, rank) VALUES ('secure-delete', 1);
CREATE TRIGGER search_stale_title AFTER UPDATE OF title ON meetings BEGIN
  UPDATE meetings SET search_stale = 1 WHERE id = new.id AND search_stale = 0;
END;
CREATE TRIGGER search_gone AFTER DELETE ON meetings BEGIN
  DELETE FROM search_index WHERE meeting_id = old.id;
END;
CREATE TRIGGER search_stale_revision AFTER INSERT ON transcript_revisions BEGIN
  UPDATE meetings SET search_stale = 1 WHERE id = new.meeting_id AND search_stale = 0;
END;
CREATE TRIGGER search_stale_segment_new AFTER INSERT ON transcript_segments BEGIN
  UPDATE meetings SET search_stale = 1 WHERE search_stale = 0
    AND id = (SELECT meeting_id FROM transcript_revisions WHERE id = new.revision_id);
END;
CREATE TRIGGER search_stale_segment_changed AFTER UPDATE ON transcript_segments BEGIN
  UPDATE meetings SET search_stale = 1 WHERE search_stale = 0
    AND id = (SELECT meeting_id FROM transcript_revisions WHERE id = new.revision_id);
END;
CREATE TRIGGER search_stale_segment_gone AFTER DELETE ON transcript_segments BEGIN
  UPDATE meetings SET search_stale = 1 WHERE search_stale = 0
    AND id = (SELECT meeting_id FROM transcript_revisions WHERE id = old.revision_id);
END;
CREATE TRIGGER search_stale_participant_new AFTER INSERT ON participants BEGIN
  UPDATE meetings SET search_stale = 1 WHERE search_stale = 0
    AND id = (SELECT meeting_id FROM transcript_revisions WHERE id = new.revision_id);
END;
CREATE TRIGGER search_stale_participant_gone AFTER DELETE ON participants BEGIN
  UPDATE meetings SET search_stale = 1 WHERE search_stale = 0
    AND id = (SELECT meeting_id FROM transcript_revisions WHERE id = old.revision_id);
END;
CREATE TRIGGER search_stale_note AFTER INSERT ON note_revisions BEGIN
  UPDATE meetings SET search_stale = 1 WHERE id = new.meeting_id AND search_stale = 0;
END;
CREATE TRIGGER search_stale_block_new AFTER INSERT ON note_blocks BEGIN
  UPDATE meetings SET search_stale = 1 WHERE search_stale = 0
    AND id = (SELECT meeting_id FROM note_revisions WHERE id = new.note_revision_id);
END;
CREATE TRIGGER search_stale_block_changed AFTER UPDATE ON note_blocks BEGIN
  UPDATE meetings SET search_stale = 1 WHERE search_stale = 0
    AND id = (SELECT meeting_id FROM note_revisions WHERE id = new.note_revision_id);
END;
CREATE TRIGGER search_stale_block_gone AFTER DELETE ON note_blocks BEGIN
  UPDATE meetings SET search_stale = 1 WHERE search_stale = 0
    AND id = (SELECT meeting_id FROM note_revisions WHERE id = old.note_revision_id);
END;
"#,
    // 13: one row for each text of the search index, with the vector of the text. `row` is the rowid of the
    // text in `search_index`. The index of each meeting is written again, so that each text gets its row.
    r#"
DELETE FROM search_index;
UPDATE meetings SET search_stale = 1;
CREATE TABLE search_texts (
  row INTEGER PRIMARY KEY,
  meeting_id TEXT NOT NULL,
  kind TEXT NOT NULL,
  ref TEXT,
  vector BLOB
);
CREATE INDEX search_texts_meeting ON search_texts (meeting_id);
CREATE INDEX search_texts_without_vector ON search_texts (meeting_id) WHERE vector IS NULL;
DROP TRIGGER search_gone;
CREATE TRIGGER search_gone AFTER DELETE ON meetings BEGIN
  DELETE FROM search_index WHERE rowid IN (SELECT row FROM search_texts WHERE meeting_id = old.id);
  DELETE FROM search_texts WHERE meeting_id = old.id;
END;
"#,
    // 14: the user can open a meeting to other programs on this Mac. A meeting starts closed.
    r#"
ALTER TABLE meetings ADD COLUMN program_access INTEGER NOT NULL DEFAULT 0;
"#,
    // 15: the names of the people of the calendar event of a meeting, as a JSON list. Null with no event.
    r#"
ALTER TABLE meetings ADD COLUMN invitees TEXT;
"#,
    // 16: the template of the enhanced note of a meeting (`templates.rs`). Null is the template "meeting".
    r#"
ALTER TABLE meetings ADD COLUMN template TEXT;
"#,
    // 17: the template that a generated note revision came from. Null is the template "meeting".
    r#"
ALTER TABLE note_revisions ADD COLUMN template TEXT;
"#,
    // 18: folders of meetings. A meeting is in one folder or in none.
    r#"
CREATE TABLE folders (
  id TEXT PRIMARY KEY,
  name TEXT NOT NULL,
  created_at_ms INTEGER NOT NULL
);
ALTER TABLE meetings ADD COLUMN folder_id TEXT REFERENCES folders(id);
CREATE INDEX meetings_folder ON meetings(folder_id);
"#,
];

fn search_row(r: &Row<'_>) -> rusqlite::Result<SearchRow> {
    let kind: String = r.get(4)?;
    Ok(SearchRow {
        row: r.get(0)?,
        meeting_id: MeetingId(r.get(1)?),
        meeting_title: r.get(2)?,
        meeting_at_ms: r.get(3)?,
        kind: SearchKind::parse(&kind).ok_or_else(|| bad_text(4, &kind))?,
        reference: r.get(5)?,
        start_s: r.get(6)?,
        who: r.get(7)?,
        snippet: r.get(8)?,
    })
}

/// One text of a meeting in the search index.
#[derive(Debug, Clone, PartialEq)]
pub struct SearchText {
    pub kind: SearchKind,
    /// The segment or the note block. A title has none.
    pub reference: Option<String>,
    pub start_s: Option<f64>,
    /// The speaker of a segment.
    pub who: Option<String>,
    pub body: String,
}

/// One row that `search_texts` found.
#[derive(Debug, Clone, PartialEq)]
pub struct SearchRow {
    /// The row of the index: two searches give the same number for the same text.
    pub row: i64,
    pub meeting_id: MeetingId,
    pub meeting_title: String,
    pub meeting_at_ms: i64,
    pub kind: SearchKind,
    pub reference: Option<String>,
    pub start_s: Option<f64>,
    pub who: Option<String>,
    pub snippet: String,
}

pub const SNIPPET_START: char = '\u{2}';
pub const SNIPPET_END: char = '\u{3}';

/// Which revision `save_generated_note` writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GeneratedTarget {
    /// The job, and the template that it wrote the note with.
    Job(JobId, TemplateId),
    Revision(NoteRevisionId),
}

/// A source of a block of the enhanced note, as the store keeps it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StoredSource {
    Segment(SegmentId),
    /// A block of one revision of the notes that the user typed.
    Note {
        revision: NoteRevisionId,
        block: BlockId,
    },
}

const RUN_COLUMNS: &str = "job_id, step, model_id, model_revision, quantisation, prompt_version, \
    input_hash, output, duration_ms, created_at_ms";
const JOB_COLUMNS: &str =
    "id, meeting_id, kind, state, attempts, error, created_at_ms, started_at_ms, finished_at_ms, parts_done, parts_total, version";

const MEETING_COLUMNS: &str =
    "id, title, created_at_ms, started_at_ms, ended_at_ms, timezone, state, audio_dir, \
    recording_mode, audio_deleted_at_ms, capture_scope, program_access";

/// The latest note revision absorbs saves that come less than 30 s after the previous one, until it is 5
/// minutes old. So history keeps one revision per edit burst, and an hour of steady typing still has 12.
const NOTE_BURST_QUIET_MS: i64 = 30_000;
const NOTE_BURST_MAX_MS: i64 = 5 * 60_000;

/// The meetings that a search by words reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Within<'a> {
    All,
    Meeting(&'a MeetingId),
    /// Only the meetings that the user opened to other programs.
    OpenToPrograms,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DatabaseFile {
    Missing,
    Plain,
    Encrypted,
}

impl DatabaseFile {
    /// Reads the first 16 bytes. A plain SQLite file starts with its format string, and SQLCipher encrypts
    /// even the first page, so anything else is encrypted.
    pub fn at(path: &Path) -> Result<DatabaseFile> {
        let file = match File::open(path) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(DatabaseFile::Missing),
            Err(e) => return Err(e.into()),
        };
        let mut header = Vec::with_capacity(PLAIN_HEADER.len());
        file.take(PLAIN_HEADER.len() as u64)
            .read_to_end(&mut header)?;
        Ok(if header.is_empty() {
            DatabaseFile::Missing
        } else if header == PLAIN_HEADER {
            DatabaseFile::Plain
        } else {
            DatabaseFile::Encrypted
        })
    }
}

const PLAIN_HEADER: &[u8; 16] = b"SQLite format 3\0";

const RECORDING_MODE: &str = "recording_mode";
const AUDIO_RETENTION: &str = "audio_retention";
const CAPTURE_SCOPE: &str = "capture_scope";
const AUTO_ENHANCE: &str = "auto_enhance";
const PROGRAM_ACCESS: &str = "program_access";
const CALENDAR: &str = "calendar";
const CALL_PROMPT: &str = "call_prompt";
/// Not a setting of the user: the model and the form of the vectors in the search index.
const SEARCH_VECTOR_MODEL: &str = "search_vector_model";

pub struct Store {
    conn: Connection,
}

impl Store {
    /// Opens the database with its key. A plain database from before encryption is converted first.
    pub fn open(path: &Path, key: &DataKey) -> Result<Store> {
        if DatabaseFile::at(path)? == DatabaseFile::Plain {
            encrypt_plain_file(path, key)?;
        }
        Store::init(unlock(Connection::open(path)?, path, key)?)
    }

    pub fn open_in_memory() -> Result<Store> {
        Store::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> Result<Store> {
        conn.pragma_update(None, "foreign_keys", true)?;
        conn.pragma_update(None, "secure_delete", true)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        let mut store = Store { conn };
        store.migrate()?;
        Ok(store)
    }

    fn migrate(&mut self) -> Result<()> {
        let version = self.schema_version()?;
        for (i, sql) in MIGRATIONS.iter().enumerate().skip(version) {
            let tx = self.conn.transaction()?;
            tx.execute_batch(sql)?;
            tx.pragma_update(None, "user_version", (i + 1) as i64)?;
            tx.commit()?;
        }
        Ok(())
    }

    pub fn schema_version(&self) -> Result<usize> {
        let version: i64 = self
            .conn
            .pragma_query_value(None, "user_version", |r| r.get(0))?;
        Ok(version as usize)
    }

    pub fn insert_meeting(&self, meeting: &Meeting) -> Result<()> {
        self.conn.execute(
            "INSERT INTO meetings (id, title, created_at_ms, started_at_ms, ended_at_ms, timezone, state, audio_dir,
               recording_mode, capture_scope)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                meeting.id.0,
                meeting.title,
                meeting.created_at_ms,
                meeting.started_at_ms,
                meeting.ended_at_ms,
                meeting.timezone,
                meeting.state.as_str(),
                meeting.audio_dir,
                meeting.recording_mode.map(RecordingMode::as_str),
                meeting
                    .capture_scope
                    .as_ref()
                    .map(serde_json::to_string)
                    .transpose()?
            ],
        )?;
        Ok(())
    }

    pub fn list_meetings(&self) -> Result<Vec<MeetingSummary>> {
        let mut stmt = self
            .conn
            .prepare("SELECT id, title, created_at_ms, state, folder_id FROM meetings ORDER BY created_at_ms DESC, id DESC")?;
        let rows = stmt.query_map([], |r| {
            Ok(MeetingSummary {
                id: MeetingId(r.get(0)?),
                title: r.get(1)?,
                created_at_ms: r.get(2)?,
                state: meeting_state(r, 3)?,
                pause: None,
                folder_id: r.get::<_, Option<String>>(4)?.map(FolderId),
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// The folders, sorted by name. Letter case does not change the order.
    pub fn folders(&self) -> Result<Vec<Folder>> {
        let mut stmt = self
            .conn
            .prepare("SELECT id, name, created_at_ms FROM folders")?;
        let rows = stmt.query_map([], |r| {
            Ok(Folder {
                id: FolderId(r.get(0)?),
                name: r.get(1)?,
                created_at_ms: r.get(2)?,
            })
        })?;
        let mut folders: Vec<Folder> = rows.collect::<rusqlite::Result<_>>()?;
        folders.sort_by_cached_key(|f| (f.name.to_lowercase(), f.name.clone(), f.id.0.clone()));
        Ok(folders)
    }

    /// An error when another folder has this name. Letter case makes no difference.
    fn folder_name_is_free(&self, name: &str, except: Option<&FolderId>) -> Result<()> {
        let taken = self
            .folders()?
            .iter()
            .any(|f| Some(&f.id) != except && f.name.to_lowercase() == name.to_lowercase());
        if taken {
            return Err(Error::Invalid(format!(
                "a folder with the name “{name}” exists"
            )));
        }
        Ok(())
    }

    pub fn create_folder(&self, name: &str, now_ms: i64) -> Result<Folder> {
        self.folder_name_is_free(name, None)?;
        let folder = Folder {
            id: FolderId::generate(),
            name: name.into(),
            created_at_ms: now_ms,
        };
        self.conn.execute(
            "INSERT INTO folders (id, name, created_at_ms) VALUES (?1, ?2, ?3)",
            params![folder.id.0, folder.name, folder.created_at_ms],
        )?;
        Ok(folder)
    }

    pub fn rename_folder(&self, id: &FolderId, name: &str) -> Result<()> {
        self.folder_name_is_free(name, Some(id))?;
        let changed = self.conn.execute(
            "UPDATE folders SET name = ?2 WHERE id = ?1",
            params![id.0, name],
        )?;
        if changed == 0 {
            return Err(Error::NotFound(format!("folder {id}")));
        }
        Ok(())
    }

    /// Deletes the folder. Its meetings stay, in no folder.
    pub fn delete_folder(&mut self, id: &FolderId) -> Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute(
            "UPDATE meetings SET folder_id = NULL WHERE folder_id = ?1",
            [&id.0],
        )?;
        let deleted = tx.execute("DELETE FROM folders WHERE id = ?1", [&id.0])?;
        if deleted == 0 {
            return Err(Error::NotFound(format!("folder {id}")));
        }
        tx.commit()?;
        Ok(())
    }

    /// Puts the meeting in a folder, or with `None` in no folder.
    pub fn set_meeting_folder(&self, id: &MeetingId, folder: Option<&FolderId>) -> Result<()> {
        if let Some(folder) = folder {
            let exists: Option<i64> = self
                .conn
                .query_row("SELECT 1 FROM folders WHERE id = ?1", [&folder.0], |r| {
                    r.get(0)
                })
                .optional()?;
            if exists.is_none() {
                return Err(Error::NotFound(format!("folder {folder}")));
            }
        }
        let changed = self.conn.execute(
            "UPDATE meetings SET folder_id = ?2 WHERE id = ?1",
            params![id.0, folder.map(|f| &f.0)],
        )?;
        if changed == 0 {
            return Err(Error::NotFound(format!("meeting {id}")));
        }
        Ok(())
    }

    /// The names of the people of the calendar event of a meeting.
    pub fn set_invitees(&self, id: &MeetingId, people: &[String]) -> Result<()> {
        self.conn.execute(
            "UPDATE meetings SET invitees = ?2 WHERE id = ?1",
            params![id.0, serde_json::to_string(people)?],
        )?;
        Ok(())
    }

    pub fn invitees(&self, id: &MeetingId) -> Result<Vec<String>> {
        let json: Option<String> = self
            .conn
            .query_row(
                "SELECT invitees FROM meetings WHERE id = ?1",
                [&id.0],
                |r| r.get(0),
            )
            .optional()?
            .flatten();
        Ok(match json {
            Some(json) => serde_json::from_str(&json)?,
            None => vec![],
        })
    }

    /// The template of the enhanced note of a meeting. A meeting with no stored template, or with one that
    /// this version does not have, gets the template "meeting".
    pub fn template(&self, id: &MeetingId) -> Result<TemplateId> {
        let text: Option<String> = self
            .conn
            .query_row(
                "SELECT template FROM meetings WHERE id = ?1",
                [&id.0],
                |r| r.get(0),
            )
            .optional()?
            .ok_or_else(|| Error::NotFound(format!("meeting {id}")))?;
        Ok(text
            .as_deref()
            .and_then(TemplateId::parse)
            .unwrap_or_default())
    }

    pub fn set_template(&self, id: &MeetingId, template: TemplateId) -> Result<()> {
        let changed = self.conn.execute(
            "UPDATE meetings SET template = ?2 WHERE id = ?1",
            params![id.0, template.as_str()],
        )?;
        if changed == 0 {
            return Err(Error::NotFound(format!("meeting {id}")));
        }
        Ok(())
    }

    /// Opens a meeting to other programs, or closes it.
    pub fn set_program_access(&self, id: &MeetingId, open: bool) -> Result<()> {
        let changed = self.conn.execute(
            "UPDATE meetings SET program_access = ?2 WHERE id = ?1",
            params![id.0, open],
        )?;
        if changed == 0 {
            return Err(Error::NotFound(format!("meeting {id}")));
        }
        Ok(())
    }

    /// The meetings that the user opened to other programs, newest first.
    pub fn program_meetings(&self) -> Result<Vec<Meeting>> {
        let retention = self.settings()?.audio_retention;
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {MEETING_COLUMNS} FROM meetings WHERE program_access = 1
             ORDER BY COALESCE(started_at_ms, created_at_ms) DESC, id DESC"
        ))?;
        let rows = stmt.query_map([], |r| meeting_row(r, retention))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn meeting(&self, id: &MeetingId) -> Result<Meeting> {
        let retention = self.settings()?.audio_retention;
        self.conn
            .query_row(
                &format!("SELECT {MEETING_COLUMNS} FROM meetings WHERE id = ?1"),
                [&id.0],
                |r| meeting_row(r, retention),
            )
            .optional()?
            .ok_or_else(|| Error::NotFound(format!("meeting {id}")))
    }

    /// Every meeting, for the audio sweep.
    pub fn meetings(&self) -> Result<Vec<Meeting>> {
        let retention = self.settings()?.audio_retention;
        let mut stmt = self
            .conn
            .prepare(&format!("SELECT {MEETING_COLUMNS} FROM meetings"))?;
        let rows = stmt.query_map([], |r| meeting_row(r, retention))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn settings(&self) -> Result<Settings> {
        let defaults = Settings::default();
        Ok(Settings {
            recording_mode: self
                .setting(RECORDING_MODE)?
                .unwrap_or(defaults.recording_mode),
            audio_retention: self
                .setting(AUDIO_RETENTION)?
                .unwrap_or(defaults.audio_retention),
            capture_scope: self
                .setting(CAPTURE_SCOPE)?
                .unwrap_or(defaults.capture_scope),
            auto_enhance: self.setting(AUTO_ENHANCE)?.unwrap_or(defaults.auto_enhance),
            program_access: self
                .setting(PROGRAM_ACCESS)?
                .unwrap_or(defaults.program_access),
            calendar: self.setting(CALENDAR)?.unwrap_or(defaults.calendar),
            call_prompt: self.setting(CALL_PROMPT)?.unwrap_or(defaults.call_prompt),
        })
    }

    pub fn set_settings(&self, settings: &Settings) -> Result<()> {
        self.conn.execute(
            "INSERT INTO settings (key, value) VALUES (?1, ?2), (?3, ?4), (?5, ?6), (?7, ?8), (?9, ?10), (?11, ?12), (?13, ?14)
             ON CONFLICT (key) DO UPDATE SET value = excluded.value",
            params![
                RECORDING_MODE,
                serde_json::to_string(&settings.recording_mode)?,
                AUDIO_RETENTION,
                serde_json::to_string(&settings.audio_retention)?,
                CAPTURE_SCOPE,
                serde_json::to_string(&settings.capture_scope)?,
                AUTO_ENHANCE,
                serde_json::to_string(&settings.auto_enhance)?,
                PROGRAM_ACCESS,
                serde_json::to_string(&settings.program_access)?,
                CALENDAR,
                serde_json::to_string(&settings.calendar)?,
                CALL_PROMPT,
                serde_json::to_string(&settings.call_prompt)?
            ],
        )?;
        Ok(())
    }

    fn setting<T: DeserializeOwned>(&self, key: &str) -> Result<Option<T>> {
        let json: Option<String> = self
            .conn
            .query_row("SELECT value FROM settings WHERE key = ?1", [key], |r| {
                r.get(0)
            })
            .optional()?;
        Ok(json.map(|json| serde_json::from_str(&json)).transpose()?)
    }

    pub fn rename_meeting(&self, id: &MeetingId, title: &str) -> Result<()> {
        let n = self.conn.execute(
            "UPDATE meetings SET title = ?2 WHERE id = ?1",
            params![id.0, title],
        )?;
        if n == 0 {
            return Err(Error::NotFound(format!("meeting {id}")));
        }
        Ok(())
    }

    /// The key that seals the meeting's audio files. `None` for a meeting recorded before encryption.
    pub fn audio_key(&self, id: &MeetingId) -> Result<Option<DataKey>> {
        let bytes: Option<Vec<u8>> = self
            .conn
            .query_row(
                "SELECT audio_key FROM meetings WHERE id = ?1",
                [&id.0],
                |r| r.get(0),
            )
            .optional()?
            .ok_or_else(|| Error::NotFound(format!("meeting {id}")))?;
        bytes
            .map(|bytes| {
                DataKey::from_bytes(&bytes).ok_or_else(|| {
                    Error::Key(format!(
                        "the audio key of meeting {id} has {} bytes, not 32",
                        bytes.len()
                    ))
                })
            })
            .transpose()
    }

    /// Stores how a capture keeps its audio, before the sidecar starts. Only a recoverable capture has a key.
    pub fn set_recording(
        &self,
        id: &MeetingId,
        mode: RecordingMode,
        key: Option<&DataKey>,
    ) -> Result<()> {
        let n = self.conn.execute(
            "UPDATE meetings SET recording_mode = ?2, audio_key = ?3 WHERE id = ?1",
            params![id.0, mode.as_str(), key.map(DataKey::as_bytes)],
        )?;
        if n == 0 {
            return Err(Error::NotFound(format!("meeting {id}")));
        }
        Ok(())
    }

    /// Stores the scope a capture started with.
    pub fn set_capture_scope(&self, id: &MeetingId, scope: &CaptureScope) -> Result<()> {
        let n = self.conn.execute(
            "UPDATE meetings SET capture_scope = ?2 WHERE id = ?1",
            params![id.0, serde_json::to_string(scope)?],
        )?;
        if n == 0 {
            return Err(Error::NotFound(format!("meeting {id}")));
        }
        Ok(())
    }

    /// The last step of deleting a meeting's audio, after its files are gone. A second call keeps the first time.
    pub fn mark_audio_deleted(&self, id: &MeetingId, at_ms: i64) -> Result<()> {
        self.conn.execute(
            "UPDATE meetings SET audio_deleted_at_ms = COALESCE(audio_deleted_at_ms, ?2), audio_key = NULL
             WHERE id = ?1",
            params![id.0, at_ms],
        )?;
        Ok(())
    }

    /// Deletes the meeting and every row that belongs to it. `secure_delete` writes zeros over the rows.
    pub fn delete_meeting(&mut self, id: &MeetingId) -> Result<()> {
        let tx = self.conn.transaction()?;
        let notes = "note_revision_id IN (SELECT id FROM note_revisions WHERE meeting_id = ?1)";
        let transcript =
            "revision_id IN (SELECT id FROM transcript_revisions WHERE meeting_id = ?1)";
        for statement in [
            "DELETE FROM inference_runs WHERE job_id IN (SELECT id FROM jobs WHERE meeting_id = ?1)"
                .into(),
            format!("DELETE FROM note_citations WHERE {notes}"),
            format!("DELETE FROM evidence_links WHERE {notes}"),
            format!("DELETE FROM note_blocks WHERE {notes}"),
            "DELETE FROM note_revisions WHERE meeting_id = ?1".into(),
            // After the note revisions: a generated revision names its job.
            "DELETE FROM jobs WHERE meeting_id = ?1".into(),
            format!("DELETE FROM transcript_segments WHERE {transcript}"),
            format!("DELETE FROM participants WHERE {transcript}"),
            "DELETE FROM transcript_revisions WHERE meeting_id = ?1".into(),
            "DELETE FROM capture_gaps WHERE meeting_id = ?1".into(),
            "DELETE FROM capture_sleeps WHERE meeting_id = ?1".into(),
            "DELETE FROM meetings WHERE id = ?1".into(),
        ] {
            tx.execute(&statement, [&id.0])?;
        }
        tx.commit()?;
        Ok(())
    }

    /// The meetings whose search index is older than their text.
    pub fn stale_search_meetings(&self) -> Result<Vec<MeetingId>> {
        let mut stmt = self
            .conn
            .prepare("SELECT id FROM meetings WHERE search_stale = 1 ORDER BY id")?;
        let rows = stmt.query_map([], |r| Ok(MeetingId(r.get(0)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Writes the search index of one meeting: after it, the index holds `texts` and no other text of the
    /// meeting. A text that the index holds already keeps its row, and with the row its vector.
    pub fn replace_search_texts(
        &mut self,
        meeting: &MeetingId,
        texts: &[SearchText],
    ) -> Result<()> {
        let tx = self.conn.transaction()?;
        let held: Vec<(i64, SearchText)> = {
            let mut stmt = tx.prepare(
                "SELECT t.row, t.kind, t.ref, s.start_s, s.who, s.body
                 FROM search_texts t JOIN search_index s ON s.rowid = t.row WHERE t.meeting_id = ?1",
            )?;
            let rows = stmt.query_map([&meeting.0], |r| {
                let kind: String = r.get(1)?;
                Ok((
                    r.get(0)?,
                    SearchText {
                        kind: SearchKind::parse(&kind).ok_or_else(|| bad_text(1, &kind))?,
                        reference: r.get(2)?,
                        start_s: r.get(3)?,
                        who: r.get(4)?,
                        body: r.get(5)?,
                    },
                ))
            })?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        // A meeting has one text for each kind and reference.
        let mut wanted: HashMap<(SearchKind, Option<&str>), &SearchText> = texts
            .iter()
            .map(|text| ((text.kind, text.reference.as_deref()), text))
            .collect();
        for (row, text) in &held {
            let key = (text.kind, text.reference.as_deref());
            if wanted.get(&key) == Some(&text) {
                wanted.remove(&key);
            } else {
                tx.execute("DELETE FROM search_index WHERE rowid = ?1", [row])?;
                tx.execute("DELETE FROM search_texts WHERE row = ?1", [row])?;
            }
        }
        {
            let mut insert = tx.prepare(
                "INSERT INTO search_index (body, meeting_id, kind, ref, start_s, who)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            )?;
            let mut register = tx.prepare(
                "INSERT INTO search_texts (row, meeting_id, kind, ref) VALUES (?1, ?2, ?3, ?4)",
            )?;
            // In the order of `texts`: two texts with the same rank come out in the order of the meeting.
            for text in texts {
                if !wanted.contains_key(&(text.kind, text.reference.as_deref())) {
                    continue;
                }
                insert.execute(params![
                    text.body,
                    meeting.0,
                    text.kind.as_str(),
                    text.reference,
                    text.start_s,
                    text.who
                ])?;
                register.execute(params![
                    tx.last_insert_rowid(),
                    meeting.0,
                    text.kind.as_str(),
                    text.reference
                ])?;
            }
        }
        tx.execute(
            "UPDATE meetings SET search_stale = 0 WHERE id = ?1",
            [&meeting.0],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// The texts of the meeting that have no vector, `limit` at most: the row and the text.
    pub fn texts_without_vector(
        &self,
        meeting: &MeetingId,
        limit: usize,
    ) -> Result<Vec<(i64, String)>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT t.row, s.body FROM search_texts t JOIN search_index s ON s.rowid = t.row
             WHERE t.meeting_id = ?1 AND t.vector IS NULL ORDER BY t.row LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![meeting.0, limit as i64], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// How many texts of the meeting have a vector, and how many texts it has.
    pub fn vector_counts(&self, meeting: &MeetingId) -> Result<(u32, u32)> {
        Ok(self.conn.query_row(
            "SELECT count(vector), count(*) FROM search_texts WHERE meeting_id = ?1",
            [&meeting.0],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?)
    }

    /// How many texts of all meetings have no vector.
    pub fn texts_without_vector_count(&self) -> Result<u32> {
        Ok(self.conn.query_row(
            "SELECT count(*) FROM search_texts WHERE vector IS NULL",
            [],
            |r| r.get(0),
        )?)
    }

    /// The meetings that have a text with no vector.
    pub fn meetings_without_vectors(&self) -> Result<Vec<MeetingId>> {
        let mut stmt = self.conn.prepare(
            "SELECT DISTINCT meeting_id FROM search_texts WHERE vector IS NULL ORDER BY meeting_id",
        )?;
        let rows = stmt.query_map([], |r| Ok(MeetingId(r.get(0)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Stores the vector of each row. A row that left the index in the meantime gets none.
    pub fn set_vectors(&mut self, vectors: &[(i64, Vec<u8>)]) -> Result<()> {
        let tx = self.conn.transaction()?;
        {
            let mut update = tx.prepare("UPDATE search_texts SET vector = ?2 WHERE row = ?1")?;
            for (row, vector) in vectors {
                update.execute(params![row, vector])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Each vector of the index, with its row. With `meeting`, only the vectors of that meeting.
    pub fn vectors(&self, meeting: Option<&MeetingId>) -> Result<Vec<(i64, Vec<u8>)>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT row, vector FROM search_texts
             WHERE vector IS NOT NULL AND (?1 IS NULL OR meeting_id = ?1)",
        )?;
        let meeting = meeting.map(|id| id.0.as_str());
        let rows = stmt.query_map([meeting], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// The name of the model and the form of the vectors in the index, or `None` before the first vector.
    pub fn vector_model(&self) -> Result<Option<String>> {
        self.setting(SEARCH_VECTOR_MODEL)
    }

    /// Removes each vector when `model` is not the model of the vectors in the index. A vector of another
    /// model, or of another form, cannot be compared with a vector of this one.
    pub fn use_vector_model(&mut self, model: &str) -> Result<()> {
        if self.vector_model()?.as_deref() == Some(model) {
            return Ok(());
        }
        let tx = self.conn.transaction()?;
        tx.execute("UPDATE search_texts SET vector = NULL", [])?;
        tx.execute(
            "INSERT INTO settings (key, value) VALUES (?1, ?2)
             ON CONFLICT (key) DO UPDATE SET value = excluded.value",
            params![SEARCH_VECTOR_MODEL, serde_json::to_string(model)?],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// The texts of the rows, in the order of `rows`. The snippet of each is its whole text. A row that
    /// left the index is not in the result.
    pub fn search_rows(&self, rows: &[i64]) -> Result<Vec<SearchRow>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT s.rowid, s.meeting_id, m.title, COALESCE(m.started_at_ms, m.created_at_ms), s.kind, s.ref,
                    s.start_s, s.who, s.body
             FROM search_index s JOIN meetings m ON m.id = s.meeting_id WHERE s.rowid = ?1",
        )?;
        let mut found = vec![];
        for row in rows {
            found.extend(stmt.query_row([row], search_row).optional()?);
        }
        Ok(found)
    }

    /// The texts that match the FTS5 expression, best first. `SNIPPET_START` and `SNIPPET_END` mark the
    /// words of the query in each snippet.
    pub fn search_texts(
        &self,
        expression: &str,
        within: Within<'_>,
        limit: usize,
    ) -> Result<Vec<SearchRow>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT s.rowid, s.meeting_id, m.title, COALESCE(m.started_at_ms, m.created_at_ms), s.kind, s.ref,
                    s.start_s, s.who, snippet(search_index, 0, char(2), char(3), '…', 24)
             FROM search_index s JOIN meetings m ON m.id = s.meeting_id
             WHERE search_index MATCH ?1 AND (?3 IS NULL OR s.meeting_id = ?3) AND (?4 = 0 OR m.program_access = 1)
             ORDER BY bm25(search_index), s.rowid LIMIT ?2",
        )?;
        let (meeting, open_only) = match within {
            Within::All => (None, false),
            Within::Meeting(id) => (Some(id.0.as_str()), false),
            Within::OpenToPrograms => (None, true),
        };
        let rows = stmt.query_map(
            params![expression, limit as i64, meeting, open_only],
            search_row,
        )?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// The open job of this kind for the meeting, or a new `queued` one. A meeting has at most one job of a
    /// kind that is `queued` or `running`.
    pub fn enqueue_job(&mut self, meeting: &MeetingId, kind: JobKind, now_ms: i64) -> Result<Job> {
        let tx = self.conn.transaction()?;
        let open: Option<Job> = tx
            .query_row(
                &format!(
                    "SELECT {JOB_COLUMNS} FROM jobs
                     WHERE meeting_id = ?1 AND kind = ?2 AND state IN ('queued', 'running')"
                ),
                params![meeting.0, kind.as_str()],
                job_from_row,
            )
            .optional()?;
        let job = match open {
            Some(job) => job,
            None => {
                let exists: bool = tx.query_row(
                    "SELECT EXISTS (SELECT 1 FROM meetings WHERE id = ?1)",
                    [&meeting.0],
                    |r| r.get(0),
                )?;
                if !exists {
                    return Err(Error::NotFound(format!("meeting {meeting}")));
                }
                // `delete_meeting` deletes jobs, and SQLite gives the id of a deleted last row again.
                tx.execute("UPDATE job_ids SET last_id = last_id + 1", [])?;
                tx.execute(
                    "INSERT INTO jobs (id, meeting_id, kind, state, created_at_ms)
                     VALUES ((SELECT last_id FROM job_ids), ?1, ?2, 'queued', ?3)",
                    params![meeting.0, kind.as_str(), now_ms],
                )?;
                tx.query_row(
                    &format!("SELECT {JOB_COLUMNS} FROM jobs WHERE id = ?1"),
                    [tx.last_insert_rowid()],
                    job_from_row,
                )?
            }
        };
        tx.commit()?;
        Ok(job)
    }

    pub fn job(&self, id: JobId) -> Result<Job> {
        self.conn
            .query_row(
                &format!("SELECT {JOB_COLUMNS} FROM jobs WHERE id = ?1"),
                [id],
                job_from_row,
            )
            .optional()?
            .ok_or_else(|| Error::NotFound(format!("job {id}")))
    }

    /// The jobs of a meeting, oldest first.
    pub fn jobs(&self, meeting: &MeetingId) -> Result<Vec<Job>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {JOB_COLUMNS} FROM jobs WHERE meeting_id = ?1 ORDER BY id"
        ))?;
        let rows = stmt.query_map([&meeting.0], job_from_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Moves the oldest `queued` job to `running` and counts the attempt. The attempt starts with no progress.
    pub fn start_next_job(&mut self, now_ms: i64) -> Result<Option<Job>> {
        let tx = self.conn.transaction()?;
        let next: Option<JobId> = tx
            .query_row(
                "SELECT id FROM jobs WHERE state = 'queued' ORDER BY id LIMIT 1",
                [],
                |r| r.get(0),
            )
            .optional()?;
        let Some(id) = next else { return Ok(None) };
        tx.execute(
            "UPDATE jobs SET state = 'running', attempts = attempts + 1, started_at_ms = ?2,
               parts_done = NULL, parts_total = NULL, version = version + 1
             WHERE id = ?1",
            params![id, now_ms],
        )?;
        let job = tx.query_row(
            &format!("SELECT {JOB_COLUMNS} FROM jobs WHERE id = ?1"),
            [id],
            job_from_row,
        )?;
        tx.commit()?;
        Ok(Some(job))
    }

    /// Ends a `running` job: `done` without an error, `failed` with one.
    pub fn finish_job(&self, id: JobId, error: Option<&str>, now_ms: i64) -> Result<Job> {
        let state = if error.is_some() {
            JobState::Failed
        } else {
            JobState::Done
        };
        self.conn.execute(
            "UPDATE jobs SET state = ?2, error = ?3, finished_at_ms = ?4, version = version + 1
             WHERE id = ?1 AND state = 'running'",
            params![id, state.as_str(), error, now_ms],
        )?;
        self.job(id)
    }

    /// Puts a `running` job back in the queue. This attempt does not count.
    pub fn requeue_job(&self, id: JobId) -> Result<Job> {
        self.conn.execute(
            "UPDATE jobs SET state = 'queued', attempts = attempts - 1, started_at_ms = NULL,
               parts_done = NULL, parts_total = NULL, version = version + 1
             WHERE id = ?1 AND state = 'running'",
            [id],
        )?;
        self.job(id)
    }

    /// Stores how far a `running` job is.
    pub fn set_job_progress(&self, id: JobId, progress: JobProgress) -> Result<Job> {
        self.conn.execute(
            "UPDATE jobs SET parts_done = ?2, parts_total = ?3, version = version + 1
             WHERE id = ?1 AND state = 'running'",
            params![id, progress.done, progress.of],
        )?;
        self.job(id)
    }

    /// At app launch a `running` job is one that the last run of the app did not finish. It runs again
    /// once: after `max_attempts` attempts it fails. Returns the jobs that changed.
    pub fn recover_jobs(&mut self, max_attempts: u32, now_ms: i64) -> Result<Vec<Job>> {
        let tx = self.conn.transaction()?;
        let interrupted: Vec<JobId> = {
            let mut stmt = tx.prepare("SELECT id FROM jobs WHERE state = 'running' ORDER BY id")?;
            let rows = stmt.query_map([], |r| r.get(0))?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        tx.execute(
            "UPDATE jobs SET state = 'failed', finished_at_ms = ?2, version = version + 1,
               error = 'Bircher stopped ' || attempts || ' times while this job ran.'
             WHERE state = 'running' AND attempts >= ?1",
            params![max_attempts, now_ms],
        )?;
        tx.execute(
            "UPDATE jobs SET state = 'queued', version = version + 1 WHERE state = 'running'",
            [],
        )?;
        let jobs = interrupted
            .into_iter()
            .map(|id| {
                tx.query_row(
                    &format!("SELECT {JOB_COLUMNS} FROM jobs WHERE id = ?1"),
                    [id],
                    job_from_row,
                )
            })
            .collect::<rusqlite::Result<Vec<Job>>>()?;
        tx.commit()?;
        Ok(jobs)
    }

    pub fn inference_run(&self, job: JobId, step: &str) -> Result<Option<InferenceRun>> {
        Ok(self
            .conn
            .query_row(
                &format!(
                    "SELECT {RUN_COLUMNS} FROM inference_runs WHERE job_id = ?1 AND step = ?2"
                ),
                params![job, step],
                run_from_row,
            )
            .optional()?)
    }

    /// Stores the run of a step. A run that the step already has is replaced, so a step never has two.
    pub fn put_inference_run(&self, run: &InferenceRun) -> Result<()> {
        self.conn.execute(
            "INSERT OR REPLACE INTO inference_runs
               (job_id, step, model_id, model_revision, quantisation, prompt_version, input_hash, output,
                duration_ms, created_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                run.job_id,
                run.step,
                run.provenance.model_id,
                run.provenance.model_revision,
                run.provenance.quantisation,
                run.provenance.prompt_version,
                run.input_hash,
                run.output,
                run.duration_ms,
                run.created_at_ms
            ],
        )?;
        Ok(())
    }

    /// The runs of a job in the order of their first call.
    pub fn inference_runs(&self, job: JobId) -> Result<Vec<InferenceRun>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {RUN_COLUMNS} FROM inference_runs WHERE job_id = ?1 ORDER BY created_at_ms, rowid"
        ))?;
        let rows = stmt.query_map([job], run_from_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Copies the WAL into the database file and empties it, so no old page stays in the WAL.
    pub fn checkpoint(&self) -> Result<()> {
        self.conn
            .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))?;
        Ok(())
    }

    /// Applies a lifecycle event to the stored state. Leaving `recording` stamps `ended_at_ms`.
    pub fn transition(
        &self,
        id: &MeetingId,
        event: Lifecycle,
        now_ms: i64,
    ) -> Result<MeetingState> {
        let from = self.meeting(id)?.state;
        let to = from.apply(event)?;
        let ended_at_ms = (from == MeetingState::Recording).then_some(now_ms);
        self.conn.execute(
            "UPDATE meetings SET state = ?2, ended_at_ms = COALESCE(?3, ended_at_ms) WHERE id = ?1",
            params![id.0, to.as_str(), ended_at_ms],
        )?;
        Ok(to)
    }

    /// Makes a draft a stopped meeting whose audio came from a file. The audio is in the folder of the
    /// meeting, sealed with `key`. `started_at_ms` and `ended_at_ms` are the times of the audio.
    pub fn set_imported(
        &self,
        id: &MeetingId,
        key: &DataKey,
        started_at_ms: i64,
        ended_at_ms: i64,
    ) -> Result<()> {
        let to = self.meeting(id)?.state.apply(Lifecycle::Imported)?;
        self.conn.execute(
            "UPDATE meetings SET state = ?2, recording_mode = ?3, audio_key = ?4, started_at_ms = ?5,
               ended_at_ms = ?6 WHERE id = ?1",
            params![
                id.0,
                to.as_str(),
                RecordingMode::Recoverable.as_str(),
                key.as_bytes(),
                started_at_ms,
                ended_at_ms
            ],
        )?;
        Ok(())
    }

    /// Records the session origin from the sidecar's `started` event.
    pub fn set_capture_started(
        &self,
        id: &MeetingId,
        revision: RevisionId,
        started_at_ms: i64,
        asr_model: &str,
    ) -> Result<()> {
        self.conn.execute(
            "UPDATE meetings SET started_at_ms = ?2 WHERE id = ?1",
            params![id.0, started_at_ms],
        )?;
        self.conn.execute(
            "UPDATE transcript_revisions SET asr_model = ?2 WHERE id = ?1",
            params![revision, asr_model],
        )?;
        Ok(())
    }

    /// Moves every meeting left in `recording` to `interrupted` and closes its open segments.
    pub fn recover_interrupted(&mut self, now_ms: i64) -> Result<Vec<MeetingId>> {
        let ids: Vec<MeetingId> = {
            let mut stmt = self
                .conn
                .prepare("SELECT id FROM meetings WHERE state = 'recording'")?;
            let rows = stmt.query_map([], |r| Ok(MeetingId(r.get(0)?)))?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        for id in &ids {
            self.transition(id, Lifecycle::CaptureLost, now_ms)?;
            self.conn.execute(
                "UPDATE transcript_segments SET closed = 1
                 WHERE revision_id IN (SELECT id FROM transcript_revisions WHERE meeting_id = ?1)",
                [&id.0],
            )?;
        }
        Ok(ids)
    }

    pub fn insert_revision(
        &self,
        meeting: &MeetingId,
        source: RevisionSource,
        asr_model: Option<&str>,
        now_ms: i64,
    ) -> Result<RevisionId> {
        insert_revision(&self.conn, meeting, source, asr_model, None, now_ms)
    }

    pub fn upsert_segments(&self, revision: RevisionId, segments: &[Segment]) -> Result<()> {
        upsert_segments(&self.conn, revision, segments)
    }

    /// Stores a complete transcript from the batch ASR as a new revision in one transaction.
    pub fn insert_batch_revision(
        &mut self,
        meeting: &MeetingId,
        asr_model: Option<&str>,
        segments: &[Segment],
        participants: &[Participant],
        now_ms: i64,
    ) -> Result<RevisionId> {
        let tx = self.conn.transaction()?;
        let revision =
            insert_revision(&tx, meeting, RevisionSource::Batch, asr_model, None, now_ms)?;
        upsert_segments(&tx, revision, segments)?;
        insert_participants(&tx, revision, participants)?;
        tx.commit()?;
        Ok(revision)
    }

    /// Stores `segments` and `participants` as a new revision that corrects `base`, in one transaction. The
    /// words still come from the source and the model of `base`.
    pub fn insert_correction(
        &mut self,
        meeting: &MeetingId,
        base: &TranscriptRevision,
        segments: &[Segment],
        participants: &[Participant],
        now_ms: i64,
    ) -> Result<RevisionId> {
        let tx = self.conn.transaction()?;
        let revision = insert_revision(
            &tx,
            meeting,
            base.source,
            base.asr_model.as_deref(),
            Some(base.id),
            now_ms,
        )?;
        upsert_segments(&tx, revision, segments)?;
        insert_participants(&tx, revision, participants)?;
        tx.commit()?;
        Ok(revision)
    }

    /// The speakers of `revision` that have a name, in track and slot order.
    pub fn participants(&self, revision: RevisionId) -> Result<Vec<Participant>> {
        let mut stmt = self.conn.prepare(
            "SELECT track, speaker, name FROM participants WHERE revision_id = ?1 ORDER BY track, speaker",
        )?;
        let rows = stmt.query_map([revision], |r| {
            Ok(Participant {
                track: track(r, 0)?,
                speaker: r.get(1)?,
                name: r.get(2)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Changes the names of `revision` in place. Only the revision of a running capture changes this way.
    pub fn set_participants(
        &mut self,
        revision: RevisionId,
        participants: &[Participant],
    ) -> Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute(
            "DELETE FROM participants WHERE revision_id = ?1",
            [revision],
        )?;
        insert_participants(&tx, revision, participants)?;
        tx.commit()?;
        Ok(())
    }

    /// Each name a speaker has in any meeting, in alphabetical order.
    pub fn participant_names(&self) -> Result<Vec<String>> {
        let mut stmt = self
            .conn
            .prepare("SELECT DISTINCT name FROM participants ORDER BY name COLLATE NOCASE")?;
        let rows = stmt.query_map([], |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn latest_revision(&self, meeting: &MeetingId) -> Result<Option<TranscriptRevision>> {
        Ok(self
            .conn
            .query_row(
                "SELECT id, number, source, asr_model, created_at_ms, corrects FROM transcript_revisions
                 WHERE meeting_id = ?1 ORDER BY number DESC LIMIT 1",
                [&meeting.0],
                |r| {
                    let source: String = r.get(2)?;
                    Ok(TranscriptRevision {
                        id: r.get(0)?,
                        number: r.get(1)?,
                        source: RevisionSource::parse(&source)
                            .ok_or_else(|| bad_text(2, &source))?,
                        asr_model: r.get(3)?,
                        created_at_ms: r.get(4)?,
                        corrects: r.get(5)?,
                    })
                },
            )
            .optional()?)
    }

    pub fn segments(&self, revision: RevisionId) -> Result<Vec<Segment>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, track, start_s, end_s, text, words_json, closed, speaker FROM transcript_segments
             WHERE revision_id = ?1 ORDER BY start_s, track",
        )?;
        let rows = stmt.query_map([revision], |r| {
            let words_json: String = r.get(5)?;
            Ok(Segment {
                id: SegmentId(r.get(0)?),
                track: track(r, 1)?,
                start_s: r.get(2)?,
                end_s: r.get(3)?,
                text: r.get(4)?,
                words: serde_json::from_str(&words_json).map_err(|e| {
                    rusqlite::Error::FromSqlConversionFailure(
                        5,
                        rusqlite::types::Type::Text,
                        Box::new(e),
                    )
                })?,
                speaker: r.get(7)?,
                closed: r.get(6)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn insert_gap(&self, meeting: &MeetingId, gap: &Gap) -> Result<()> {
        self.conn.execute(
            "INSERT INTO capture_gaps (meeting_id, track, start_s, end_s, reason) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![meeting.0, gap.track.as_str(), gap.start_s, gap.end_s, gap.reason.as_str()],
        )?;
        Ok(())
    }

    pub fn gaps(&self, meeting: &MeetingId) -> Result<Vec<Gap>> {
        let mut stmt = self
            .conn
            .prepare("SELECT track, start_s, end_s, reason FROM capture_gaps WHERE meeting_id = ?1 ORDER BY start_s, track")?;
        let rows = stmt.query_map([&meeting.0], |r| {
            let reason: String = r.get(3)?;
            Ok(Gap {
                track: track(r, 0)?,
                start_s: r.get(1)?,
                end_s: r.get(2)?,
                reason: GapReason::parse(&reason).ok_or_else(|| bad_text(3, &reason))?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn insert_sleep(&self, meeting: &MeetingId, sleep: &Sleep) -> Result<()> {
        self.conn.execute(
            "INSERT INTO capture_sleeps (meeting_id, at_s, slept_s, ended) VALUES (?1, ?2, ?3, ?4)",
            params![meeting.0, sleep.at_s, sleep.slept_s, sleep.ended],
        )?;
        Ok(())
    }

    /// In time order. Two sleeps at the same session time keep the order the sidecar reported them in.
    pub fn sleeps(&self, meeting: &MeetingId) -> Result<Vec<Sleep>> {
        let mut stmt = self.conn.prepare(
            "SELECT at_s, slept_s, ended FROM capture_sleeps WHERE meeting_id = ?1 ORDER BY at_s, rowid",
        )?;
        let rows = stmt.query_map([&meeting.0], |r| {
            Ok(Sleep {
                at_s: r.get(0)?,
                slept_s: r.get(1)?,
                ended: r.get(2)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Stores the human notes with their blocks and evidence links in one transaction. The save replaces the
    /// latest revision while its edit burst is open, and starts a new revision otherwise.
    pub fn save_notes(
        &mut self,
        meeting: &MeetingId,
        doc_json: &serde_json::Value,
        blocks: &[NoteBlock],
        links: &[EvidenceLink],
        now_ms: i64,
    ) -> Result<NoteRevisionId> {
        let tx = self.conn.transaction()?;
        let doc_json = serde_json::to_string(doc_json)?;
        let open = tx
            .query_row(
                "SELECT id, kind, created_at_ms, updated_at_ms FROM note_revisions
                 WHERE meeting_id = ?1 ORDER BY number DESC LIMIT 1",
                [&meeting.0],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, i64>(2)?,
                        r.get::<_, i64>(3)?,
                    ))
                },
            )
            .optional()?
            .filter(|(_, kind, created_at_ms, updated_at_ms)| {
                kind == "human"
                    && now_ms - updated_at_ms < NOTE_BURST_QUIET_MS
                    && now_ms - created_at_ms < NOTE_BURST_MAX_MS
            })
            .map(|(id, ..)| id);
        let revision = match open {
            Some(revision) => {
                tx.execute(
                    "UPDATE note_revisions SET doc_json = ?2, updated_at_ms = ?3 WHERE id = ?1",
                    params![revision, doc_json, now_ms],
                )?;
                tx.execute(
                    "DELETE FROM evidence_links WHERE note_revision_id = ?1",
                    [revision],
                )?;
                tx.execute(
                    "DELETE FROM note_blocks WHERE note_revision_id = ?1",
                    [revision],
                )?;
                revision
            }
            None => {
                tx.execute(
                    "INSERT INTO note_revisions (meeting_id, number, kind, doc_json, created_at_ms, updated_at_ms)
                     VALUES (?1, (SELECT COALESCE(MAX(number), 0) + 1 FROM note_revisions WHERE meeting_id = ?1), 'human', ?2, ?3, ?3)",
                    params![meeting.0, doc_json, now_ms],
                )?;
                tx.last_insert_rowid()
            }
        };
        {
            let mut block_stmt = tx.prepare(
                "INSERT INTO note_blocks (note_revision_id, block_id, typed_at_s, text) VALUES (?1, ?2, ?3, ?4)",
            )?;
            for b in blocks {
                block_stmt.execute(params![revision, b.block_id.0, b.typed_at_s, b.text])?;
            }
            let mut link_stmt = tx.prepare(
                "INSERT INTO evidence_links (note_revision_id, block_id, segment_id, kind) VALUES (?1, ?2, ?3, 'typed_during')",
            )?;
            for l in links {
                link_stmt.execute(params![revision, l.block_id.0, l.segment_id.0])?;
            }
        }
        tx.commit()?;
        Ok(revision)
    }

    /// Stores a note that the language model wrote, with the sources of its blocks, in one transaction.
    /// `Job`: the revision of that job. A second attempt of the job replaces what the first one stored.
    /// `Revision`: that revision, for an edit of the user.
    pub fn save_generated_note(
        &mut self,
        meeting: &MeetingId,
        target: GeneratedTarget,
        doc_json: &serde_json::Value,
        blocks: &[NoteBlock],
        sources: &[(BlockId, StoredSource)],
        now_ms: i64,
    ) -> Result<NoteRevisionId> {
        let tx = self.conn.transaction()?;
        let doc_json = serde_json::to_string(doc_json)?;
        let existing: Option<NoteRevisionId> = match target {
            GeneratedTarget::Job(job, _) => tx
                .query_row(
                    "SELECT id FROM note_revisions WHERE meeting_id = ?1 AND job_id = ?2",
                    params![meeting.0, job],
                    |r| r.get(0),
                )
                .optional()?,
            GeneratedTarget::Revision(revision) => Some(
                tx.query_row(
                    "SELECT id FROM note_revisions WHERE meeting_id = ?1 AND id = ?2 AND kind = 'generated'",
                    params![meeting.0, revision],
                    |r| r.get(0),
                )
                .optional()?
                .ok_or_else(|| Error::NotFound(format!("enhanced note {revision}")))?,
            ),
        };
        let revision = match existing {
            Some(revision) => {
                tx.execute(
                    "UPDATE note_revisions SET doc_json = ?2, updated_at_ms = ?3 WHERE id = ?1",
                    params![revision, doc_json, now_ms],
                )?;
                // An edit of the user keeps the template of the note. A second attempt of the job has its own.
                if let GeneratedTarget::Job(_, template) = target {
                    tx.execute(
                        "UPDATE note_revisions SET template = ?2 WHERE id = ?1",
                        params![revision, template.as_str()],
                    )?;
                }
                for table in ["note_citations", "evidence_links", "note_blocks"] {
                    tx.execute(
                        &format!("DELETE FROM {table} WHERE note_revision_id = ?1"),
                        [revision],
                    )?;
                }
                revision
            }
            None => {
                let GeneratedTarget::Job(job, template) = target else {
                    unreachable!("a revision target exists")
                };
                tx.execute(
                    "INSERT INTO note_revisions (meeting_id, number, kind, doc_json, created_at_ms, updated_at_ms, job_id, template)
                     VALUES (?1, (SELECT COALESCE(MAX(number), 0) + 1 FROM note_revisions WHERE meeting_id = ?1),
                             'generated', ?2, ?3, ?3, ?4, ?5)",
                    params![meeting.0, doc_json, now_ms, job, template.as_str()],
                )?;
                tx.last_insert_rowid()
            }
        };
        {
            let mut block = tx.prepare(
                "INSERT INTO note_blocks (note_revision_id, block_id, typed_at_s, text) VALUES (?1, ?2, NULL, ?3)",
            )?;
            for b in blocks {
                block.execute(params![revision, b.block_id.0, b.text])?;
            }
            let mut segment = tx.prepare(
                "INSERT INTO evidence_links (note_revision_id, block_id, segment_id, kind)
                 SELECT ?1, ?2, s.id, 'cited' FROM transcript_segments s
                 JOIN transcript_revisions r ON r.id = s.revision_id
                 WHERE s.id = ?3 AND r.meeting_id = ?4",
            )?;
            let mut note = tx.prepare(
                "INSERT INTO note_citations (note_revision_id, block_id, source_revision_id, source_block_id)
                 SELECT ?1, ?2, b.note_revision_id, b.block_id FROM note_blocks b
                 JOIN note_revisions r ON r.id = b.note_revision_id
                 WHERE b.note_revision_id = ?3 AND b.block_id = ?4 AND r.meeting_id = ?5 AND r.kind = 'human'",
            )?;
            for (block_id, source) in sources {
                // The source must be text of this meeting. A source that is not gives no row.
                let stored = match source {
                    StoredSource::Segment(id) => {
                        segment.execute(params![revision, block_id.0, id.0, meeting.0])?
                    }
                    StoredSource::Note {
                        revision: from,
                        block,
                    } => note.execute(params![revision, block_id.0, from, block.0, meeting.0])?,
                };
                if stored != 1 {
                    return Err(Error::Invalid(format!(
                        "the source {source:?} of block {block_id} is not text of this meeting"
                    )));
                }
            }
        }
        tx.commit()?;
        Ok(revision)
    }

    /// The latest note of kind `generated`, with the text of each source.
    pub fn latest_generated_note(&self, meeting: &MeetingId) -> Result<Option<EnhancedNote>> {
        self.generated_note(meeting, None)
    }

    /// One note of kind `generated` of the meeting: the given revision, or the latest.
    pub fn generated_note(
        &self,
        meeting: &MeetingId,
        revision: Option<NoteRevisionId>,
    ) -> Result<Option<EnhancedNote>> {
        let Some((id, number, doc_json, created_at_ms, template)) = self
            .conn
            .query_row(
                "SELECT id, number, doc_json, created_at_ms, template FROM note_revisions
                 WHERE meeting_id = ?1 AND kind = 'generated' AND (?2 IS NULL OR id = ?2)
                 ORDER BY number DESC LIMIT 1",
                params![meeting.0, revision],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, i64>(3)?,
                        r.get::<_, Option<String>>(4)?,
                    ))
                },
            )
            .optional()?
        else {
            return Ok(None);
        };
        let blocks = self.note_blocks(id)?;
        let mut citations: Vec<Citation> = {
            let mut stmt = self.conn.prepare(
                "SELECT l.block_id, s.id, s.track, s.start_s, s.end_s, s.text FROM evidence_links l
                 JOIN transcript_segments s ON s.id = l.segment_id
                 WHERE l.note_revision_id = ?1 AND l.kind = 'cited' ORDER BY l.rowid",
            )?;
            let rows = stmt.query_map([id], |r| {
                Ok(Citation {
                    block_id: BlockId(r.get(0)?),
                    passage: Passage::Segment {
                        segment_id: SegmentId(r.get(1)?),
                        track: track(r, 2)?,
                        start_s: r.get(3)?,
                        end_s: r.get(4)?,
                        text: r.get(5)?,
                    },
                })
            })?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        {
            let mut stmt = self.conn.prepare(
                "SELECT c.block_id, c.source_revision_id, c.source_block_id, b.text FROM note_citations c
                 JOIN note_blocks b ON b.note_revision_id = c.source_revision_id AND b.block_id = c.source_block_id
                 WHERE c.note_revision_id = ?1 ORDER BY c.rowid",
            )?;
            let rows = stmt.query_map([id], |r| {
                Ok(Citation {
                    block_id: BlockId(r.get(0)?),
                    passage: Passage::Note {
                        note_revision_id: r.get(1)?,
                        note_block_id: BlockId(r.get(2)?),
                        text: r.get(3)?,
                    },
                })
            })?;
            for row in rows {
                citations.push(row?);
            }
        }
        let order = |c: &Citation| blocks.iter().position(|b| b.block_id == c.block_id);
        citations.sort_by_key(order);
        Ok(Some(EnhancedNote {
            revision: NoteRevision {
                id,
                number,
                doc_json: serde_json::from_str(&doc_json)?,
                blocks,
                created_at_ms,
            },
            template: template
                .as_deref()
                .and_then(TemplateId::parse)
                .unwrap_or_default(),
            citations,
        }))
    }

    fn note_blocks(&self, revision: NoteRevisionId) -> Result<Vec<NoteBlock>> {
        let mut stmt = self.conn.prepare(
            "SELECT block_id, typed_at_s, text FROM note_blocks WHERE note_revision_id = ?1 ORDER BY rowid",
        )?;
        let rows = stmt.query_map([revision], |r| {
            Ok(NoteBlock {
                block_id: BlockId(r.get(0)?),
                typed_at_s: r.get(1)?,
                text: r.get(2)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// The latest job of a kind for a meeting, in any state.
    pub fn latest_job(&self, meeting: &MeetingId, kind: JobKind) -> Result<Option<Job>> {
        Ok(self
            .conn
            .query_row(
                &format!(
                    "SELECT {JOB_COLUMNS} FROM jobs WHERE meeting_id = ?1 AND kind = ?2 ORDER BY id DESC LIMIT 1"
                ),
                params![meeting.0, kind.as_str()],
                job_from_row,
            )
            .optional()?)
    }

    pub fn latest_notes(
        &self,
        meeting: &MeetingId,
    ) -> Result<Option<(NoteRevision, Vec<EvidenceLink>)>> {
        let Some((id, number, doc_json, created_at_ms)) = self
            .conn
            .query_row(
                "SELECT id, number, doc_json, created_at_ms FROM note_revisions
                 WHERE meeting_id = ?1 AND kind = 'human' ORDER BY number DESC LIMIT 1",
                [&meeting.0],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, i64>(3)?,
                    ))
                },
            )
            .optional()?
        else {
            return Ok(None);
        };
        let blocks = {
            let mut stmt = self
                .conn
                .prepare("SELECT block_id, typed_at_s, text FROM note_blocks WHERE note_revision_id = ?1 ORDER BY rowid")?;
            let rows = stmt.query_map([id], |r| {
                Ok(NoteBlock {
                    block_id: BlockId(r.get(0)?),
                    typed_at_s: r.get(1)?,
                    text: r.get(2)?,
                })
            })?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        let links = {
            let mut stmt = self.conn.prepare(
                "SELECT block_id, segment_id FROM evidence_links WHERE note_revision_id = ?1 ORDER BY rowid",
            )?;
            let rows = stmt.query_map([id], |r| {
                Ok(EvidenceLink {
                    block_id: BlockId(r.get(0)?),
                    segment_id: SegmentId(r.get(1)?),
                    kind: EvidenceKind::TypedDuring,
                })
            })?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        let revision = NoteRevision {
            id,
            number,
            doc_json: serde_json::from_str(&doc_json)?,
            blocks,
            created_at_ms,
        };
        Ok(Some((revision, links)))
    }
}

/// Replaces a plain database with an encrypted copy (docs/architecture.md, "Encryption at rest"). The plain
/// file keeps its rows until one rename puts the checked copy in its place, so a crash at any step leaves a
/// database that opens, and the next open converts it again.
fn encrypt_plain_file(path: &Path, key: &DataKey) -> Result<()> {
    let copy = with_suffix(path, ".encrypting");
    remove_copy(&copy)
        .map_err(Error::from)
        .and_then(|()| replace_with_encrypted_copy(path, &copy, key))
        .map_err(|e| {
            let _ = remove_copy(&copy);
            match e {
                Error::Conversion(_) => e,
                e => Error::Conversion(e.to_string()),
            }
        })
}

/// A stale journal next to a new copy would be rolled back into it.
fn remove_copy(copy: &Path) -> io::Result<()> {
    for suffix in ["", "-journal", "-wal", "-shm"] {
        match fs::remove_file(with_suffix(copy, suffix)) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
    }
    Ok(())
}

fn replace_with_encrypted_copy(path: &Path, copy: &Path, key: &DataKey) -> Result<()> {
    let plain = Connection::open(path)?;
    // Keeps every other connection out of the plain file until this one closes after the rename, so no row
    // reaches the plain file after the export.
    plain.pragma_update(Some("main"), "locking_mode", "EXCLUSIVE")?;
    // Folds the WAL into the file, so the export sees every row and no plain WAL outlives the conversion.
    // SQLite returns the old mode, with no error, when it cannot change it.
    let mode: String =
        plain.pragma_update_and_check(None, "journal_mode", "DELETE", |r| r.get(0))?;
    if mode != "delete" {
        return Err(Error::Conversion(format!(
            "{} stays in journal mode {mode}",
            path.display()
        )));
    }
    let version: i64 = plain.pragma_query_value(None, "user_version", |r| r.get(0))?;
    plain.execute(
        "ATTACH DATABASE ?1 AS encrypted KEY ?2",
        params![copy.to_string_lossy(), raw_key(key)],
    )?;
    plain.query_row("SELECT sqlcipher_export('encrypted')", [], |_| Ok(()))?;
    // `sqlcipher_export` copies the schema and the rows but not the schema version.
    plain.pragma_update(Some("encrypted"), "user_version", version)?;
    compare_row_counts(&plain, path)?;
    plain.execute_batch("DETACH DATABASE encrypted")?;

    let encrypted = unlock(Connection::open(copy)?, copy, key)?;
    let copied: i64 = encrypted.pragma_query_value(None, "user_version", |r| r.get(0))?;
    let integrity = encrypted
        .prepare("PRAGMA integrity_check")?
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    encrypted.close().map_err(|(_, e)| e)?;
    if copied != version || integrity != ["ok"] {
        return Err(Error::Conversion(format!(
            "the encrypted copy {} has schema version {copied} and integrity {integrity:?}; {} has version {version}",
            copy.display(),
            path.display()
        )));
    }
    File::open(copy)?.sync_all()?;
    fs::rename(copy, path)?;
    let dir = path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    File::open(dir)?.sync_all()?;
    drop(plain);
    Ok(())
}

/// Compares the row count of every table in the plain database with the attached copy.
fn compare_row_counts(plain: &Connection, path: &Path) -> Result<()> {
    let tables = plain
        .prepare("SELECT name FROM main.sqlite_master WHERE type = 'table'")?
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for table in tables {
        let quoted = format!("\"{}\"", table.replace('"', "\"\""));
        let (rows, copied): (i64, i64) = plain.query_row(
            &format!(
                "SELECT (SELECT count(*) FROM main.{quoted}), (SELECT count(*) FROM encrypted.{quoted})"
            ),
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        if rows != copied {
            return Err(Error::Conversion(format!(
                "the encrypted copy has {copied} rows in {table}; {} has {rows}",
                path.display()
            )));
        }
    }
    Ok(())
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

/// Gives SQLCipher the key and proves that it opens the file, because SQLCipher reads nothing before the first
/// query.
fn unlock(conn: Connection, path: &Path, key: &DataKey) -> Result<Connection> {
    // The statement holds the key, so its error is not passed on.
    conn.pragma_update(None, "key", raw_key(key)).map_err(|_| {
        Error::Key(format!(
            "cannot give the key to the database {}",
            path.display()
        ))
    })?;
    match conn.query_row("SELECT count(*) FROM sqlite_master", [], |r| {
        r.get::<_, i64>(0)
    }) {
        Ok(_) => Ok(conn),
        Err(e) if e.sqlite_error_code() == Some(ErrorCode::NotADatabase) => Err(Error::Key(
            format!("the key does not open the database {}", path.display()),
        )),
        Err(e) => Err(e.into()),
    }
}

/// SQLCipher's raw key syntax: the 32 bytes are the AES key itself, with no key derivation.
fn raw_key(key: &DataKey) -> String {
    format!("x'{}'", key.to_hex())
}

fn insert_revision(
    conn: &Connection,
    meeting: &MeetingId,
    source: RevisionSource,
    asr_model: Option<&str>,
    corrects: Option<RevisionId>,
    now_ms: i64,
) -> Result<RevisionId> {
    conn.execute(
        "INSERT INTO transcript_revisions (meeting_id, number, source, asr_model, created_at_ms, corrects)
         VALUES (?1, (SELECT COALESCE(MAX(number), 0) + 1 FROM transcript_revisions WHERE meeting_id = ?1), ?2, ?3, ?4, ?5)",
        params![meeting.0, source.as_str(), asr_model, now_ms, corrects],
    )?;
    Ok(conn.last_insert_rowid())
}

fn insert_participants(
    conn: &Connection,
    revision: RevisionId,
    participants: &[Participant],
) -> Result<()> {
    let mut stmt = conn.prepare_cached(
        "INSERT INTO participants (revision_id, track, speaker, name) VALUES (?1, ?2, ?3, ?4)",
    )?;
    for p in participants {
        stmt.execute(params![revision, p.track.as_str(), p.speaker, p.name])?;
    }
    Ok(())
}

fn upsert_segments(conn: &Connection, revision: RevisionId, segments: &[Segment]) -> Result<()> {
    let mut stmt = conn.prepare_cached(
        "INSERT INTO transcript_segments (id, revision_id, track, start_s, end_s, text, words_json, closed, speaker)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
         ON CONFLICT (id) DO UPDATE SET start_s = excluded.start_s, end_s = excluded.end_s,
           text = excluded.text, words_json = excluded.words_json, closed = excluded.closed,
           speaker = excluded.speaker",
    )?;
    for s in segments {
        stmt.execute(params![
            s.id.0,
            revision,
            s.track.as_str(),
            s.start_s,
            s.end_s,
            s.text,
            serde_json::to_string(&s.words)?,
            s.closed,
            s.speaker
        ])?;
    }
    Ok(())
}

/// A row of `MEETING_COLUMNS`.
fn meeting_row(r: &Row, retention: Retention) -> rusqlite::Result<Meeting> {
    let state = meeting_state(r, 6)?;
    let recording_mode = r
        .get::<_, Option<String>>(8)?
        .map(|s| RecordingMode::parse(&s).ok_or_else(|| bad_text(8, &s)))
        .transpose()?;
    let created_at_ms: i64 = r.get(2)?;
    let ended_at_ms: Option<i64> = r.get(4)?;
    // A meeting from an old file ended before it came to this Mac. Its audio is here from the import.
    let audio_kept_from_ms = ended_at_ms.map(|end| end.max(created_at_ms));
    Ok(Meeting {
        id: MeetingId(r.get(0)?),
        title: r.get(1)?,
        created_at_ms,
        started_at_ms: r.get(3)?,
        ended_at_ms,
        timezone: r.get(5)?,
        state,
        audio_dir: r.get(7)?,
        recording_mode,
        audio: MeetingAudio::of(
            state,
            recording_mode,
            audio_kept_from_ms,
            r.get(9)?,
            retention,
        ),
        capture_scope: r
            .get::<_, Option<String>>(10)?
            .map(|json| serde_json::from_str(&json).map_err(|_| bad_text(10, &json)))
            .transpose()?,
        program_access: r.get(11)?,
    })
}

fn meeting_state(r: &Row, i: usize) -> rusqlite::Result<MeetingState> {
    let s: String = r.get(i)?;
    MeetingState::parse(&s).ok_or_else(|| bad_text(i, &s))
}

fn track(r: &Row, i: usize) -> rusqlite::Result<Track> {
    let s: String = r.get(i)?;
    Track::parse(&s).ok_or_else(|| bad_text(i, &s))
}

fn run_from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<InferenceRun> {
    Ok(InferenceRun {
        job_id: r.get(0)?,
        step: r.get(1)?,
        provenance: Provenance {
            model_id: r.get(2)?,
            model_revision: r.get(3)?,
            quantisation: r.get(4)?,
            prompt_version: r.get(5)?,
        },
        input_hash: r.get(6)?,
        output: r.get(7)?,
        duration_ms: r.get(8)?,
        created_at_ms: r.get(9)?,
    })
}

fn job_from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Job> {
    let (kind, state): (String, String) = (r.get(2)?, r.get(3)?);
    Ok(Job {
        id: r.get(0)?,
        meeting_id: MeetingId(r.get(1)?),
        kind: JobKind::parse(&kind).ok_or_else(|| bad_text(2, &kind))?,
        state: JobState::parse(&state).ok_or_else(|| bad_text(3, &state))?,
        attempts: r.get(4)?,
        error: r.get(5)?,
        created_at_ms: r.get(6)?,
        started_at_ms: r.get(7)?,
        finished_at_ms: r.get(8)?,
        progress: match (r.get(9)?, r.get(10)?) {
            (Some(done), Some(of)) => Some(JobProgress { done, of }),
            _ => None,
        },
        version: r.get(11)?,
    })
}

fn bad_text(i: usize, value: &str) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(
        i,
        rusqlite::types::Type::Text,
        format!("unexpected value {value:?}").into(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meeting(id: &str, created_at_ms: i64, state: MeetingState) -> Meeting {
        Meeting {
            id: MeetingId(id.into()),
            title: format!("Meeting {id}"),
            created_at_ms,
            started_at_ms: None,
            ended_at_ms: None,
            timezone: "Europe/Paris".into(),
            state,
            audio_dir: format!("/data/meetings/{id}"),
            recording_mode: None,
            audio: MeetingAudio::None,
            capture_scope: None,
            program_access: false,
        }
    }

    fn segment(id: &str, track: Track, start_s: f64, text: &str, closed: bool) -> Segment {
        Segment {
            id: SegmentId(id.into()),
            track,
            start_s,
            end_s: start_s + 1.0,
            text: text.into(),
            words: vec![Word {
                w: text.into(),
                s: start_s,
                e: start_s + 1.0,
                c: 0.9,
            }],
            speaker: None,
            closed,
        }
    }

    /// The sorted names of the files in `dir` whose bytes contain `text`.
    fn files_containing(dir: &Path, text: impl AsRef<[u8]>) -> Vec<String> {
        let text = text.as_ref();
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| {
                path.is_file()
                    && std::fs::read(path)
                        .unwrap()
                        .windows(text.len())
                        .any(|w| w == text)
            })
            .map(|path| path.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    fn open_error(path: &Path, key: &DataKey) -> String {
        match Store::open(path, key) {
            Ok(_) => panic!("{} opened", path.display()),
            Err(e) => e.to_string(),
        }
    }

    const NONE: Vec<String> = Vec::new();

    #[test]
    fn a_new_database_file_and_its_wal_are_encrypted() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bircher.db");
        let store = Store::open(&path, &DataKey::generate().unwrap()).unwrap();
        store
            .insert_meeting(&Meeting {
                title: "Quarterly pricing review".into(),
                ..meeting("m1", 1, MeetingState::Draft)
            })
            .unwrap();
        assert!(dir.path().join("bircher.db-wal").exists());
        assert_eq!(files_containing(dir.path(), "pricing"), NONE);
        drop(store);

        assert_eq!(files_containing(dir.path(), "SQLite format 3"), NONE);
        assert_eq!(files_containing(dir.path(), "pricing"), NONE);
        assert_eq!(
            Connection::open(&path)
                .unwrap()
                .query_row("SELECT count(*) FROM sqlite_master", [], |r| r
                    .get::<_, i64>(0))
                .unwrap_err()
                .sqlite_error_code(),
            Some(rusqlite::ErrorCode::NotADatabase)
        );
    }

    #[test]
    fn only_the_same_key_reopens_an_encrypted_database() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bircher.db");
        let key = DataKey::generate().unwrap();
        let store = Store::open(&path, &key).unwrap();
        store
            .insert_meeting(&meeting("m1", 1, MeetingState::Draft))
            .unwrap();
        drop(store);

        let store = Store::open(&path, &key).unwrap();
        assert_eq!(
            store.meeting(&MeetingId("m1".into())).unwrap().title,
            "Meeting m1"
        );
        drop(store);
        assert_eq!(
            open_error(&path, &DataKey::generate().unwrap()),
            format!("key: the key does not open the database {}", path.display())
        );
    }

    /// A plain version-2 database as milestone 1 left it after a crash: in WAL mode, with its rows still in the
    /// WAL.
    fn crashed_plain_version_2_database(dir: &Path) {
        let live = tempfile::tempdir().unwrap();
        let old = Connection::open(live.path().join("bircher.db")).unwrap();
        old.pragma_update(None, "journal_mode", "WAL").unwrap();
        old.execute_batch(MIGRATIONS[0]).unwrap();
        old.execute_batch(MIGRATIONS[1]).unwrap();
        old.pragma_update(None, "user_version", 2).unwrap();
        old.execute_batch(
            r#"INSERT INTO meetings VALUES ('m1', 'Old pricing review', 1, NULL, NULL, 'UTC', 'stopped', '/tmp/m1');
               INSERT INTO note_revisions (meeting_id, number, kind, doc_json, created_at_ms, updated_at_ms)
               VALUES ('m1', 1, 'human', '{"type":"doc"}', 1000, 2000);"#,
        )
        .unwrap();
        for name in ["bircher.db", "bircher.db-wal"] {
            std::fs::copy(live.path().join(name), dir.join(name)).unwrap();
        }
    }

    fn file_names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn a_plain_database_from_milestone_1_is_encrypted_when_it_opens() {
        let dir = tempfile::tempdir().unwrap();
        crashed_plain_version_2_database(dir.path());
        assert_eq!(
            files_containing(dir.path(), "Old pricing review"),
            ["bircher.db-wal"]
        );

        let key = DataKey::generate().unwrap();
        let store = Store::open(&dir.path().join("bircher.db"), &key).unwrap();
        assert_eq!(store.schema_version().unwrap(), MIGRATIONS.len());
        let id = MeetingId("m1".into());
        assert_eq!(store.meeting(&id).unwrap().title, "Old pricing review");
        assert_eq!(
            store.latest_notes(&id).unwrap().unwrap().0.doc_json,
            serde_json::json!({"type": "doc"})
        );
        drop(store);

        assert_eq!(file_names(dir.path()), ["bircher.db"]);
        assert_eq!(files_containing(dir.path(), "SQLite format 3"), NONE);
        assert_eq!(files_containing(dir.path(), "Old pricing review"), NONE);
        let store = Store::open(&dir.path().join("bircher.db"), &key).unwrap();
        assert_eq!(store.meeting(&id).unwrap().title, "Old pricing review");
    }

    #[test]
    fn a_copy_left_by_a_crashed_conversion_is_replaced() {
        let dir = tempfile::tempdir().unwrap();
        crashed_plain_version_2_database(dir.path());
        for suffix in ["", "-journal", "-wal", "-shm"] {
            let name = format!("bircher.db.encrypting{suffix}");
            std::fs::write(dir.path().join(name), [0x5a; 1000]).unwrap();
        }

        let store = Store::open(
            &dir.path().join("bircher.db"),
            &DataKey::generate().unwrap(),
        )
        .unwrap();
        assert_eq!(
            store.meeting(&MeetingId("m1".into())).unwrap().title,
            "Old pricing review"
        );
        drop(store);
        assert_eq!(file_names(dir.path()), ["bircher.db"]);
    }

    fn old_title(conn: &Connection) -> String {
        conn.query_row("SELECT title FROM meetings WHERE id = 'm1'", [], |r| {
            r.get(0)
        })
        .unwrap()
    }

    /// Sets the page type byte of the table's root page to 0xff, as a damaged disk block would, so every read of
    /// the table fails. Returns the byte's offset and its old value.
    fn damage_root_page(path: &Path, table: &str) -> (usize, u8) {
        let conn = Connection::open(path).unwrap();
        conn.pragma_update(None, "journal_mode", "DELETE").unwrap();
        let page_size: i64 = conn
            .pragma_query_value(None, "page_size", |r| r.get(0))
            .unwrap();
        let root: i64 = conn
            .query_row(
                "SELECT rootpage FROM sqlite_master WHERE name = ?1",
                [table],
                |r| r.get(0),
            )
            .unwrap();
        drop(conn);
        let offset = ((root - 1) * page_size) as usize;
        let mut bytes = std::fs::read(path).unwrap();
        let old = std::mem::replace(&mut bytes[offset], 0xff);
        std::fs::write(path, bytes).unwrap();
        (offset, old)
    }

    #[test]
    fn a_conversion_that_fails_midway_leaves_the_plain_database_and_no_copy() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bircher.db");
        crashed_plain_version_2_database(dir.path());
        let (offset, page_type) = damage_root_page(&path, "evidence_links");

        let key = DataKey::generate().unwrap();
        assert_eq!(
            open_error(&path, &key),
            "database conversion: database: database disk image is malformed"
        );
        assert_eq!(file_names(dir.path()), ["bircher.db"]);
        assert_eq!(DatabaseFile::at(&path).unwrap(), DatabaseFile::Plain);
        assert_eq!(
            old_title(&Connection::open(&path).unwrap()),
            "Old pricing review"
        );

        let mut bytes = std::fs::read(&path).unwrap();
        bytes[offset] = page_type;
        std::fs::write(&path, bytes).unwrap();
        let store = Store::open(&path, &key).unwrap();
        assert_eq!(
            store.meeting(&MeetingId("m1".into())).unwrap().title,
            "Old pricing review"
        );
    }

    #[test]
    fn a_conversion_fails_while_an_old_build_has_the_plain_database_open() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bircher.db");
        crashed_plain_version_2_database(dir.path());
        let old_build = Connection::open(&path).unwrap();
        assert_eq!(old_title(&old_build), "Old pricing review");

        assert_eq!(
            open_error(&path, &DataKey::generate().unwrap()),
            "database conversion: database: database is locked"
        );
        assert_eq!(
            file_names(dir.path()),
            ["bircher.db", "bircher.db-shm", "bircher.db-wal"]
        );
        assert_eq!(DatabaseFile::at(&path).unwrap(), DatabaseFile::Plain);
        assert_eq!(old_title(&old_build), "Old pricing review");
    }

    #[test]
    fn a_meeting_keeps_the_audio_key_it_was_given() {
        let store = Store::open_in_memory().unwrap();
        let id = MeetingId("m1".into());
        store
            .insert_meeting(&meeting("m1", 1, MeetingState::Draft))
            .unwrap();
        assert_eq!(store.audio_key(&id).unwrap(), None);

        let key = DataKey::generate().unwrap();
        store
            .set_recording(&id, RecordingMode::Recoverable, Some(&key))
            .unwrap();
        assert_eq!(store.audio_key(&id).unwrap(), Some(key.clone()));
        assert_eq!(
            store.meeting(&id).unwrap().recording_mode,
            Some(RecordingMode::Recoverable)
        );
        store
            .set_recording(&id, RecordingMode::MemoryOnly, None)
            .unwrap();
        assert_eq!(store.audio_key(&id).unwrap(), None);
        assert_eq!(
            store.meeting(&id).unwrap().recording_mode,
            Some(RecordingMode::MemoryOnly)
        );
        assert!(matches!(
            store.set_recording(
                &MeetingId("nope".into()),
                RecordingMode::Recoverable,
                Some(&key)
            ),
            Err(Error::NotFound(_))
        ));
    }

    #[test]
    fn a_deleted_audio_key_leaves_no_copy_in_the_database_files() {
        let dir = tempfile::tempdir().unwrap();
        // A plain file, so the test can look for the key's bytes in it.
        let store = Store::init(Connection::open(dir.path().join("bircher.db")).unwrap()).unwrap();
        let id = MeetingId("m1".into());
        // A title longer than a page puts the key on an overflow page, which the update frees.
        store
            .insert_meeting(&Meeting {
                title: "Quarterly pricing review ".repeat(200),
                ..meeting("m1", 1, MeetingState::Stopped)
            })
            .unwrap();
        let key = DataKey::generate().unwrap();
        store
            .set_recording(&id, RecordingMode::Recoverable, Some(&key))
            .unwrap();
        store.checkpoint().unwrap();
        assert_eq!(files_containing(dir.path(), key.as_bytes()), ["bircher.db"]);

        store.mark_audio_deleted(&id, 99).unwrap();
        store.checkpoint().unwrap();
        assert_eq!(files_containing(dir.path(), key.as_bytes()), NONE);
        assert_eq!(store.audio_key(&id).unwrap(), None);
        assert_eq!(
            store.meeting(&id).unwrap().audio,
            MeetingAudio::Deleted { at_ms: 99 }
        );
    }

    #[test]
    fn a_database_file_is_missing_plain_or_encrypted_by_its_first_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bircher.db");
        assert_eq!(DatabaseFile::at(&path).unwrap(), DatabaseFile::Missing);
        std::fs::write(&path, b"").unwrap();
        assert_eq!(DatabaseFile::at(&path).unwrap(), DatabaseFile::Missing);
        std::fs::write(&path, b"SQLite format 3\0\x10\x00").unwrap();
        assert_eq!(DatabaseFile::at(&path).unwrap(), DatabaseFile::Plain);
        std::fs::write(&path, b"SQLite format 3").unwrap();
        assert_eq!(DatabaseFile::at(&path).unwrap(), DatabaseFile::Encrypted);
        std::fs::write(&path, [0x8c; 4096]).unwrap();
        assert_eq!(DatabaseFile::at(&path).unwrap(), DatabaseFile::Encrypted);
    }

    #[test]
    fn migrations_run_once_and_keep_data_across_opens() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bircher.db");
        let key = DataKey::generate().unwrap();
        let store = Store::open(&path, &key).unwrap();
        assert_eq!(store.schema_version().unwrap(), MIGRATIONS.len());
        store
            .insert_meeting(&meeting("m1", 1, MeetingState::Draft))
            .unwrap();
        drop(store);
        let store = Store::open(&path, &key).unwrap();
        assert_eq!(store.schema_version().unwrap(), MIGRATIONS.len());
        assert_eq!(
            store.meeting(&MeetingId("m1".into())).unwrap().title,
            "Meeting m1"
        );
    }

    #[test]
    fn a_version_1_database_migrates_and_its_notes_keep_their_edit_burst() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bircher.db");
        let old = Connection::open(&path).unwrap();
        old.execute_batch(MIGRATIONS[0]).unwrap();
        old.pragma_update(None, "user_version", 1).unwrap();
        old.execute_batch(
            "INSERT INTO meetings VALUES ('m1', 'Old', 1, NULL, NULL, 'UTC', 'draft', '/tmp/m1');
             INSERT INTO note_revisions (meeting_id, number, kind, doc_json, created_at_ms)
             VALUES ('m1', 1, 'human', '{}', 1000000);",
        )
        .unwrap();
        drop(old);

        let mut store = Store::open(&path, &DataKey::generate().unwrap()).unwrap();
        assert_eq!(store.schema_version().unwrap(), MIGRATIONS.len());
        let id = MeetingId("m1".into());
        store
            .save_notes(
                &id,
                &serde_json::json!({"type": "doc"}),
                &[],
                &[],
                1_010_000,
            )
            .unwrap();
        assert_eq!(store.latest_notes(&id).unwrap().unwrap().0.number, 1);
    }

    #[test]
    fn a_version_3_database_migrates_and_its_recorded_meetings_become_recoverable() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bircher.db");
        let old = Connection::open(&path).unwrap();
        for sql in &MIGRATIONS[..3] {
            old.execute_batch(sql).unwrap();
        }
        old.pragma_update(None, "user_version", 3).unwrap();
        old.execute_batch(
            "INSERT INTO meetings (id, title, created_at_ms, started_at_ms, ended_at_ms, timezone, state, audio_dir)
             VALUES ('rec', 'Recorded', 1, 1764190000000, 1764190040000, 'UTC', 'stopped', '/tmp/rec'),
                    ('draft', 'Draft', 2, NULL, NULL, 'UTC', 'draft', '/tmp/draft');",
        )
        .unwrap();
        drop(old);

        let store = Store::open(&path, &DataKey::generate().unwrap()).unwrap();
        assert_eq!(store.schema_version().unwrap(), MIGRATIONS.len());
        let recorded = store.meeting(&MeetingId("rec".into())).unwrap();
        assert_eq!(
            (recorded.recording_mode, recorded.audio),
            (
                Some(RecordingMode::Recoverable),
                MeetingAudio::Kept {
                    delete_after_ms: Some(1_764_794_840_000)
                }
            )
        );
        let draft = store.meeting(&MeetingId("draft".into())).unwrap();
        assert_eq!(
            (draft.recording_mode, draft.audio),
            (None, MeetingAudio::None)
        );
    }

    #[test]
    fn a_version_4_database_migrates_and_its_meetings_have_no_capture_scope() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bircher.db");
        let old = Connection::open(&path).unwrap();
        for sql in &MIGRATIONS[..4] {
            old.execute_batch(sql).unwrap();
        }
        old.pragma_update(None, "user_version", 4).unwrap();
        old.execute_batch(
            "INSERT INTO meetings (id, title, created_at_ms, started_at_ms, ended_at_ms, timezone, state, audio_dir,
               recording_mode)
             VALUES ('rec', 'Recorded', 1, 1764190000000, 1764190040000, 'UTC', 'stopped', '/tmp/rec', 'recoverable');",
        )
        .unwrap();
        drop(old);

        let store = Store::open(&path, &DataKey::generate().unwrap()).unwrap();
        assert_eq!(store.schema_version().unwrap(), MIGRATIONS.len());
        let id = MeetingId("rec".into());
        assert_eq!(store.meeting(&id).unwrap().capture_scope, None);
        let zoom = CaptureScope::Apps {
            apps: vec![AppRef {
                bundle_id: BundleId::parse("us.zoom.xos").unwrap(),
                name: "zoom.us".into(),
            }],
        };
        store.set_capture_scope(&id, &zoom).unwrap();
        assert_eq!(store.meeting(&id).unwrap().capture_scope, Some(zoom));
    }

    #[test]
    fn a_version_7_database_migrates_and_its_meeting_has_no_job() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bircher.db");
        let old = Connection::open(&path).unwrap();
        for sql in &MIGRATIONS[..7] {
            old.execute_batch(sql).unwrap();
        }
        old.pragma_update(None, "user_version", 7).unwrap();
        old.execute_batch(
            "INSERT INTO meetings (id, title, created_at_ms, started_at_ms, ended_at_ms, timezone, state, audio_dir,
               recording_mode)
             VALUES ('rec', 'Recorded', 1, 1764190000000, 1764190040000, 'UTC', 'stopped', '/tmp/rec', 'recoverable');",
        )
        .unwrap();
        drop(old);

        let mut store = Store::open(&path, &DataKey::generate().unwrap()).unwrap();
        assert_eq!(store.schema_version().unwrap(), MIGRATIONS.len());
        let id = MeetingId("rec".into());
        assert_eq!(store.jobs(&id).unwrap(), vec![]);
        assert_eq!(store.start_next_job(5).unwrap(), None);

        let queued = store.enqueue_job(&id, JobKind::Enhance, 9).unwrap();
        assert_eq!(
            queued,
            Job {
                id: queued.id,
                meeting_id: id.clone(),
                kind: JobKind::Enhance,
                state: JobState::Queued,
                attempts: 0,
                error: None,
                created_at_ms: 9,
                started_at_ms: None,
                finished_at_ms: None,
                progress: None,
                version: 0,
            }
        );
        assert_eq!(
            store.enqueue_job(&id, JobKind::Enhance, 10).unwrap(),
            queued
        );
        let running = store.start_next_job(11).unwrap().unwrap();
        assert_eq!(
            (running.state, running.attempts, running.started_at_ms),
            (JobState::Running, 1, Some(11))
        );
        // A job that is not `running` cannot end.
        let done = store.finish_job(queued.id, None, 12).unwrap();
        assert_eq!(
            (done.state, done.finished_at_ms),
            (JobState::Done, Some(12))
        );
        let still_done = store.finish_job(queued.id, Some("late"), 13).unwrap();
        assert_eq!((still_done.state, still_done.error), (JobState::Done, None));
    }

    #[test]
    fn a_version_6_database_migrates_and_its_segments_have_no_speaker_and_no_names() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bircher.db");
        let old = Connection::open(&path).unwrap();
        for sql in &MIGRATIONS[..6] {
            old.execute_batch(sql).unwrap();
        }
        old.pragma_update(None, "user_version", 6).unwrap();
        old.execute_batch(
            "INSERT INTO meetings (id, title, created_at_ms, started_at_ms, ended_at_ms, timezone, state, audio_dir,
               recording_mode)
             VALUES ('rec', 'Recorded', 1, 1764190000000, 1764190040000, 'UTC', 'stopped', '/tmp/rec', 'recoverable');
             INSERT INTO transcript_revisions (id, meeting_id, number, source, asr_model, created_at_ms)
             VALUES (1, 'rec', 1, 'live', 'parakeet-ultra', 5);
             INSERT INTO transcript_segments (id, revision_id, track, start_s, end_s, text, words_json, closed)
             VALUES ('s1', 1, 'system', 2.0, 3.0, 'Hi', '[{\"w\":\"Hi\",\"s\":2.0,\"e\":3.0,\"c\":0.9}]', 1);",
        )
        .unwrap();
        drop(old);

        let mut store = Store::open(&path, &DataKey::generate().unwrap()).unwrap();
        assert_eq!(store.schema_version().unwrap(), MIGRATIONS.len());
        let id = MeetingId("rec".into());
        let revision = store.latest_revision(&id).unwrap().unwrap();
        assert_eq!((revision.number, revision.corrects), (1, None));
        assert_eq!(
            store.segments(revision.id).unwrap(),
            vec![segment("s1", Track::System, 2.0, "Hi", true)]
        );
        assert_eq!(store.participants(revision.id).unwrap(), vec![]);

        let labelled = Segment {
            speaker: Some(2),
            ..segment("s2", Track::System, 2.0, "Hi", true)
        };
        let ada = Participant {
            track: Track::System,
            speaker: 2,
            name: "Ada".into(),
        };
        let correction = store
            .insert_correction(
                &id,
                &revision,
                std::slice::from_ref(&labelled),
                std::slice::from_ref(&ada),
                9,
            )
            .unwrap();
        let latest = store.latest_revision(&id).unwrap().unwrap();
        assert_eq!(
            (
                latest.id,
                latest.number,
                latest.source,
                latest.asr_model.as_deref(),
                latest.corrects
            ),
            (
                correction,
                2,
                RevisionSource::Live,
                Some("parakeet-ultra"),
                Some(revision.id)
            )
        );
        assert_eq!(store.segments(correction).unwrap(), vec![labelled]);
        assert_eq!(store.participants(correction).unwrap(), vec![ada]);
        assert_eq!(store.participant_names().unwrap(), ["Ada"]);

        store.delete_meeting(&id).unwrap();
        assert_eq!(store.participant_names().unwrap(), Vec::<String>::new());
    }

    #[test]
    fn a_version_5_database_migrates_and_keeps_the_sleeps_of_a_meeting_in_time_order() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bircher.db");
        let old = Connection::open(&path).unwrap();
        for sql in &MIGRATIONS[..5] {
            old.execute_batch(sql).unwrap();
        }
        old.pragma_update(None, "user_version", 5).unwrap();
        old.execute_batch(
            "INSERT INTO meetings (id, title, created_at_ms, started_at_ms, ended_at_ms, timezone, state, audio_dir,
               recording_mode)
             VALUES ('rec', 'Recorded', 1, 1764190000000, 1764190040000, 'UTC', 'stopped', '/tmp/rec', 'recoverable'),
                    ('other', 'Other', 2, 1764190000000, 1764190040000, 'UTC', 'stopped', '/tmp/other', 'recoverable');",
        )
        .unwrap();
        drop(old);

        let store = Store::open(&path, &DataKey::generate().unwrap()).unwrap();
        assert_eq!(store.schema_version().unwrap(), MIGRATIONS.len());
        let id = MeetingId("rec".into());
        assert_eq!(store.sleeps(&id).unwrap(), vec![]);
        let sleep = |at_s, slept_s, ended| Sleep {
            at_s,
            slept_s,
            ended,
        };
        for s in [
            sleep(30.0, 400.0, true),
            sleep(12.5, 95.2, false),
            sleep(30.0, 2.0, false),
        ] {
            store.insert_sleep(&id, &s).unwrap();
        }
        store
            .insert_sleep(&MeetingId("other".into()), &sleep(1.0, 5.0, false))
            .unwrap();
        assert_eq!(
            store.sleeps(&id).unwrap(),
            vec![
                sleep(12.5, 95.2, false),
                sleep(30.0, 400.0, true),
                sleep(30.0, 2.0, false)
            ]
        );
    }

    #[test]
    fn settings_start_at_the_defaults_and_keep_what_was_stored() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bircher.db");
        let key = DataKey::generate().unwrap();
        let store = Store::open(&path, &key).unwrap();
        assert_eq!(
            store.settings().unwrap(),
            Settings {
                recording_mode: RecordingMode::Recoverable,
                audio_retention: Retention::Days { days: 7 },
                capture_scope: CaptureScope::All,
                auto_enhance: true,
                program_access: false,
                calendar: false,
                call_prompt: false,
            }
        );

        let chosen = Settings {
            auto_enhance: false,
            program_access: false,
            calendar: false,
            call_prompt: true,
            recording_mode: RecordingMode::MemoryOnly,
            audio_retention: Retention::Days { days: 30 },
            capture_scope: CaptureScope::Apps {
                apps: vec![
                    AppRef {
                        bundle_id: BundleId::parse("us.zoom.xos").unwrap(),
                        name: "zoom.us".into(),
                    },
                    AppRef {
                        bundle_id: BundleId::parse("com.google.Chrome").unwrap(),
                        name: "Google Chrome".into(),
                    },
                ],
            },
        };
        store.set_settings(&chosen).unwrap();
        drop(store);
        let store = Store::open(&path, &key).unwrap();
        assert_eq!(store.settings().unwrap(), chosen);

        let forever = Settings {
            audio_retention: Retention::Forever,
            capture_scope: CaptureScope::All,
            ..chosen
        };
        store.set_settings(&forever).unwrap();
        assert_eq!(store.settings().unwrap(), forever);
    }

    #[test]
    fn settings_stored_before_capture_scope_read_the_all_scope() {
        let store = Store::open_in_memory().unwrap();
        store
            .conn
            .execute_batch(
                r#"INSERT INTO settings (key, value) VALUES ('recording_mode', '"memory_only"'),
                   ('audio_retention', '{"kind":"forever"}');"#,
            )
            .unwrap();
        assert_eq!(
            store.settings().unwrap(),
            Settings {
                recording_mode: RecordingMode::MemoryOnly,
                audio_retention: Retention::Forever,
                capture_scope: CaptureScope::All,
                auto_enhance: true,
                program_access: false,
                calendar: false,
                call_prompt: false,
            }
        );
    }

    #[test]
    fn meetings_list_newest_first() {
        let store = Store::open_in_memory().unwrap();
        store
            .insert_meeting(&meeting("old", 100, MeetingState::Stopped))
            .unwrap();
        store
            .insert_meeting(&meeting("new", 200, MeetingState::Draft))
            .unwrap();
        store
            .rename_meeting(&MeetingId("old".into()), "Weekly sync")
            .unwrap();
        let list = store.list_meetings().unwrap();
        assert_eq!(
            list.iter()
                .map(|m| (m.id.0.as_str(), m.title.as_str(), m.state))
                .collect::<Vec<_>>(),
            vec![
                ("new", "Meeting new", MeetingState::Draft),
                ("old", "Weekly sync", MeetingState::Stopped)
            ]
        );
        assert!(matches!(
            store.meeting(&MeetingId("nope".into())),
            Err(Error::NotFound(_))
        ));
    }

    #[test]
    fn transitions_are_stored_and_ending_a_capture_stamps_ended_at() {
        let store = Store::open_in_memory().unwrap();
        let id = MeetingId("m1".into());
        store
            .insert_meeting(&meeting("m1", 1, MeetingState::Draft))
            .unwrap();
        assert_eq!(
            store.transition(&id, Lifecycle::StartCapture, 10).unwrap(),
            MeetingState::Recording
        );
        assert!(matches!(
            store.transition(&id, Lifecycle::StartCapture, 11),
            Err(Error::Transition(_))
        ));
        assert_eq!(
            store.transition(&id, Lifecycle::CaptureEnded, 99).unwrap(),
            MeetingState::Stopped
        );
        let m = store.meeting(&id).unwrap();
        assert_eq!((m.state, m.ended_at_ms), (MeetingState::Stopped, Some(99)));
    }

    #[test]
    fn launch_recovery_interrupts_recording_meetings_and_closes_their_segments() {
        let mut store = Store::open_in_memory().unwrap();
        store
            .insert_meeting(&meeting("rec", 1, MeetingState::Recording))
            .unwrap();
        store
            .insert_meeting(&meeting("done", 2, MeetingState::Stopped))
            .unwrap();
        let rec = MeetingId("rec".into());
        let revision = store
            .insert_revision(&rec, RevisionSource::Live, None, 5)
            .unwrap();
        store
            .upsert_segments(revision, &[segment("s1", Track::Mic, 1.0, "Hello", false)])
            .unwrap();

        assert_eq!(store.recover_interrupted(500).unwrap(), vec![rec.clone()]);
        let m = store.meeting(&rec).unwrap();
        assert_eq!(
            (m.state, m.ended_at_ms),
            (MeetingState::Interrupted, Some(500))
        );
        assert_eq!(
            store.meeting(&MeetingId("done".into())).unwrap().state,
            MeetingState::Stopped
        );
        assert!(store.segments(revision).unwrap()[0].closed);
        assert_eq!(store.recover_interrupted(600).unwrap(), vec![]);
    }

    #[test]
    fn the_open_segment_updates_in_place_and_revisions_number_up() {
        let mut store = Store::open_in_memory().unwrap();
        let id = MeetingId("m1".into());
        store
            .insert_meeting(&meeting("m1", 1, MeetingState::Recording))
            .unwrap();
        let live = store
            .insert_revision(&id, RevisionSource::Live, None, 5)
            .unwrap();
        store
            .set_capture_started(&id, live, 1_764_190_000_000, "parakeet-ultra")
            .unwrap();
        store
            .upsert_segments(live, &[segment("s1", Track::Mic, 1.0, "Can", false)])
            .unwrap();
        store
            .upsert_segments(live, &[segment("s1", Track::Mic, 1.0, "Can someone", true)])
            .unwrap();
        assert_eq!(
            store.segments(live).unwrap(),
            vec![segment("s1", Track::Mic, 1.0, "Can someone", true)]
        );
        assert_eq!(
            store.meeting(&id).unwrap().started_at_ms,
            Some(1_764_190_000_000)
        );

        let batch = store
            .insert_batch_revision(
                &id,
                Some("parakeet-v3"),
                &[segment("b1", Track::System, 0.5, "Hi", true)],
                &[],
                9,
            )
            .unwrap();
        let latest = store.latest_revision(&id).unwrap().unwrap();
        assert_eq!(
            (
                latest.id,
                latest.number,
                latest.source,
                latest.asr_model.as_deref()
            ),
            (batch, 2, RevisionSource::Batch, Some("parakeet-v3"))
        );
        assert_eq!(store.segments(live).unwrap().len(), 1);
    }

    #[test]
    fn a_second_attempt_of_a_job_replaces_its_note_and_a_source_of_another_meeting_stores_nothing()
    {
        let mut store = Store::open_in_memory().unwrap();
        let (id, other) = (MeetingId("m1".into()), MeetingId("m2".into()));
        for (meeting_id, segment_id) in [("m1", "s1"), ("m2", "s2")] {
            store
                .insert_meeting(&meeting(meeting_id, 1, MeetingState::Stopped))
                .unwrap();
            let rev = store
                .insert_revision(&MeetingId(meeting_id.into()), RevisionSource::Live, None, 5)
                .unwrap();
            store
                .upsert_segments(
                    rev,
                    &[segment(
                        segment_id,
                        Track::System,
                        1.0,
                        "We ship on Friday.",
                        true,
                    )],
                )
                .unwrap();
        }
        let typed = store
            .save_notes(
                &id,
                &serde_json::json!({}),
                &[NoteBlock {
                    block_id: BlockId("b1".into()),
                    typed_at_s: None,
                    text: "Ask Sam".into(),
                }],
                &[],
                10,
            )
            .unwrap();
        let job = store.enqueue_job(&id, JobKind::Enhance, 11).unwrap().id;
        let block = |block_id: &str, text: &str| NoteBlock {
            block_id: BlockId(block_id.into()),
            typed_at_s: None,
            text: text.into(),
        };
        let own = (
            BlockId("e_1".into()),
            StoredSource::Segment(SegmentId("s1".into())),
        );
        let note_source = (
            BlockId("e_1".into()),
            StoredSource::Note {
                revision: typed,
                block: BlockId("b1".into()),
            },
        );

        let first = store
            .save_generated_note(
                &id,
                GeneratedTarget::Job(job, TemplateId::Meeting),
                &serde_json::json!({ "attempt": 1 }),
                &[
                    block("e_1", "Ship on Friday."),
                    block("e_2", "A second fact."),
                ],
                &[own.clone(), note_source.clone()],
                20,
            )
            .unwrap();
        // The second attempt of the same job.
        let second = store
            .save_generated_note(
                &id,
                GeneratedTarget::Job(job, TemplateId::Standup),
                &serde_json::json!({ "attempt": 2 }),
                &[block("e_1", "Ship on Friday.")],
                std::slice::from_ref(&own),
                30,
            )
            .unwrap();
        assert_eq!(second, first);
        let note = store.latest_generated_note(&id).unwrap().unwrap();
        assert_eq!(note.template, TemplateId::Standup);
        assert_eq!(
            (
                note.revision.id,
                note.revision.number,
                &note.revision.doc_json
            ),
            (first, 2, &serde_json::json!({ "attempt": 2 }))
        );
        assert_eq!(note.revision.blocks, [block("e_1", "Ship on Friday.")]);
        assert_eq!(
            note.citations,
            [Citation {
                block_id: BlockId("e_1".into()),
                passage: Passage::Segment {
                    segment_id: SegmentId("s1".into()),
                    track: Track::System,
                    start_s: 1.0,
                    end_s: 2.0,
                    text: "We ship on Friday.".into(),
                },
            }]
        );
        // The typed notes are still the latest notes of the user.
        assert_eq!(store.latest_notes(&id).unwrap().unwrap().0.id, typed);

        // A segment of another meeting, and a typed note of another meeting, are not sources.
        for foreign in [
            (
                BlockId("e_1".into()),
                StoredSource::Segment(SegmentId("s2".into())),
            ),
            (
                BlockId("e_1".into()),
                StoredSource::Note {
                    revision: typed,
                    block: BlockId("b9".into()),
                },
            ),
        ] {
            let error = store
                .save_generated_note(
                    &id,
                    GeneratedTarget::Revision(first),
                    &serde_json::json!({ "attempt": 3 }),
                    &[block("e_1", "Changed.")],
                    &[own.clone(), foreign],
                    40,
                )
                .unwrap_err();
            assert!(matches!(error, Error::Invalid(_)), "{error}");
        }
        assert_eq!(store.latest_generated_note(&id).unwrap().unwrap(), note);
        // A revision of another meeting is not a target.
        assert!(matches!(
            store.save_generated_note(
                &other,
                GeneratedTarget::Revision(first),
                &serde_json::json!({}),
                &[],
                &[],
                50
            ),
            Err(Error::NotFound(_))
        ));

        // A new job writes a new revision. Both stay.
        store.start_next_job(55).unwrap();
        store.finish_job(job, None, 60).unwrap();
        let next_job = store.enqueue_job(&id, JobKind::Enhance, 61).unwrap().id;
        let third = store
            .save_generated_note(
                &id,
                GeneratedTarget::Job(next_job, TemplateId::Talk),
                &serde_json::json!({ "attempt": 4 }),
                &[block("e_1", "Ship on Friday.")],
                &[note_source],
                70,
            )
            .unwrap();
        assert_ne!(third, first);
        let latest = store.latest_generated_note(&id).unwrap().unwrap();
        assert_eq!((latest.revision.id, latest.revision.number), (third, 3));
        assert_eq!(latest.template, TemplateId::Talk);
        assert_eq!(
            latest.citations,
            [Citation {
                block_id: BlockId("e_1".into()),
                passage: Passage::Note {
                    note_revision_id: typed,
                    note_block_id: BlockId("b1".into()),
                    text: "Ask Sam".into(),
                },
            }]
        );
        assert_eq!(
            store.latest_job(&id, JobKind::Enhance).unwrap().unwrap().id,
            next_job
        );

        store.delete_meeting(&id).unwrap();
        assert_eq!(store.latest_generated_note(&id).unwrap(), None);
        // The id of a deleted job does not come back.
        let after = store.enqueue_job(&other, JobKind::Enhance, 80).unwrap().id;
        assert!(after > next_job, "{after} after {next_job}");
        store.delete_meeting(&other).unwrap();
        let rows: i64 = store
            .conn
            .query_row(
                "SELECT (SELECT COUNT(*) FROM note_citations) + (SELECT COUNT(*) FROM evidence_links)
                      + (SELECT COUNT(*) FROM note_revisions) + (SELECT COUNT(*) FROM jobs)",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(rows, 0);
    }

    #[test]
    fn a_job_that_goes_back_to_the_queue_loses_that_attempt_and_each_change_has_a_higher_version() {
        let mut store = Store::open_in_memory().unwrap();
        let m = meeting("m", 1, MeetingState::Stopped);
        store.insert_meeting(&m).unwrap();
        let queued = store.enqueue_job(&m.id, JobKind::Enhance, 2).unwrap();
        assert_eq!(queued.version, 0);
        let running = store.start_next_job(3).unwrap().unwrap();
        assert_eq!((running.attempts, running.version), (1, 1));
        let part = JobProgress { done: 1, of: 3 };
        assert_eq!(store.set_job_progress(running.id, part).unwrap().version, 2);

        let back = store.requeue_job(running.id).unwrap();
        assert_eq!(
            (
                back.state,
                back.attempts,
                back.started_at_ms,
                back.progress,
                back.version
            ),
            (JobState::Queued, 0, None, None, 3)
        );
        // Only a running job goes back.
        assert_eq!(store.requeue_job(running.id).unwrap(), back);

        let again = store.start_next_job(4).unwrap().unwrap();
        assert_eq!(
            (again.id, again.attempts, again.version),
            (running.id, 1, 4)
        );
        let done = store.finish_job(again.id, None, 5).unwrap();
        assert_eq!((done.state, done.version), (JobState::Done, 5));
    }

    #[test]
    fn a_job_keeps_how_far_it_is_and_a_second_attempt_starts_with_no_progress() {
        let mut store = Store::open_in_memory().unwrap();
        let m = meeting("m", 1, MeetingState::Stopped);
        store.insert_meeting(&m).unwrap();
        let queued = store.enqueue_job(&m.id, JobKind::Enhance, 2).unwrap();
        let far = JobProgress { done: 2, of: 7 };
        // Only a running job has progress.
        assert_eq!(
            store.set_job_progress(queued.id, far).unwrap().progress,
            None
        );
        let running = store.start_next_job(3).unwrap().unwrap();
        assert_eq!(running.progress, None);
        assert_eq!(
            store.set_job_progress(running.id, far).unwrap().progress,
            Some(far)
        );
        assert_eq!(store.job(running.id).unwrap().progress, Some(far));

        // The app stopped. The job waits with what it reached, and its next attempt counts again.
        let recovered = store.recover_jobs(2, 4).unwrap();
        assert_eq!(recovered[0].state, JobState::Queued);
        assert_eq!(recovered[0].progress, Some(far));
        let second = store.start_next_job(5).unwrap().unwrap();
        assert_eq!((second.attempts, second.progress), (2, None));
        let done = JobProgress { done: 7, of: 7 };
        store.set_job_progress(second.id, done).unwrap();
        assert_eq!(
            store.finish_job(second.id, None, 6).unwrap().progress,
            Some(done)
        );

        store.delete_meeting(&m.id).unwrap();
        assert_eq!(
            store
                .set_job_progress(second.id, done)
                .unwrap_err()
                .to_string(),
            format!("not found: job {}", second.id)
        );
    }

    #[test]
    fn a_version_8_database_migrates_and_its_notes_have_no_job() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bircher.db");
        let old = Connection::open(&path).unwrap();
        for sql in &MIGRATIONS[..8] {
            old.execute_batch(sql).unwrap();
        }
        old.pragma_update(None, "user_version", 8).unwrap();
        old.execute_batch(
            "INSERT INTO meetings (id, title, created_at_ms, started_at_ms, ended_at_ms, timezone, state, audio_dir,
               recording_mode)
             VALUES ('rec', 'Recorded', 1, 1764190000000, 1764190040000, 'UTC', 'stopped', '/tmp/rec', 'recoverable');
             INSERT INTO note_revisions (meeting_id, number, kind, doc_json, created_at_ms, updated_at_ms)
             VALUES ('rec', 1, 'human', '{}', 5, 5);
             INSERT INTO note_blocks (note_revision_id, block_id, typed_at_s, text) VALUES (1, 'b1', NULL, 'Typed');
             INSERT INTO jobs (id, meeting_id, kind, state, created_at_ms) VALUES (7, 'rec', 'enhance', 'done', 6);",
        )
        .unwrap();
        drop(old);

        let store = Store::open(&path, &DataKey::generate().unwrap()).unwrap();
        assert_eq!(store.schema_version().unwrap(), MIGRATIONS.len());
        let id = MeetingId("rec".into());
        assert_eq!(
            store.latest_notes(&id).unwrap().unwrap().0.blocks[0].text,
            "Typed"
        );
        assert_eq!(store.latest_generated_note(&id).unwrap(), None);
        // A new job gets an id after the jobs of the old database.
        let mut store = store;
        assert_eq!(
            store.latest_job(&id, JobKind::Enhance).unwrap().unwrap().id,
            7
        );
        assert_eq!(store.enqueue_job(&id, JobKind::Enhance, 9).unwrap().id, 8);
    }

    #[test]
    fn note_revisions_round_trip_with_blocks_and_links() {
        let mut store = Store::open_in_memory().unwrap();
        let id = MeetingId("m1".into());
        store
            .insert_meeting(&meeting("m1", 1, MeetingState::Stopped))
            .unwrap();
        let rev = store
            .insert_revision(&id, RevisionSource::Live, None, 5)
            .unwrap();
        store
            .upsert_segments(rev, &[segment("s1", Track::Mic, 1.0, "Hello", true)])
            .unwrap();
        let doc = serde_json::json!({"type": "doc", "content": []});
        let blocks = vec![
            NoteBlock {
                block_id: BlockId("b1".into()),
                typed_at_s: Some(3.5),
                text: "hello".into(),
            },
            NoteBlock {
                block_id: BlockId("b2".into()),
                typed_at_s: None,
                text: "later".into(),
            },
        ];
        let links = vec![EvidenceLink {
            block_id: BlockId("b1".into()),
            segment_id: SegmentId("s1".into()),
            kind: EvidenceKind::TypedDuring,
        }];
        store.save_notes(&id, &doc, &blocks, &[], 10).unwrap();
        store
            .save_notes(&id, &doc, &blocks, &links, 30_010)
            .unwrap();

        let (notes, stored_links) = store.latest_notes(&id).unwrap().unwrap();
        assert_eq!(
            (
                notes.number,
                notes.created_at_ms,
                notes.doc_json,
                notes.blocks
            ),
            (2, 30_010, doc, blocks)
        );
        assert_eq!(stored_links, links);
        assert!(store
            .latest_notes(&MeetingId("other".into()))
            .unwrap()
            .is_none());
    }

    #[test]
    fn a_minute_of_autosaves_writes_one_revision_with_the_last_text_and_links() {
        let mut store = Store::open_in_memory().unwrap();
        let id = MeetingId("m1".into());
        store
            .insert_meeting(&meeting("m1", 1, MeetingState::Recording))
            .unwrap();
        let rev = store
            .insert_revision(&id, RevisionSource::Live, None, 5)
            .unwrap();
        store
            .upsert_segments(
                rev,
                &[
                    segment("s1", Track::System, 1.0, "Pricing?", true),
                    segment("s2", Track::Mic, 4.0, "By Friday.", true),
                ],
            )
            .unwrap();
        let block = |id: &str, text: &str| NoteBlock {
            block_id: BlockId(id.into()),
            typed_at_s: Some(5.0),
            text: text.into(),
        };
        let link = |segment: &str| EvidenceLink {
            block_id: BlockId("b1".into()),
            segment_id: SegmentId(segment.into()),
            kind: EvidenceKind::TypedDuring,
        };
        let draft = serde_json::json!({"type": "doc", "content": ["draft"]});
        for second in 0..60 {
            store
                .save_notes(
                    &id,
                    &draft,
                    &[
                        block("b1", &format!("draft {second}")),
                        block("b2", "Pricing"),
                    ],
                    &[link("s1")],
                    1_000 + second * 1_000,
                )
                .unwrap();
        }
        let doc = serde_json::json!({"type": "doc", "content": ["final"]});
        store
            .save_notes(
                &id,
                &doc,
                &[block("b1", "Proposal by Friday")],
                &[link("s2")],
                61_000,
            )
            .unwrap();

        let (notes, links) = store.latest_notes(&id).unwrap().unwrap();
        assert_eq!(
            (
                notes.number,
                notes.created_at_ms,
                notes.doc_json,
                notes.blocks
            ),
            (1, 1_000, doc, vec![block("b1", "Proposal by Friday")])
        );
        assert_eq!(links, vec![link("s2")]);
    }

    #[test]
    fn thirty_quiet_seconds_or_five_minutes_of_saves_close_a_revision() {
        let mut store = Store::open_in_memory().unwrap();
        let id = MeetingId("m1".into());
        store
            .insert_meeting(&meeting("m1", 1, MeetingState::Draft))
            .unwrap();
        let doc = serde_json::json!({"type": "doc"});
        let mut saves = vec![0, 29_999, 59_999];
        saves.extend((1..=15).map(|i| 59_999 + i * 20_000));
        let numbers: Vec<i64> = saves
            .iter()
            .map(|&at| {
                store.save_notes(&id, &doc, &[], &[], at).unwrap();
                store.latest_notes(&id).unwrap().unwrap().0.number
            })
            .collect();
        let mut expected = vec![1, 1, 2];
        expected.extend([2; 14]);
        expected.push(3);
        assert_eq!(numbers, expected);
    }

    /// The words that the file of a plain database holds, of `words`. The store has no plain database: this
    /// shows what the encryption covers.
    fn words_in_the_file<'a>(conn: &Connection, path: &Path, words: &[&'a str]) -> Vec<&'a str> {
        conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))
            .unwrap();
        let bytes = fs::read(path).unwrap();
        words
            .iter()
            .copied()
            .filter(|word| bytes.windows(word.len()).any(|w| w == word.as_bytes()))
            .collect()
    }

    #[test]
    fn a_deleted_meeting_leaves_no_word_in_the_search_index() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("plain.db");
        let conn = Connection::open(&path).unwrap();
        conn.pragma_update(None, "secure_delete", true).unwrap();
        conn.pragma_update(None, "journal_mode", "WAL").unwrap();
        for sql in MIGRATIONS {
            conn.execute_batch(sql).unwrap();
        }
        conn.execute_batch(
            "INSERT INTO meetings (id, title, created_at_ms, timezone, state, audio_dir)
               VALUES ('m1', 'Kept', 1, 'UTC', 'stopped', ''), ('m2', 'Gone', 1, 'UTC', 'stopped', '');
             INSERT INTO search_index (rowid, body, meeting_id, kind) VALUES
               (1, 'The marmalade plan stays', 'm1', 'segment'),
               (2, 'The xylophone budget and the zeppelin invoice', 'm2', 'segment'),
               (3, 'quokka', 'm2', 'note');
             INSERT INTO search_texts (row, meeting_id, kind, vector) VALUES
               (1, 'm1', 'segment', CAST('vector-of-kept' AS BLOB)),
               (2, 'm2', 'segment', CAST('vector-of-gone' AS BLOB)),
               (3, 'm2', 'note', NULL);",
        )
        .unwrap();
        // The text of a row, the words of the index and the vectors are all in the file.
        let all = [
            "marmalade",
            "vector-of-kept",
            "xylophone budget",
            "xylophon",
            "zeppelin",
            "quokka",
            "vector-of-gone",
        ];
        assert_eq!(words_in_the_file(&conn, &path, &all), all);

        conn.execute("DELETE FROM meetings WHERE id = 'm2'", [])
            .unwrap();
        assert_eq!(
            words_in_the_file(&conn, &path, &all),
            ["marmalade", "vector-of-kept"]
        );
        let rows: i64 = conn
            .query_row("SELECT count(*) FROM search_texts", [], |r| r.get(0))
            .unwrap();
        assert_eq!(rows, 1);
        let left: i64 = conn
            .query_row(
                "SELECT count(*) FROM search_index WHERE search_index MATCH 'marmalade'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(left, 1);
    }
}
