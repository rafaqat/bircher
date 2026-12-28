//! Folders of meetings (docs/architecture.md, "Folders"): a meeting is in one folder or in none.

use std::path::Path;
use std::sync::Arc;

use bircher_lib::capture::{CaptureCommand, CaptureConfig};
use bircher_lib::domain::*;
use bircher_lib::events::{CoreEvent, EventSink};
use bircher_lib::keys::MemoryKeys;
use bircher_lib::meetings::Meetings;

struct NoEvents;

impl EventSink for NoEvents {
    fn emit(&self, _: CoreEvent) {}
}

struct App {
    meetings: Meetings,
    keys: MemoryKeys,
    dir: tempfile::TempDir,
}

fn open(dir: &Path, keys: &MemoryKeys) -> Meetings {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let capture = CaptureCommand::at(repo.join("scripts/fake-capture.mjs"));
    Meetings::open(
        dir.join("data"),
        keys,
        CaptureConfig::new(capture),
        Arc::new(NoEvents),
    )
    .unwrap()
}

fn app() -> App {
    let dir = tempfile::tempdir().unwrap();
    let keys = MemoryKeys::default();
    let meetings = open(dir.path(), &keys);
    App {
        meetings,
        keys,
        dir,
    }
}

impl App {
    fn folder_names(&self) -> Vec<String> {
        let folders = self.meetings.folders().unwrap();
        folders.into_iter().map(|f| f.name).collect()
    }

    /// The folder of each meeting, newest meeting first.
    fn folder_of_each(&self) -> Vec<(String, Option<FolderId>)> {
        let list = self.meetings.list().unwrap();
        list.into_iter().map(|m| (m.title, m.folder_id)).collect()
    }
}

fn message(result: Result<impl std::fmt::Debug, bircher_lib::error::Error>) -> String {
    result.unwrap_err().to_string()
}

#[test]
fn a_new_meeting_is_in_no_folder_and_there_are_no_folders_at_the_start() {
    let app = app();
    app.meetings.create("Launch review").unwrap();
    assert_eq!(app.folder_names(), Vec::<String>::new());
    assert_eq!(app.folder_of_each(), [("Launch review".to_string(), None)]);
}

#[test]
fn folders_come_sorted_by_name_and_letter_case_does_not_change_the_order() {
    let app = app();
    for name in ["sales", "Clients", "  Team  ", "board"] {
        app.meetings.create_folder(name).unwrap();
    }
    assert_eq!(app.folder_names(), ["board", "Clients", "sales", "Team"]);
}

#[test]
fn a_folder_name_is_1_to_60_characters_and_no_two_folders_have_one_name() {
    let app = app();
    let clients = app.meetings.create_folder("Clients").unwrap();
    assert_eq!(clients.name, "Clients");

    assert_eq!(
        message(app.meetings.create_folder("   ")),
        "invalid input: a folder needs a name"
    );
    assert_eq!(
        message(app.meetings.create_folder(&"x".repeat(61))),
        "invalid input: a folder name has at most 60 characters"
    );
    app.meetings.create_folder(&"é".repeat(60)).unwrap();
    assert_eq!(
        message(app.meetings.create_folder(" CLIENTS ")),
        "invalid input: a folder with the name “CLIENTS” exists"
    );

    let team = app.meetings.create_folder("Team").unwrap();
    assert_eq!(
        message(app.meetings.rename_folder(&team.id, "clients")),
        "invalid input: a folder with the name “clients” exists"
    );
    assert_eq!(
        message(app.meetings.rename_folder(&team.id, "")),
        "invalid input: a folder needs a name"
    );
    // A folder can get its own name again, with another letter case.
    app.meetings.rename_folder(&team.id, "TEAM").unwrap();
    app.meetings.rename_folder(&team.id, "Product").unwrap();
    assert_eq!(app.folder_names()[..2], ["Clients", "Product"]);
}

#[test]
fn a_meeting_goes_into_a_folder_into_another_folder_and_out_of_the_folders() {
    let app = app();
    let older = app.meetings.create("Older").unwrap();
    std::thread::sleep(std::time::Duration::from_millis(5));
    let newer = app.meetings.create("Newer").unwrap();
    let clients = app.meetings.create_folder("Clients").unwrap();
    let team = app.meetings.create_folder("Team").unwrap();

    app.meetings
        .set_folder(&older.id, Some(&clients.id))
        .unwrap();
    assert_eq!(
        app.folder_of_each(),
        [
            ("Newer".to_string(), None),
            ("Older".to_string(), Some(clients.id.clone()))
        ]
    );
    app.meetings.set_folder(&older.id, Some(&team.id)).unwrap();
    app.meetings.set_folder(&newer.id, Some(&team.id)).unwrap();
    assert_eq!(
        app.folder_of_each(),
        [
            ("Newer".to_string(), Some(team.id.clone())),
            ("Older".to_string(), Some(team.id.clone()))
        ]
    );
    app.meetings.set_folder(&older.id, None).unwrap();
    assert_eq!(app.folder_of_each()[1], ("Older".to_string(), None));
}

#[test]
fn a_deleted_folder_leaves_its_meetings_in_no_folder() {
    let app = app();
    let meeting = app.meetings.create("Launch review").unwrap();
    let clients = app.meetings.create_folder("Clients").unwrap();
    let team = app.meetings.create_folder("Team").unwrap();
    app.meetings
        .set_folder(&meeting.id, Some(&clients.id))
        .unwrap();

    app.meetings.delete_folder(&clients.id).unwrap();
    assert_eq!(app.folder_names(), ["Team"]);
    assert_eq!(app.folder_of_each(), [("Launch review".to_string(), None)]);
    // The meeting itself is whole.
    assert_eq!(
        app.meetings.detail(&meeting.id).unwrap().meeting.title,
        "Launch review"
    );
    // The name is free again.
    app.meetings.create_folder("Clients").unwrap();
    assert_eq!(app.meetings.folders().unwrap().len(), 2);
    assert_eq!(team.name, "Team");
}

#[test]
fn a_deleted_meeting_leaves_its_folder() {
    let app = app();
    let meeting = app.meetings.create("Launch review").unwrap();
    let clients = app.meetings.create_folder("Clients").unwrap();
    app.meetings
        .set_folder(&meeting.id, Some(&clients.id))
        .unwrap();
    app.meetings.delete(&meeting.id).unwrap();
    assert_eq!(app.folder_names(), ["Clients"]);
    assert_eq!(app.folder_of_each(), []);
}

#[test]
fn a_folder_or_a_meeting_that_does_not_exist_is_an_error_and_changes_nothing() {
    let app = app();
    let meeting = app.meetings.create("Launch review").unwrap();
    let clients = app.meetings.create_folder("Clients").unwrap();
    app.meetings
        .set_folder(&meeting.id, Some(&clients.id))
        .unwrap();
    let no_folder = FolderId("fld_none".into());
    let no_meeting = MeetingId("none".into());

    assert_eq!(
        message(app.meetings.set_folder(&meeting.id, Some(&no_folder))),
        "not found: folder fld_none"
    );
    assert_eq!(
        message(app.meetings.set_folder(&no_meeting, Some(&clients.id))),
        "not found: meeting none"
    );
    assert_eq!(
        message(app.meetings.rename_folder(&no_folder, "Team")),
        "not found: folder fld_none"
    );
    assert_eq!(
        message(app.meetings.delete_folder(&no_folder)),
        "not found: folder fld_none"
    );
    assert_eq!(app.folder_names(), ["Clients"]);
    assert_eq!(
        app.folder_of_each(),
        [("Launch review".to_string(), Some(clients.id))]
    );
}

#[test]
fn the_folders_and_the_folder_of_a_meeting_are_there_after_the_app_opens_again() {
    let App {
        meetings,
        keys,
        dir,
    } = app();
    let meeting = meetings.create("Launch review").unwrap();
    let clients = meetings.create_folder("Clients").unwrap();
    meetings.set_folder(&meeting.id, Some(&clients.id)).unwrap();
    drop(meetings);

    let again = open(dir.path(), &keys);
    assert_eq!(again.list().unwrap()[0].folder_id, Some(clients.id.clone()));
    assert_eq!(again.folders().unwrap(), [clients]);
}
