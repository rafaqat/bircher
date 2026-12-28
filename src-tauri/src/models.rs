//! The language model that writes the enhanced notes: which files it has, where they come from, their
//! download and their check (docs/architecture.md, "Language model").
//!
//! A model file is in `<models dir>/<model id>/<revision>/<file name>`. A download writes `<file name>.part`
//! and renames it only after its SHA-256 equals the pinned value. So a file with its final name is a file
//! that passed the check.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::error::{Error, Result};
use crate::events::{CoreEvent, EventSink};
use crate::lock;

/// A download gives up after this many attempts in a row that add no byte.
const MAX_ATTEMPTS_WITHOUT_PROGRESS: u32 = 4;
const PROGRESS_INTERVAL: Duration = Duration::from_millis(500);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelFile {
    pub name: String,
    pub url: String,
    pub bytes: u64,
    /// Lower-case hex.
    pub sha256: String,
}

/// The files of a model at one commit of its repository.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelRevision {
    pub revision: String,
    pub files: Vec<ModelFile>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Licence {
    pub name: String,
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelSpec {
    pub id: String,
    pub name: String,
    pub quantisation: String,
    /// Where the files come from, for the licence notice.
    pub source: String,
    pub licence: Licence,
    /// The model does not run on a Mac with less memory.
    pub min_memory_bytes: u64,
    /// Newest first. The app downloads the first one. An older one that is on disk stays in use until the
    /// first one has passed its check.
    pub revisions: Vec<ModelRevision>,
}

impl ModelSpec {
    /// Gemma 4 12B, instruction-tuned, 4 bits (Q4_K_M), as a GGUF file for llama.cpp.
    pub fn gemma_4_12b() -> Self {
        const REPO: &str = "bartowski/gemma-4-12B-it-GGUF";
        const REVISION: &str = "2ae7d41be21ca62de00a2d320ee9cec50daa3aa6";
        const FILE: &str = "gemma-4-12B-it-Q4_K_M.gguf";
        ModelSpec {
            id: "gemma-4-12b-it".into(),
            name: "Gemma 4 12B".into(),
            quantisation: "Q4_K_M".into(),
            source: format!("{REPO} on Hugging Face"),
            licence: Licence {
                name: "Apache License 2.0".into(),
                url: "https://www.apache.org/licenses/LICENSE-2.0".into(),
            },
            min_memory_bytes: 16 * 1024 * 1024 * 1024,
            revisions: vec![ModelRevision {
                revision: REVISION.into(),
                files: vec![ModelFile {
                    name: FILE.into(),
                    url: format!("https://huggingface.co/{REPO}/resolve/{REVISION}/{FILE}"),
                    bytes: 7_662_533_088,
                    sha256: "3962624dcd25b947d889dc9ae1bf275b61db6cd4dbe694057f34fffef1671509"
                        .into(),
                }],
            }],
        }
    }

    /// Qwen3-Embedding 0.6B at 8 bits (Q8_0), as a GGUF file for llama.cpp: the search model.
    pub fn qwen3_embedding_0_6b() -> Self {
        const REPO: &str = "Qwen/Qwen3-Embedding-0.6B-GGUF";
        const REVISION: &str = "370f27d7550e0def9b39c1f16d3fbaa13aa67728";
        const FILE: &str = "Qwen3-Embedding-0.6B-Q8_0.gguf";
        ModelSpec {
            id: "qwen3-embedding-0.6b".into(),
            name: "Qwen3-Embedding 0.6B".into(),
            quantisation: "Q8_0".into(),
            source: format!("{REPO} on Hugging Face"),
            licence: Licence {
                name: "Apache License 2.0".into(),
                url: "https://www.apache.org/licenses/LICENSE-2.0".into(),
            },
            // The server holds 1.1 GiB with this model (measured in unit 5.2).
            min_memory_bytes: 8 * 1024 * 1024 * 1024,
            revisions: vec![ModelRevision {
                revision: REVISION.into(),
                files: vec![ModelFile {
                    name: FILE.into(),
                    url: format!("https://huggingface.co/{REPO}/resolve/{REVISION}/{FILE}"),
                    bytes: 639_150_592,
                    sha256: "06507c7b42688469c4e7298b0a1e16deff06caf291cf0a5b278c308249c3e439"
                        .into(),
                }],
            }],
        }
    }

    fn newest(&self) -> &ModelRevision {
        &self.revisions[0]
    }
}

/// Where the newest revision is on its way to the disk.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(
    tag = "state",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum DownloadState {
    Missing,
    /// A download stopped. The next one continues after `done_bytes`.
    Partial {
        done_bytes: u64,
    },
    Downloading {
        done_bytes: u64,
    },
    /// All bytes are on disk and the SHA-256 check runs.
    Verifying,
    Ready,
    Failed {
        done_bytes: u64,
        reason: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LanguageModelStatus {
    pub id: String,
    pub name: String,
    pub quantisation: String,
    pub source: String,
    pub licence: Licence,
    /// The newest pinned revision, the one a download fetches.
    pub revision: String,
    pub total_bytes: u64,
    #[serde(flatten)]
    pub download: DownloadState,
    /// The revision that generation uses now. It is older than `revision` while the newest one is not ready.
    pub usable_revision: Option<String>,
    pub memory_bytes: u64,
    pub min_memory_bytes: u64,
    /// False on a Mac with less memory than the model needs. Such a Mac cannot download the model.
    pub supported: bool,
}

/// A revision whose files all passed their check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsableModel {
    pub revision: String,
    pub files: Vec<PathBuf>,
}

#[derive(Debug, Default)]
enum Activity {
    #[default]
    Idle,
    Downloading,
    Verifying,
    Failed(String),
}

#[derive(Default)]
struct Job {
    activity: Mutex<Activity>,
    curl: Mutex<Option<Child>>,
    cancelled: AtomicBool,
}

pub struct ModelStore {
    dir: PathBuf,
    spec: ModelSpec,
    memory_bytes: u64,
    curl: PathBuf,
    sink: Arc<dyn EventSink>,
    job: Arc<Job>,
}

/// `BIRCHER_MODELS_DIR`, or `~/Library/Application Support/Bircher/Models`. It does not follow
/// `BIRCHER_DATA_DIR`, so a run with a test data folder uses the model that is already on the Mac.
pub fn models_dir() -> std::result::Result<PathBuf, String> {
    if let Some(dir) = std::env::var_os("BIRCHER_MODELS_DIR").filter(|d| !d.is_empty()) {
        return Ok(PathBuf::from(dir));
    }
    let home = std::env::var_os("HOME").ok_or("HOME is not set")?;
    Ok(PathBuf::from(home).join("Library/Application Support/Bircher/Models"))
}

/// The memory of this Mac, from `sysctl hw.memsize`. 0 when the call fails, so no model is supported.
pub fn installed_memory_bytes() -> u64 {
    Command::new("/usr/sbin/sysctl")
        .args(["-n", "hw.memsize"])
        .output()
        .ok()
        .and_then(|out| String::from_utf8(out.stdout).ok())
        .and_then(|text| text.trim().parse().ok())
        .unwrap_or(0)
}

impl ModelStore {
    pub fn new(
        models_dir: &Path,
        spec: ModelSpec,
        memory_bytes: u64,
        sink: Arc<dyn EventSink>,
    ) -> Self {
        assert!(!spec.revisions.is_empty(), "a model has a revision");
        ModelStore {
            dir: models_dir.join(&spec.id),
            spec,
            memory_bytes,
            curl: PathBuf::from("/usr/bin/curl"),
            sink,
            job: Arc::default(),
        }
    }

    pub fn spec(&self) -> &ModelSpec {
        &self.spec
    }

    pub fn status(&self) -> LanguageModelStatus {
        let newest = self.spec.newest();
        let done_bytes = self.done_bytes(newest);
        let download = match &*lock(&self.job.activity) {
            Activity::Downloading => DownloadState::Downloading { done_bytes },
            Activity::Verifying => DownloadState::Verifying,
            Activity::Failed(reason) => DownloadState::Failed {
                done_bytes,
                reason: reason.clone(),
            },
            Activity::Idle if self.is_ready(newest) => DownloadState::Ready,
            Activity::Idle if done_bytes > 0 => DownloadState::Partial { done_bytes },
            Activity::Idle => DownloadState::Missing,
        };
        LanguageModelStatus {
            id: self.spec.id.clone(),
            name: self.spec.name.clone(),
            quantisation: self.spec.quantisation.clone(),
            source: self.spec.source.clone(),
            licence: self.spec.licence.clone(),
            revision: newest.revision.clone(),
            total_bytes: newest.files.iter().map(|f| f.bytes).sum(),
            download,
            usable_revision: self.usable().map(|m| m.revision),
            memory_bytes: self.memory_bytes,
            min_memory_bytes: self.spec.min_memory_bytes,
            supported: self.memory_bytes >= self.spec.min_memory_bytes,
        }
    }

    /// The newest revision that is whole on disk.
    pub fn usable(&self) -> Option<UsableModel> {
        self.spec
            .revisions
            .iter()
            .find(|r| self.is_ready(r))
            .map(|r| UsableModel {
                revision: r.revision.clone(),
                files: r.files.iter().map(|f| self.path(r, f)).collect(),
            })
    }

    /// Starts the download of the newest revision, or continues it. Does nothing when a download runs or
    /// the revision is ready.
    pub fn start_download(self: &Arc<Self>) -> Result<()> {
        if self.memory_bytes < self.spec.min_memory_bytes {
            return Err(Error::Invalid(format!(
                "{} needs a Mac with {} GB of memory. This Mac has {} GB.",
                self.spec.name,
                self.spec.min_memory_bytes >> 30,
                self.memory_bytes >> 30
            )));
        }
        {
            let mut activity = lock(&self.job.activity);
            if matches!(*activity, Activity::Downloading | Activity::Verifying)
                || self.is_ready(self.spec.newest())
            {
                return Ok(());
            }
            *activity = Activity::Downloading;
        }
        self.job.cancelled.store(false, Ordering::SeqCst);
        let store = self.clone();
        let spawned = thread::Builder::new()
            .name("model-download".into())
            .spawn(move || {
                let outcome = store.download_newest();
                let cancelled = store.job.cancelled.load(Ordering::SeqCst);
                *lock(&store.job.activity) = match outcome {
                    Err(e) if !cancelled => {
                        log::error!("the download of {} failed: {e}", store.spec.name);
                        Activity::Failed(e.to_string())
                    }
                    _ => Activity::Idle,
                };
                store.emit_status();
            });
        if let Err(e) = spawned {
            *lock(&self.job.activity) = Activity::Idle;
            return Err(e.into());
        }
        self.emit_status();
        Ok(())
    }

    /// Stops a download. The bytes on disk stay, and the next download continues after them.
    pub fn cancel_download(&self) {
        self.job.cancelled.store(true, Ordering::SeqCst);
        if let Some(curl) = lock(&self.job.curl).as_mut() {
            // The download thread reads the exit and reports the state.
            let _ = curl.kill();
        }
    }

    /// Deletes each revision on disk, whole or partial.
    pub fn delete(&self) -> Result<()> {
        let mut activity = lock(&self.job.activity);
        if matches!(*activity, Activity::Downloading | Activity::Verifying) {
            return Err(Error::Invalid("stop the download first".into()));
        }
        match fs::remove_dir_all(&self.dir) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
            _ => {}
        }
        *activity = Activity::Idle;
        drop(activity);
        self.emit_status();
        Ok(())
    }

    fn emit_status(&self) {
        self.sink.emit(CoreEvent::LanguageModel(self.status()));
    }

    fn path(&self, revision: &ModelRevision, file: &ModelFile) -> PathBuf {
        self.dir.join(&revision.revision).join(&file.name)
    }

    fn part(&self, revision: &ModelRevision, file: &ModelFile) -> PathBuf {
        self.dir
            .join(&revision.revision)
            .join(format!("{}.part", file.name))
    }

    fn is_whole(&self, revision: &ModelRevision, file: &ModelFile) -> bool {
        fs::metadata(self.path(revision, file)).is_ok_and(|m| m.is_file() && m.len() == file.bytes)
    }

    fn is_ready(&self, revision: &ModelRevision) -> bool {
        revision.files.iter().all(|f| self.is_whole(revision, f))
    }

    fn done_bytes(&self, revision: &ModelRevision) -> u64 {
        revision
            .files
            .iter()
            .map(|f| {
                if self.is_whole(revision, f) {
                    f.bytes
                } else {
                    fs::metadata(self.part(revision, f)).map_or(0, |m| m.len().min(f.bytes))
                }
            })
            .sum()
    }

    fn cancelled(&self) -> Result<()> {
        if self.job.cancelled.load(Ordering::SeqCst) {
            return Err(Error::Invalid("the download was stopped".into()));
        }
        Ok(())
    }

    fn download_newest(&self) -> Result<()> {
        let newest = self.spec.newest();
        fs::create_dir_all(self.dir.join(&newest.revision))?;
        for file in &newest.files {
            if self.is_whole(newest, file) {
                continue;
            }
            let part = self.part(newest, file);
            // A final name with another size did not come from a finished download.
            let _ = fs::remove_file(self.path(newest, file));
            if fs::metadata(&part).is_ok_and(|m| m.len() > file.bytes) {
                fs::remove_file(&part)?;
            }
            self.fetch(file, &part)?;
            *lock(&self.job.activity) = Activity::Verifying;
            self.emit_status();
            let found = self.sha256(&part)?;
            if found != file.sha256 {
                fs::remove_file(&part)?;
                return Err(Error::Invalid(format!(
                    "{} is not the pinned file: its SHA-256 is {found}, not {}. The file was deleted.",
                    file.name, file.sha256
                )));
            }
            fs::rename(&part, self.path(newest, file))?;
            *lock(&self.job.activity) = Activity::Downloading;
        }
        // The older revisions were the fallback. The newest one has passed its check.
        for older in &self.spec.revisions[1..] {
            let _ = fs::remove_dir_all(self.dir.join(&older.revision));
        }
        Ok(())
    }

    /// Brings `part` to the full size of `file`, across dropped connections.
    fn fetch(&self, file: &ModelFile, part: &Path) -> Result<()> {
        let size = |part: &Path| fs::metadata(part).map_or(0, |m| m.len());
        let mut attempts_without_progress = 0;
        while size(part) < file.bytes {
            self.cancelled()?;
            let before = size(part);
            let failure = self.run_curl(file, part)?;
            self.cancelled()?;
            if size(part) > before {
                attempts_without_progress = 0;
            } else {
                attempts_without_progress += 1;
            }
            if let Some(failure) = failure {
                if attempts_without_progress >= MAX_ATTEMPTS_WITHOUT_PROGRESS {
                    return Err(Error::Invalid(format!(
                        "the download of {} stopped: {failure}",
                        file.name
                    )));
                }
                log::warn!(
                    "the download of {} was interrupted at {} bytes: {failure}",
                    file.name,
                    size(part)
                );
                thread::sleep(Duration::from_secs(1));
            }
        }
        if size(part) != file.bytes {
            fs::remove_file(part)?;
            return Err(Error::Invalid(format!(
                "{} has more bytes than the pinned file. The file was deleted.",
                file.name
            )));
        }
        Ok(())
    }

    /// One `curl` run that continues `part`. Returns what curl reported when it failed.
    fn run_curl(&self, file: &ModelFile, part: &Path) -> Result<Option<String>> {
        let mut command = Command::new(&self.curl);
        command
            .args(["--fail", "--location", "--silent", "--show-error"])
            .args(["--continue-at", "-", "--connect-timeout", "30"])
            // A transfer below 1 kB/s for one minute is a dead connection.
            .args(["--speed-limit", "1024", "--speed-time", "60"])
            .args(["--user-agent", "Bircher"])
            .arg("--output")
            .arg(part);
        if file.url.starts_with("https://") {
            command.args(["--proto", "=https", "--proto-redir", "=https"]);
        }
        command
            .arg(&file.url)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        *lock(&self.job.curl) = Some(command.spawn()?);
        let mut reported = Instant::now();
        let status = loop {
            let exited = lock(&self.job.curl)
                .as_mut()
                .map(Child::try_wait)
                .transpose()?
                .flatten();
            if let Some(status) = exited {
                break status;
            }
            if reported.elapsed() >= PROGRESS_INTERVAL {
                reported = Instant::now();
                self.emit_status();
            }
            thread::sleep(Duration::from_millis(100));
        };
        let mut stderr = String::new();
        let exited = lock(&self.job.curl).take();
        if let Some(mut pipe) = exited.and_then(|c| c.stderr) {
            let _ = pipe.read_to_string(&mut stderr);
        }
        // Exit 33: the server does not continue a file. The next run starts it again.
        if status.code() == Some(33) {
            fs::remove_file(part)?;
        }
        Ok((!status.success()).then(|| format!("curl: {} ({status})", stderr.trim())))
    }

    fn sha256(&self, path: &Path) -> Result<String> {
        let mut file = fs::File::open(path)?;
        let mut hasher = Sha256::new();
        let mut buffer = vec![0u8; 1 << 20];
        loop {
            self.cancelled()?;
            let read = file.read(&mut buffer)?;
            if read == 0 {
                break;
            }
            hasher.update(&buffer[..read]);
        }
        Ok(hasher
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect())
    }
}
