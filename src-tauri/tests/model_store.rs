//! The model store against a local HTTP server and the real `curl`.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bircher_lib::events::{CoreEvent, EventSink};
use bircher_lib::models::*;
use sha2::{Digest, Sha256};

const GB: u64 = 1024 * 1024 * 1024;

#[derive(Default)]
struct Collect(Mutex<Vec<DownloadState>>);

impl EventSink for Collect {
    fn emit(&self, event: CoreEvent) {
        if let CoreEvent::LanguageModel(status) = event {
            self.0.lock().unwrap().push(status.download);
        }
    }
}

#[derive(Clone, Copy, Default)]
struct Faults {
    /// The first connection closes after this many body bytes.
    drop_first_after: Option<usize>,
    /// The wait after each 16 kB of the body.
    chunk_delay: Duration,
}

/// Serves `body` at any path, whole or from the start that a `Range: bytes=<start>-` header names.
struct Server {
    url: String,
    /// The range start of each request, in order. None for a request with no Range header.
    ranges: Arc<Mutex<Vec<Option<u64>>>>,
}

fn serve(body: Vec<u8>, faults: Faults) -> Server {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/model.gguf", listener.local_addr().unwrap());
    let ranges = Arc::new(Mutex::new(Vec::new()));
    let log = ranges.clone();
    std::thread::spawn(move || {
        for (index, stream) in listener.incoming().enumerate() {
            let Ok(stream) = stream else { return };
            let limit = faults.drop_first_after.filter(|_| index == 0);
            // A client that goes away in the middle of a body is part of the tests.
            let _ = answer(stream, &body, &log, limit, faults.chunk_delay);
        }
    });
    Server { url, ranges }
}

fn answer(
    mut stream: TcpStream,
    body: &[u8],
    log: &Mutex<Vec<Option<u64>>>,
    limit: Option<usize>,
    chunk_delay: Duration,
) -> std::io::Result<()> {
    let mut request = Vec::new();
    let mut byte = [0u8; 1];
    while !request.ends_with(b"\r\n\r\n") {
        if stream.read(&mut byte)? == 0 {
            return Ok(());
        }
        request.push(byte[0]);
    }
    let request = String::from_utf8_lossy(&request).to_lowercase();
    let start = request
        .lines()
        .find_map(|line| line.strip_prefix("range: bytes="))
        .and_then(|range| range.trim_end_matches('-').parse::<u64>().ok());
    log.lock().unwrap().push(start);
    let from = start.unwrap_or(0) as usize;
    if from >= body.len() {
        return stream
            .write_all(b"HTTP/1.1 416 Range Not Satisfiable\r\nContent-Length: 0\r\n\r\n");
    }
    let head = match start {
        Some(_) => format!(
            "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {from}-{}/{}\r\n",
            body.len() - 1,
            body.len()
        ),
        None => "HTTP/1.1 200 OK\r\n".to_string(),
    };
    write!(
        stream,
        "{head}Content-Length: {}\r\nConnection: close\r\n\r\n",
        body.len() - from
    )?;
    let sent = &body[from..];
    for chunk in sent[..limit.unwrap_or(sent.len()).min(sent.len())].chunks(16 * 1024) {
        stream.write_all(chunk)?;
        stream.flush()?;
        std::thread::sleep(chunk_delay);
    }
    Ok(())
}

fn body(bytes: usize, seed: u8) -> Vec<u8> {
    (0..bytes)
        .map(|i| (i as u8).wrapping_mul(31).wrapping_add(seed))
        .collect()
}

fn sha256(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn revision(name: &str, url: &str, pinned: &[u8]) -> ModelRevision {
    ModelRevision {
        revision: name.into(),
        files: vec![ModelFile {
            name: "model.gguf".into(),
            url: url.into(),
            bytes: pinned.len() as u64,
            sha256: sha256(pinned),
        }],
    }
}

fn spec(revisions: Vec<ModelRevision>) -> ModelSpec {
    ModelSpec {
        id: "test-model".into(),
        name: "Test Model".into(),
        quantisation: "Q4_K_M".into(),
        source: "a test server".into(),
        licence: Licence {
            name: "Apache License 2.0".into(),
            url: "https://www.apache.org/licenses/LICENSE-2.0".into(),
        },
        min_memory_bytes: 16 * GB,
        revisions,
    }
}

fn store(dir: &Path, spec: ModelSpec) -> (Arc<ModelStore>, Arc<Collect>) {
    let sink = Arc::new(Collect::default());
    let store = Arc::new(ModelStore::new(dir, spec, 32 * GB, sink.clone()));
    (store, sink)
}

fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn wait_for_the_end(store: &ModelStore) -> DownloadState {
    wait_until("the end of the download", || {
        !matches!(
            store.status().download,
            DownloadState::Downloading { .. } | DownloadState::Verifying
        )
    });
    store.status().download
}

#[test]
fn a_download_stores_the_checked_file_under_its_revision() {
    let dir = tempfile::tempdir().unwrap();
    let pinned = body(300_000, 1);
    let server = serve(pinned.clone(), Faults::default());
    let (store, sink) = store(
        dir.path(),
        spec(vec![revision("rev-a", &server.url, &pinned)]),
    );
    assert_eq!(store.status().download, DownloadState::Missing);
    assert_eq!(store.usable(), None);

    store.start_download().unwrap();
    assert_eq!(wait_for_the_end(&store), DownloadState::Ready);

    let file = dir.path().join("test-model/rev-a/model.gguf");
    assert_eq!(std::fs::read(&file).unwrap(), pinned);
    assert!(!dir.path().join("test-model/rev-a/model.gguf.part").exists());
    assert_eq!(
        store.usable(),
        Some(UsableModel {
            revision: "rev-a".into(),
            files: vec![file]
        })
    );
    assert_eq!(*server.ranges.lock().unwrap(), [None]);
    let states = sink.0.lock().unwrap().clone();
    assert_eq!(
        states.first(),
        Some(&DownloadState::Downloading { done_bytes: 0 })
    );
    assert!(states.contains(&DownloadState::Verifying), "{states:?}");
    assert_eq!(states.last(), Some(&DownloadState::Ready));
    assert_eq!(
        serde_json::to_value(store.status()).unwrap(),
        serde_json::json!({
            "id": "test-model",
            "name": "Test Model",
            "quantisation": "Q4_K_M",
            "source": "a test server",
            "licence": {"name": "Apache License 2.0", "url": "https://www.apache.org/licenses/LICENSE-2.0"},
            "revision": "rev-a",
            "totalBytes": 300_000,
            "state": "ready",
            "usableRevision": "rev-a",
            "memoryBytes": 32 * GB,
            "minMemoryBytes": 16 * GB,
            "supported": true
        })
    );

    // A second start has nothing to do.
    store.start_download().unwrap();
    assert_eq!(store.status().download, DownloadState::Ready);
    assert_eq!(server.ranges.lock().unwrap().len(), 1);
}

#[test]
fn a_dropped_connection_continues_after_the_bytes_on_disk() {
    let dir = tempfile::tempdir().unwrap();
    let pinned = body(300_000, 2);
    let faults = Faults {
        drop_first_after: Some(100_000),
        ..Faults::default()
    };
    let server = serve(pinned.clone(), faults);
    let (store, _) = store(
        dir.path(),
        spec(vec![revision("rev-a", &server.url, &pinned)]),
    );

    store.start_download().unwrap();
    assert_eq!(wait_for_the_end(&store), DownloadState::Ready);

    assert_eq!(*server.ranges.lock().unwrap(), [None, Some(100_000)]);
    assert_eq!(
        std::fs::read(dir.path().join("test-model/rev-a/model.gguf")).unwrap(),
        pinned
    );
}

#[test]
fn a_stopped_download_continues_in_a_later_run_of_the_app() {
    let dir = tempfile::tempdir().unwrap();
    let pinned = body(600_000, 3);
    let faults = Faults {
        chunk_delay: Duration::from_millis(15),
        ..Faults::default()
    };
    let server = serve(pinned.clone(), faults);
    let pinned_spec = spec(vec![revision("rev-a", &server.url, &pinned)]);
    let (first, _) = store(dir.path(), pinned_spec.clone());
    first.start_download().unwrap();
    wait_until(
        "the first bytes",
        || matches!(first.status().download, DownloadState::Downloading { done_bytes } if done_bytes > 0),
    );
    assert_eq!(
        first.delete().unwrap_err().to_string(),
        "invalid input: stop the download first"
    );

    first.cancel_download();
    let DownloadState::Partial { done_bytes } = wait_for_the_end(&first) else {
        panic!("{:?}", first.status().download);
    };
    assert!(0 < done_bytes && done_bytes < 600_000, "{done_bytes}");
    assert_eq!(first.usable(), None);
    drop(first);

    let (second, _) = store(dir.path(), pinned_spec);
    assert_eq!(
        second.status().download,
        DownloadState::Partial { done_bytes }
    );
    second.start_download().unwrap();
    assert_eq!(wait_for_the_end(&second), DownloadState::Ready);
    assert_eq!(*server.ranges.lock().unwrap(), [None, Some(done_bytes)]);
    assert_eq!(
        std::fs::read(dir.path().join("test-model/rev-a/model.gguf")).unwrap(),
        pinned
    );
}

#[test]
fn a_changed_file_is_rejected_and_deleted() {
    let dir = tempfile::tempdir().unwrap();
    let pinned = body(300_000, 4);
    let mut changed = pinned.clone();
    changed[150_000] ^= 1;
    let server = serve(changed.clone(), Faults::default());
    let (store, _) = store(
        dir.path(),
        spec(vec![revision("rev-a", &server.url, &pinned)]),
    );

    store.start_download().unwrap();
    let reason = format!(
        "invalid input: model.gguf is not the pinned file: its SHA-256 is {}, not {}. The file was deleted.",
        sha256(&changed),
        sha256(&pinned)
    );
    assert_eq!(
        wait_for_the_end(&store),
        DownloadState::Failed {
            done_bytes: 0,
            reason
        }
    );
    assert_eq!(store.usable(), None);
    let left: Vec<_> = std::fs::read_dir(dir.path().join("test-model/rev-a"))
        .unwrap()
        .collect();
    assert!(left.is_empty(), "{left:?}");

    // A file with the final name and the right size, put there by another program, is not checked again.
    // A file with another size is not accepted.
    std::fs::write(
        dir.path().join("test-model/rev-a/model.gguf"),
        &pinned[..10],
    )
    .unwrap();
    assert_eq!(store.usable(), None);
}

#[test]
fn an_older_revision_stays_in_use_until_the_newest_one_passes_its_check() {
    let dir = tempfile::tempdir().unwrap();
    let (old, new) = (body(200_000, 5), body(300_000, 6));
    let old_server = serve(old.clone(), Faults::default());
    let old_revision = revision("rev-old", &old_server.url, &old);
    let (before_update, _) = store(dir.path(), spec(vec![old_revision.clone()]));
    before_update.start_download().unwrap();
    assert_eq!(wait_for_the_end(&before_update), DownloadState::Ready);
    let old_file = dir.path().join("test-model/rev-old/model.gguf");

    // The update pins a new revision, but the server gives another file for it.
    let bad_server = serve(body(300_000, 7), Faults::default());
    let (failing, _) = store(
        dir.path(),
        spec(vec![
            revision("rev-new", &bad_server.url, &new),
            old_revision.clone(),
        ]),
    );
    assert_eq!(failing.status().download, DownloadState::Missing);
    assert_eq!(failing.status().usable_revision.as_deref(), Some("rev-old"));
    failing.start_download().unwrap();
    assert!(matches!(
        wait_for_the_end(&failing),
        DownloadState::Failed { .. }
    ));
    assert_eq!(
        failing.usable(),
        Some(UsableModel {
            revision: "rev-old".into(),
            files: vec![old_file.clone()]
        })
    );

    let good_server = serve(new.clone(), Faults::default());
    let (updated, _) = store(
        dir.path(),
        spec(vec![
            revision("rev-new", &good_server.url, &new),
            old_revision,
        ]),
    );
    updated.start_download().unwrap();
    assert_eq!(wait_for_the_end(&updated), DownloadState::Ready);
    assert_eq!(updated.status().usable_revision.as_deref(), Some("rev-new"));
    assert!(!old_file.exists());
}

#[test]
fn a_mac_with_too_little_memory_gets_no_download() {
    let dir = tempfile::tempdir().unwrap();
    let pinned = body(1_000, 8);
    let server = serve(pinned.clone(), Faults::default());
    let store = Arc::new(ModelStore::new(
        dir.path(),
        spec(vec![revision("rev-a", &server.url, &pinned)]),
        8 * GB,
        Arc::new(Collect::default()),
    ));

    assert!(!store.status().supported);
    assert_eq!(
        store.start_download().unwrap_err().to_string(),
        "invalid input: Test Model needs a Mac with 16 GB of memory. This Mac has 8 GB."
    );
    assert!(server.ranges.lock().unwrap().is_empty());
}

#[test]
fn delete_removes_the_model_and_a_server_that_is_away_fails_the_download() {
    let dir = tempfile::tempdir().unwrap();
    let pinned = body(50_000, 9);
    let server = serve(pinned.clone(), Faults::default());
    let (store, _) = store(
        dir.path(),
        spec(vec![revision("rev-a", &server.url, &pinned)]),
    );
    store.start_download().unwrap();
    assert_eq!(wait_for_the_end(&store), DownloadState::Ready);

    store.delete().unwrap();
    assert_eq!(store.status().download, DownloadState::Missing);
    assert!(!dir.path().join("test-model").exists());
    store.delete().unwrap();

    // Port 9 is the discard service. Nothing listens there.
    let (away, _) = self::store(
        dir.path(),
        spec(vec![revision(
            "rev-a",
            "http://127.0.0.1:9/model.gguf",
            &pinned,
        )]),
    );
    away.start_download().unwrap();
    let DownloadState::Failed { done_bytes, reason } = wait_for_the_end(&away) else {
        panic!("{:?}", away.status().download);
    };
    assert_eq!(done_bytes, 0);
    assert!(
        reason.starts_with("invalid input: the download of model.gguf stopped: curl: "),
        "{reason}"
    );
    // The next start tries again.
    away.start_download().unwrap();
    assert!(matches!(
        wait_for_the_end(&away),
        DownloadState::Failed { .. }
    ));
}

#[test]
fn the_pinned_model_is_gemma_4_12b_at_one_commit() {
    let spec = ModelSpec::gemma_4_12b();
    assert_eq!(spec.revisions.len(), 1);
    let file = &spec.revisions[0].files[0];
    assert_eq!(
        file.url,
        "https://huggingface.co/bartowski/gemma-4-12B-it-GGUF/resolve/2ae7d41be21ca62de00a2d320ee9cec50daa3aa6/gemma-4-12B-it-Q4_K_M.gguf"
    );
    assert_eq!((file.bytes, file.sha256.len()), (7_662_533_088, 64));
}

/// Downloads 7.66 GB into the real models folder (or `BIRCHER_MODELS_DIR`), so the installed app finds the
/// model. It stops the download once after the first 20 MB and continues it.
#[test]
#[ignore = "downloads the 7.66 GB model from Hugging Face"]
fn the_pinned_gemma_file_downloads_with_one_stop_and_passes_its_check() {
    let (store, _) = store(&models_dir().unwrap(), ModelSpec::gemma_4_12b());
    let wait = |what: &str, done: &dyn Fn(&DownloadState) -> bool| {
        let deadline = Instant::now() + Duration::from_secs(6 * 60 * 60);
        let mut reported = Instant::now();
        loop {
            let state = store.status().download;
            if done(&state) {
                return state;
            }
            assert!(
                !matches!(state, DownloadState::Failed { .. }),
                "waiting for {what}: {state:?}"
            );
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            if reported.elapsed() > Duration::from_secs(30) {
                reported = Instant::now();
                println!("{state:?}");
            }
            std::thread::sleep(Duration::from_millis(500));
        }
    };
    if store.status().download != DownloadState::Ready {
        store.start_download().unwrap();
        let begun = store.status().download;
        println!("start: {begun:?}");
        let DownloadState::Downloading { done_bytes: start } = begun else {
            panic!("{begun:?}");
        };
        wait(
            "20 MB more",
            &|s| matches!(s, DownloadState::Downloading { done_bytes } if *done_bytes > start + 20_000_000),
        );
        store.cancel_download();
        let stopped = wait("the stop", &|s| matches!(s, DownloadState::Partial { .. }));
        println!("stopped: {stopped:?}");
        let DownloadState::Partial {
            done_bytes: at_stop,
        } = stopped
        else {
            unreachable!()
        };
        store.start_download().unwrap();
        let resumed = store.status().download;
        println!("resumed: {resumed:?}");
        assert!(
            matches!(resumed, DownloadState::Downloading { done_bytes } if done_bytes >= at_stop),
            "{resumed:?}"
        );
        wait("the checked file", &|s| *s == DownloadState::Ready);
    }
    let usable = store.usable().unwrap();
    println!("ready: {usable:?}");
    assert_eq!(
        std::fs::metadata(&usable.files[0]).unwrap().len(),
        7_662_533_088
    );
}
