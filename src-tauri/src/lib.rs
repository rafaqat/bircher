// A lock guard in the head of a `match` or an `if let` lives to the end of that expression. In the job
// worker that held the database for a whole job.
#![warn(clippy::significant_drop_in_scrutinee)]

pub mod capture;
pub mod chat;
pub mod day;
pub mod domain;
pub mod echo;
pub mod embed;
pub mod enhance;
pub mod error;
pub mod events;
pub mod evidence;
pub mod export;
pub mod facts;
pub mod identity;
pub mod jobs;
pub mod keys;
pub mod llm;
pub mod mcp;
pub mod meetings;
pub mod models;
pub mod program_socket;
pub mod protocol;
pub mod scheduler;
pub mod search;
pub mod segmenter;
pub mod speakers;
pub mod store;
pub mod templates;
pub mod trust;
pub mod warm;

use std::ffi::{OsStr, OsString};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_dialog::{DialogExt, MessageDialogKind};

use crate::capture::{CaptureCommand, CaptureConfig};
use crate::domain::*;
use crate::events::{CoreEvent, EventSink};
use crate::identity::Identity;
use crate::keys::{KeyFile, KeyStore, Keychain};
use crate::llm::{Llm, LlmCommand};
use crate::meetings::{Meetings, NotesModel, SearchModel};
use crate::models::{LanguageModelStatus, ModelSpec, ModelStore};
use crate::program_socket::ProgramSocket;

pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(crate) fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

/// `BIRCHER_DATA_DIR`, or the data folder of this app: `~/Library/Application Support/Bircher` for the release
/// app, `~/Library/Application Support/Bircher Dev` for each other build.
pub fn data_dir(identity: Identity) -> Result<PathBuf, String> {
    identity.data_dir(
        std::env::var_os("BIRCHER_DATA_DIR"),
        std::env::var_os("HOME"),
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum KeyStoreKind {
    Keychain,
    File(PathBuf),
}

/// The login Keychain. A debug build uses the file `BIRCHER_KEY_FILE` names instead, because an unsigned build
/// gets a new code identity with every rebuild and the Keychain then asks for the login password again. The
/// release app could not open a data folder encrypted with a key that only a file holds, so the key file needs
/// `BIRCHER_DATA_DIR`.
fn key_store_kind(
    debug_build: bool,
    key_file: Option<&OsStr>,
    data_dir: Option<&OsStr>,
) -> Result<KeyStoreKind, String> {
    match key_file.filter(|path| debug_build && !path.is_empty()) {
        None => Ok(KeyStoreKind::Keychain),
        Some(_) if data_dir.is_none_or(OsStr::is_empty) => Err(
            "BIRCHER_KEY_FILE needs BIRCHER_DATA_DIR, so that a key file never encrypts the real data folder"
                .into(),
        ),
        Some(path) => Ok(KeyStoreKind::File(PathBuf::from(path))),
    }
}

fn key_store(identity: Identity) -> Result<Box<dyn KeyStore>, String> {
    let kind = key_store_kind(
        cfg!(debug_assertions),
        std::env::var_os("BIRCHER_KEY_FILE").as_deref(),
        std::env::var_os("BIRCHER_DATA_DIR").as_deref(),
    )?;
    Ok(match kind {
        KeyStoreKind::File(path) => {
            log::info!("database key in the key file {}", path.display());
            Box::new(KeyFile::new(path))
        }
        KeyStoreKind::Keychain => {
            log::info!("database key in the login Keychain");
            Box::new(Keychain::of(identity))
        }
    })
}

/// `BIRCHER_CAPTURE_BIN`, in a debug build only. macOS gives the sidecar the app's microphone and system-audio
/// permission, so a release build runs only the signed sidecar inside its bundle.
fn capture_override(debug_build: bool, value: Option<OsString>) -> Option<OsString> {
    value.filter(|_| debug_build)
}

struct TauriSink(AppHandle);

impl EventSink for TauriSink {
    fn emit(&self, event: CoreEvent) {
        if let Err(e) = self.0.emit(event.name(), &event) {
            log::warn!("cannot emit {}: {e}", event.name());
        }
    }
}

type Core<'a> = State<'a, Arc<Meetings>>;

fn err(e: error::Error) -> String {
    e.to_string()
}

#[tauri::command]
fn list_meetings(core: Core<'_>) -> Result<Vec<MeetingSummary>, String> {
    core.list().map_err(err)
}

/// The most hits that the window shows for one query.
const SEARCH_LIMIT: usize = 30;

/// The server of the search model ends when no search used it for this time. It holds 1.1 GiB and loads
/// in about 2 s.
const SEARCH_MODEL_IDLE: Duration = Duration::from_secs(60);

/// After a question of the chat, the notes model stays in memory for this time, so that the next question
/// does not wait about 10 s for the model to load. Long enough to read an answer and to type a question.
const CHAT_MODEL_IDLE: Duration = Duration::from_secs(90);

/// The notes model stays in memory between questions only on a Mac with this much memory. The next question
/// starts the search model while the notes model holds about 8 GB. On a Mac with 16 GB the two do not run
/// together: the notes model ends after each question. The limit is not measured on a smaller Mac.
const CHAT_MODEL_STAYS_FROM_BYTES: u64 = 24 << 30;

/// A question to the notes model about one meeting or about all meetings. It takes 10 to 30 s.
#[tauri::command]
async fn ask_meetings(
    core: Core<'_>,
    scope: ChatScope,
    question: String,
) -> Result<ChatAnswer, String> {
    let core = core.inner().clone();
    tauri::async_runtime::spawn_blocking(move || core.ask(&scope, &question))
        .await
        .map_err(|e| e.to_string())?
        .map_err(err)
}

/// The search with the search model. It can take seconds when the model is not in memory.
#[tauri::command]
async fn search_with_meaning(core: Core<'_>, query: String) -> Result<MeaningSearch, String> {
    let core = core.inner().clone();
    tauri::async_runtime::spawn_blocking(move || core.search_with_meaning(&query, SEARCH_LIMIT))
        .await
        .map_err(|e| e.to_string())?
        .map_err(err)
}

/// Asks the user for a file in the save panel and writes `text` to it: the Markdown of the meeting, which the
/// window made. The answer is the path of the file, or null when the user closed the panel. The core takes
/// no path from the window.
#[tauri::command]
async fn save_meeting_file(
    app: AppHandle,
    core: Core<'_>,
    id: MeetingId,
    text: String,
) -> Result<Option<String>, String> {
    let core = core.inner().clone();
    let save = move || -> crate::error::Result<Option<String>> {
        let meeting = core.detail(&id)?.meeting;
        let at_ms = meeting.started_at_ms.unwrap_or(meeting.created_at_ms);
        let mut panel = app
            .dialog()
            .file()
            .set_file_name(export::file_name(&meeting.title, at_ms))
            .add_filter("Markdown", &["md"]);
        if let Some(window) = app.get_webview_window("main") {
            panel = panel.set_parent(&window);
        }
        let Some(file) = panel.blocking_save_file() else {
            return Ok(None);
        };
        let path = file.into_path().map_err(|e| {
            crate::error::Error::Invalid(format!("the save panel gave no file: {e}"))
        })?;
        export::write(&path, &text)?;
        Ok(Some(path.display().to_string()))
    };
    tauri::async_runtime::spawn_blocking(save)
        .await
        .map_err(|e| e.to_string())?
        .map_err(err)
}

/// Not on the main thread: the first search after an update writes the index of each meeting.
#[tauri::command]
async fn search(core: Core<'_>, query: String) -> Result<Vec<SearchHit>, String> {
    let core = core.inner().clone();
    tauri::async_runtime::spawn_blocking(move || core.search(&query, SEARCH_LIMIT))
        .await
        .map_err(|e| e.to_string())?
        .map_err(err)
}

/// The file types of the open panel for an import. macOS reads the audio of each of them.
const AUDIO_FILE_TYPES: [&str; 9] = [
    "wav", "m4a", "mp3", "aiff", "aif", "caf", "flac", "mp4", "aac",
];

/// Asks for audio files in an open panel and makes one meeting from each. The answer is the number of
/// files, or null when the user closed the panel. The work goes on after the answer, and each file reports
/// with `import:state` events. The core takes no path from the window.
#[tauri::command]
async fn import_audio_files(app: AppHandle, core: Core<'_>) -> Result<Option<usize>, String> {
    let core = core.inner().clone();
    let pick = move || -> crate::error::Result<Option<usize>> {
        let mut panel = app
            .dialog()
            .file()
            .set_title("Import audio files")
            .add_filter("Audio", &AUDIO_FILE_TYPES);
        if let Some(window) = app.get_webview_window("main") {
            panel = panel.set_parent(&window);
        }
        let Some(picked) = panel.blocking_pick_files() else {
            return Ok(None);
        };
        let files = picked
            .into_iter()
            .map(|file| file.into_path())
            .collect::<Result<Vec<PathBuf>, _>>()
            .map_err(|e| {
                crate::error::Error::Invalid(format!("the open panel gave no file: {e}"))
            })?;
        let count = files.len();
        thread::Builder::new()
            .name("audio-import".into())
            .spawn(move || core.import_audio_files(&files))?;
        Ok(Some(count))
    };
    tauri::async_runtime::spawn_blocking(pick)
        .await
        .map_err(|e| e.to_string())?
        .map_err(err)
}

#[tauri::command]
fn create_meeting(core: Core<'_>, title: String) -> Result<Meeting, String> {
    core.create(&title).map_err(err)
}

#[tauri::command]
fn rename_meeting(core: Core<'_>, id: MeetingId, title: String) -> Result<(), String> {
    core.rename(&id, &title).map_err(err)
}

#[tauri::command]
fn list_folders(core: Core<'_>) -> Result<Vec<Folder>, String> {
    core.folders().map_err(err)
}

#[tauri::command]
fn create_folder(core: Core<'_>, name: String) -> Result<Folder, String> {
    core.create_folder(&name).map_err(err)
}

#[tauri::command]
fn rename_folder(core: Core<'_>, id: FolderId, name: String) -> Result<(), String> {
    core.rename_folder(&id, &name).map_err(err)
}

/// Deletes the folder. Its meetings stay, in no folder.
#[tauri::command]
fn delete_folder(core: Core<'_>, id: FolderId) -> Result<(), String> {
    core.delete_folder(&id).map_err(err)
}

/// Puts the meeting in a folder, or with no `folder` in no folder.
#[tauri::command]
fn set_meeting_folder(
    core: Core<'_>,
    id: MeetingId,
    folder: Option<FolderId>,
) -> Result<(), String> {
    core.set_folder(&id, folder.as_ref()).map_err(err)
}

#[tauri::command]
fn get_meeting(core: Core<'_>, id: MeetingId) -> Result<MeetingDetail, String> {
    core.detail(&id).map_err(err)
}

#[tauri::command]
fn start_capture(core: Core<'_>, id: MeetingId, mode: Option<RecordingMode>) -> Result<(), String> {
    core.start_capture(&id, mode).map_err(err)
}

#[tauri::command]
fn delete_audio(core: Core<'_>, id: MeetingId) -> Result<(), String> {
    core.delete_audio(&id).map_err(err)
}

#[tauri::command]
fn delete_meeting(core: Core<'_>, id: MeetingId) -> Result<(), String> {
    core.delete(&id).map_err(err)
}

#[tauri::command]
fn rename_speaker(
    core: Core<'_>,
    id: MeetingId,
    track: Track,
    speaker: u8,
    name: String,
) -> Result<(), String> {
    core.rename_speaker(&id, track, speaker, &name).map_err(err)
}

#[tauri::command]
fn speaker_names(core: Core<'_>) -> Result<Vec<String>, String> {
    core.speaker_names().map_err(err)
}

/// The apps that use a microphone now. Empty while the call prompt is off.
#[tauri::command]
fn mic_apps(core: Core<'_>) -> Vec<AppRef> {
    core.mic_apps()
}

/// Asks for the attention of the user once, in the Dock: the window shows the prompt to record a call.
/// Nothing happens while the app is in front.
#[tauri::command]
fn call_attention(window: tauri::WebviewWindow) -> Result<(), String> {
    window
        .request_user_attention(Some(tauri::UserAttentionType::Informational))
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn get_settings(core: Core<'_>) -> Result<Settings, String> {
    core.settings().map_err(err)
}

/// The socket for other programs is there only while the access is on. It opens before the setting is
/// stored, so the setting is not "on" with no socket.
#[tauri::command]
fn set_settings(
    core: Core<'_>,
    socket: State<'_, ProgramSocket>,
    settings: serde_json::Value,
) -> Result<(), String> {
    let settings = Settings::from_json(settings).map_err(err)?;
    let on = settings.program_access;
    let apply = |on: bool| {
        socket
            .apply(on)
            .map_err(|e| format!("the socket for other programs: {e}"))
    };
    if on {
        apply(true)?;
    }
    core.set_settings(settings).map_err(err)?;
    if !on {
        apply(false)?;
    }
    Ok(())
}

/// The templates of the enhanced note, for the list in the window.
#[tauri::command]
fn note_templates() -> Vec<templates::NoteTemplate> {
    templates::all()
}

/// The next enhanced note of the meeting uses this template. The note that exists does not change.
#[tauri::command]
fn set_meeting_template(
    core: Core<'_>,
    id: MeetingId,
    template: templates::TemplateId,
) -> Result<(), String> {
    core.set_template(&id, template).map_err(err)
}

#[tauri::command]
fn set_meeting_program_access(core: Core<'_>, id: MeetingId, open: bool) -> Result<(), String> {
    core.set_program_access(&id, open).map_err(err)
}

/// What the user gives to an MCP client so that it can start the bridge: this program with `--mcp`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
struct ProgramCommand {
    command: String,
    args: Vec<String>,
}

#[tauri::command]
fn program_access_command() -> Result<ProgramCommand, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    Ok(ProgramCommand {
        command: exe.display().to_string(),
        args: vec![BRIDGE_FLAG.into()],
    })
}

/// What macOS lets the app do with the calendar. With `ask`, macOS asks the user when it did not ask before.
#[tauri::command]
async fn calendar_access(core: Core<'_>, ask: bool) -> Result<CalendarAccess, String> {
    let core = core.inner().clone();
    tauri::async_runtime::spawn_blocking(move || core.calendar(ask))
        .await
        .map_err(|e| e.to_string())?
        .map(|now| now.access)
        .map_err(err)
}

#[tauri::command]
async fn list_apps(core: Core<'_>) -> Result<Vec<RunningApp>, String> {
    let core = core.inner().clone();
    tauri::async_runtime::spawn_blocking(move || core.list_apps())
        .await
        .map_err(|e| e.to_string())?
        .map_err(err)
}

#[tauri::command]
async fn stop_capture(core: Core<'_>, id: MeetingId) -> Result<(), String> {
    let core = core.inner().clone();
    tauri::async_runtime::spawn_blocking(move || core.stop_capture(&id))
        .await
        .map_err(|e| e.to_string())?
        .map_err(err)
}

#[tauri::command]
async fn pause_capture(core: Core<'_>, id: MeetingId, reason: PauseReason) -> Result<(), String> {
    let core = core.inner().clone();
    tauri::async_runtime::spawn_blocking(move || core.pause_capture(&id, reason))
        .await
        .map_err(|e| e.to_string())?
        .map_err(err)
}

#[tauri::command]
async fn resume_capture(core: Core<'_>, id: MeetingId) -> Result<(), String> {
    let core = core.inner().clone();
    tauri::async_runtime::spawn_blocking(move || core.resume_capture(&id))
        .await
        .map_err(|e| e.to_string())?
        .map_err(err)
}

#[tauri::command]
fn save_notes(
    core: Core<'_>,
    id: MeetingId,
    doc_json: serde_json::Value,
    blocks: Vec<BlockInput>,
) -> Result<Vec<EvidenceLink>, String> {
    core.save_notes(&id, doc_json, blocks).map_err(err)
}

#[tauri::command]
fn enhance_notes(core: Core<'_>, id: MeetingId) -> Result<Job, String> {
    core.enhance(&id).map_err(err)
}

#[tauri::command]
fn save_enhanced_notes(
    core: Core<'_>,
    id: MeetingId,
    revision_id: NoteRevisionId,
    doc_json: serde_json::Value,
    blocks: Vec<CitedBlockInput>,
) -> Result<Vec<Citation>, String> {
    core.save_enhanced_notes(&id, revision_id, doc_json, blocks)
        .map_err(err)
}

#[tauri::command]
async fn rebuild_transcript(core: Core<'_>, id: MeetingId) -> Result<(), String> {
    let core = core.inner().clone();
    tauri::async_runtime::spawn_blocking(move || core.rebuild_transcript(&id))
        .await
        .map_err(|e| e.to_string())?
        .map_err(err)
}

/// The models that the app can download: one writes the enhanced notes, one reads the texts for the search.
struct ModelStores {
    notes: Arc<ModelStore>,
    search: Arc<ModelStore>,
}

#[derive(Debug, Clone, Copy, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
enum ModelRole {
    Notes,
    Search,
}

impl ModelStores {
    /// Without a role: the notes model.
    fn of(&self, role: Option<ModelRole>) -> &Arc<ModelStore> {
        match role {
            None | Some(ModelRole::Notes) => &self.notes,
            Some(ModelRole::Search) => &self.search,
        }
    }
}

type Models<'a> = State<'a, ModelStores>;

#[tauri::command]
fn language_model_status(models: Models<'_>, model: Option<ModelRole>) -> LanguageModelStatus {
    models.of(model).status()
}

#[tauri::command]
fn download_language_model(models: Models<'_>, model: Option<ModelRole>) -> Result<(), String> {
    models.of(model).start_download().map_err(err)
}

#[tauri::command]
fn cancel_language_model_download(models: Models<'_>, model: Option<ModelRole>) {
    models.of(model).cancel_download()
}

#[tauri::command]
fn delete_language_model(models: Models<'_>, model: Option<ModelRole>) -> Result<(), String> {
    models.of(model).delete().map_err(err)
}

fn start_core(
    app: &mut tauri::App,
    identity: Result<Identity, String>,
) -> Result<(), Box<dyn std::error::Error>> {
    let identity = identity?;
    let data_dir = data_dir(identity)?;
    // The path the app was started with can be a symlink in a folder that holds another `bircher-capture`.
    let exe = std::env::current_exe()?.canonicalize()?;
    let exe_dir = exe
        .parent()
        .ok_or("the executable has no parent directory")?;
    let command = CaptureCommand::resolve(
        capture_override(
            cfg!(debug_assertions),
            std::env::var_os("BIRCHER_CAPTURE_BIN"),
        ),
        exe_dir,
    )
    .signed_as(trust::SidecarRequirement::of_running_app()?);
    log::info!(
        "{} ({}); data dir {}; capture sidecar `{command}`",
        identity.name(),
        identity.bundle_id(),
        data_dir.display()
    );
    let sink = Arc::new(TauriSink(app.handle().clone()));
    let model_store = |spec| -> Result<_, String> {
        Ok(Arc::new(ModelStore::new(
            &models::models_dir()?,
            spec,
            models::installed_memory_bytes(),
            sink.clone(),
        )))
    };
    let models = model_store(ModelSpec::gemma_4_12b())?;
    let search_models = model_store(ModelSpec::qwen3_embedding_0_6b())?;
    app.manage(ModelStores {
        notes: models.clone(),
        search: search_models.clone(),
    });
    // As for the sidecar: a release build runs only the signed program inside its bundle.
    let llama = LlmCommand::resolve(
        capture_override(
            cfg!(debug_assertions),
            std::env::var_os("BIRCHER_LLAMA_BIN"),
        ),
        exe_dir,
    )
    .signed_as(trust::SidecarRequirement::of_running_app_for(
        trust::LLAMA_IDENTIFIER,
    )?);
    let meetings = Meetings::open(
        data_dir.clone(),
        &*key_store(identity)?,
        CaptureConfig::new(command),
        sink,
    )
    .map_err(|e| format!("cannot open the data folder {}: {e}", data_dir.display()))?;
    let chat_idle = if models::installed_memory_bytes() >= CHAT_MODEL_STAYS_FROM_BYTES {
        CHAT_MODEL_IDLE
    } else {
        Duration::ZERO
    };
    meetings.start_workers(
        Llm::new(llama),
        NotesModel { models, chat_idle },
        Some(SearchModel {
            models: search_models,
            idle: SEARCH_MODEL_IDLE,
        }),
    )?;
    let meetings = Arc::new(meetings);
    sweep_audio_hourly(Arc::downgrade(&meetings))?;
    let socket = ProgramSocket::new(
        Arc::downgrade(&meetings),
        program_socket::socket_path(&data_dir),
    );
    // The app is usable without the socket, so a fault here does not stop the start.
    if let Err(e) = socket.apply(meetings.settings()?.program_access) {
        log::warn!("the socket for other programs: {e}");
    }
    app.manage(socket);
    app.manage(meetings);
    // The dev app must not look like the app that has the meetings of the user.
    if let Some(window) = app.get_webview_window("main") {
        window.set_title(identity.name())?;
    }
    Ok(())
}

/// Where `tauri-plugin-log` writes on macOS: a folder with the identifier of the configuration, and a file with
/// the name of the app. The dialog names it, because the log holds the details.
fn log_file(identifier: &str, app_name: &str) -> String {
    format!("~/Library/Logs/{identifier}/{app_name}.log")
}

fn start_failure_message(reason: &str, log_file: &str) -> String {
    format!("{reason}\n\nYour meetings are not changed. The details are in {log_file}.")
}

/// No command works without the core, so the window stays hidden and the app quits when the dialog closes.
fn report_start_failure(app: &AppHandle, reason: &str) {
    let quit = app.clone();
    let log_file = log_file(&app.config().identifier, &app.package_info().name);
    app.dialog()
        .message(start_failure_message(reason, &log_file))
        .kind(MessageDialogKind::Error)
        .title("Bircher cannot start")
        .show(move |_| quit.exit(1));
}

fn sweep_audio_hourly(meetings: Weak<Meetings>) -> std::io::Result<()> {
    thread::Builder::new()
        .name("audio-sweep".into())
        .spawn(move || loop {
            thread::sleep(Duration::from_secs(60 * 60));
            let Some(meetings) = meetings.upgrade() else {
                return;
            };
            if let Err(e) = meetings.sweep_audio(now_ms()) {
                log::error!("the hourly audio sweep failed: {e}");
            }
        })?;
    Ok(())
}

/// With this argument the program is the bridge of an MCP client, and no window opens.
const BRIDGE_FLAG: &str = "--mcp";
/// With this argument the program prints its bundle identifier and its data folder, with a tab between them,
/// and ends. `scripts/build-app.sh` installs an app only when the app says that it is the one that was asked for.
const IDENTITY_FLAG: &str = "--identity";

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let context = tauri::generate_context!();
    let identity = Identity::of(&context.config().identifier, cfg!(debug_assertions));
    let flag = std::env::args().nth(1);
    if let Some(flag @ (BRIDGE_FLAG | IDENTITY_FLAG)) = flag.as_deref() {
        let code = match identity.and_then(|identity| Ok((identity, data_dir(identity)?))) {
            Ok((_, dir)) if flag == BRIDGE_FLAG => {
                program_socket::bridge(&program_socket::socket_path(&dir))
            }
            Ok((identity, dir)) => {
                println!("{}\t{}", identity.bundle_id(), dir.display());
                0
            }
            Err(e) => {
                eprintln!("Bircher: {e}");
                1
            }
        };
        std::process::exit(code);
    }
    tauri::Builder::default()
        .plugin(
            tauri_plugin_log::Builder::new()
                .level(log::LevelFilter::Info)
                .build(),
        )
        .plugin(tauri_plugin_dialog::init())
        .setup(move |app| {
            // The window is created hidden. A setup error would be a panic whose message goes only to stderr.
            match start_core(app, identity) {
                Ok(()) => {
                    if let Some(window) = app.get_webview_window("main") {
                        window.show()?;
                    }
                }
                Err(e) => {
                    log::error!("Bircher cannot start: {e}");
                    report_start_failure(app.handle(), &e.to_string());
                }
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            list_meetings,
            search,
            search_with_meaning,
            ask_meetings,
            save_meeting_file,
            set_meeting_program_access,
            program_access_command,
            create_meeting,
            import_audio_files,
            rename_meeting,
            list_folders,
            create_folder,
            rename_folder,
            delete_folder,
            set_meeting_folder,
            get_meeting,
            start_capture,
            stop_capture,
            pause_capture,
            resume_capture,
            save_notes,
            rebuild_transcript,
            delete_audio,
            delete_meeting,
            rename_speaker,
            speaker_names,
            get_settings,
            set_settings,
            list_apps,
            calendar_access,
            mic_apps,
            call_attention,
            language_model_status,
            download_language_model,
            cancel_language_model_download,
            delete_language_model,
            enhance_notes,
            save_enhanced_notes,
            note_templates,
            set_meeting_template
        ])
        .run(context)
        .expect("error while running Bircher");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_debug_build_runs_another_capture_program() {
        let other = Some(OsString::from("/tmp/other-capture"));
        assert_eq!(capture_override(true, other.clone()), other);
        assert_eq!(capture_override(false, other), None);
        assert_eq!(capture_override(true, None), None);
    }

    #[test]
    fn the_start_failure_dialog_gives_the_reason_and_the_log_file() {
        assert_eq!(
            start_failure_message(
                "cannot open the data folder /d: another copy of Bircher uses it",
                &log_file("app.bircher.notes.dev", "Bircher Dev")
            ),
            "cannot open the data folder /d: another copy of Bircher uses it\n\n\
             Your meetings are not changed. The details are in ~/Library/Logs/app.bircher.notes.dev/Bircher Dev.log."
        );
    }

    #[test]
    fn only_a_debug_build_with_its_own_data_folder_keeps_the_key_in_a_file() {
        let file = Some(OsStr::new("/tmp/bircher.key"));
        let dir = Some(OsStr::new("/tmp/bircher-dev"));
        let empty = Some(OsStr::new(""));
        let needs_dir = Err(
            "BIRCHER_KEY_FILE needs BIRCHER_DATA_DIR, so that a key file never encrypts the real data folder"
                .to_string(),
        );
        for (debug_build, key_file, data_dir, expected) in [
            (false, file, dir, Ok(KeyStoreKind::Keychain)),
            (false, file, None, Ok(KeyStoreKind::Keychain)),
            (
                true,
                file,
                dir,
                Ok(KeyStoreKind::File("/tmp/bircher.key".into())),
            ),
            (true, file, None, needs_dir.clone()),
            (true, file, empty, needs_dir),
            (true, None, dir, Ok(KeyStoreKind::Keychain)),
            (true, empty, None, Ok(KeyStoreKind::Keychain)),
        ] {
            assert_eq!(
                key_store_kind(debug_build, key_file, data_dir),
                expected,
                "debug {debug_build}, key file {key_file:?}, data dir {data_dir:?}"
            );
        }
    }
}
