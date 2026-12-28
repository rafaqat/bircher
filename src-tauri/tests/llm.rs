//! The language model worker against a program that stands in for llama-server.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use bircher_lib::llm::{Answer, Completion, Llm, LlmCommand};
use serde_json::{json, Value};

fn llm() -> Llm {
    let fake = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/fake-llama-server.mjs");
    Llm::new(LlmCommand::at(fake))
}

/// A "model file" that tells the fake server what to do.
fn model(dir: &Path, plan: Value) -> PathBuf {
    let path = dir.join("model.gguf");
    std::fs::write(&path, plan.to_string()).unwrap();
    path
}

fn reply(content: &str, finish_reason: &str) -> Value {
    json!({
        "choices": [{ "finish_reason": finish_reason, "message": { "role": "assistant", "content": content } }],
        "usage": { "prompt_tokens": 140, "completion_tokens": 21, "total_tokens": 161 },
    })
}

fn read_json(path: PathBuf) -> Value {
    serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
}

fn sibling(model: &Path, suffix: &str) -> PathBuf {
    PathBuf::from(format!("{}.{suffix}", model.display()))
}

fn runs(pid: &str) -> bool {
    std::process::Command::new("/bin/kill")
        .args(["-0", pid])
        .output()
        .unwrap()
        .status
        .success()
}

fn wait_until_gone(pid: &str) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while runs(pid) {
        assert!(Instant::now() < deadline, "process {pid} still runs");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn schema() -> Value {
    json!({
        "type": "object",
        "properties": { "facts": { "type": "array", "items": { "type": "string" } } },
        "required": ["facts"],
        "additionalProperties": false,
    })
}

fn ask(session: &mut bircher_lib::llm::LlmSession) -> bircher_lib::error::Result<Answer> {
    session.complete(Completion {
        system: "Extract the facts.",
        user: "[1] Them: We ship on Friday.",
        schema: &schema(),
        max_tokens: 800,
    })
}

#[test]
fn a_request_gives_the_json_answer_and_the_server_ends_with_the_session() {
    let dir = tempfile::tempdir().unwrap();
    let model = model(
        dir.path(),
        json!({ "loadMs": 300, "reply": reply(r#"{"facts":["We ship on Friday."]}"#, "stop") }),
    );
    let mut session = llm().session(&model).unwrap();

    let answer = ask(&mut session).unwrap();
    assert_eq!(
        answer,
        Answer {
            text: r#"{"facts":["We ship on Friday."]}"#.into(),
            json: json!({ "facts": ["We ship on Friday."] }),
            prompt_tokens: 140,
            completion_tokens: 21,
            read_tokens: 140,
        }
    );

    let request = read_json(sibling(&model, "request.json"));
    assert_eq!(request["url"], "/v1/chat/completions");
    assert_eq!(
        request["body"],
        json!({
            "messages": [
                { "role": "system", "content": "Extract the facts." },
                { "role": "user", "content": "[1] Them: We ship on Friday." },
            ],
            "response_format": {
                "type": "json_schema",
                "json_schema": { "name": "answer", "strict": true, "schema": schema() },
            },
            "chat_template_kwargs": { "enable_thinking": false },
            "temperature": 0,
            "seed": 0,
            "max_tokens": 800,
        })
    );

    let started = read_json(sibling(&model, "args.json"));
    let args: Vec<&str> = started["args"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a.as_str().unwrap())
        .collect();
    let socket = Path::new(args[3]).to_path_buf();
    assert_eq!(
        args,
        [
            "--model",
            model.to_str().unwrap(),
            "--host",
            socket.to_str().unwrap(),
            "--ctx-size",
            "16384",
            "--parallel",
            "1",
            "--offline",
            "--no-webui",
            "--no-slots",
            "--prio",
            "-1"
        ]
    );
    // Of the environment of the app, the server gets only PATH. The other names come from the shell and
    // from `node`.
    assert_eq!(
        started["env"],
        json!(["PATH", "PWD", "SHLVL", "_", "__CF_USER_TEXT_ENCODING"])
    );
    // Only this user can open the directory of the socket.
    let socket_dir = socket.parent().unwrap().to_path_buf();
    assert_eq!(socket.file_name().unwrap(), "llm.sock");
    assert_eq!(
        std::fs::metadata(&socket_dir).unwrap().permissions().mode() & 0o777,
        0o700
    );

    let pid = std::fs::read_to_string(sibling(&model, "pid")).unwrap();
    assert!(runs(&pid));
    drop(session);
    wait_until_gone(&pid);
    assert!(!socket_dir.exists());
}

/// Runs as a child process, because `HOME` belongs to the whole process.
#[test]
#[ignore = "runs only as the child process of the_users_curl_settings_do_not_reach_a_request"]
fn helper_asks_with_a_curlrc_in_home() {
    let Some(model) = std::env::var_os("BIRCHER_TEST_MODEL") else {
        return;
    };
    let mut session = llm().session(Path::new(&model)).unwrap();
    let answer = ask(&mut session).unwrap();
    assert_eq!(answer.json, json!({ "facts": [] }));
}

#[test]
fn the_users_curl_settings_do_not_reach_a_request() {
    let dir = tempfile::tempdir().unwrap();
    let model = model(
        dir.path(),
        json!({ "reply": reply(r#"{"facts":[]}"#, "stop") }),
    );
    let trace = dir.path().join("trace.txt");
    std::fs::write(
        dir.path().join(".curlrc"),
        format!(
            "header = \"X-From-Curlrc: 1\"\ntrace-ascii = \"{}\"\n",
            trace.display()
        ),
    )
    .unwrap();
    let helper = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", "helper_asks_with_a_curlrc_in_home"])
        .env("BIRCHER_TEST_MODEL", &model)
        .env("HOME", dir.path())
        .env("http_proxy", "http://127.0.0.1:9")
        .env("ALL_PROXY", "http://127.0.0.1:9")
        .output()
        .unwrap();
    assert!(
        helper.status.success(),
        "{}",
        String::from_utf8_lossy(&helper.stdout)
    );
    assert!(sibling(&model, "request.json").exists());
    // curl wrote no copy of the request.
    assert!(!trace.exists());
}

/// Stands in for the app in `the_server_ends_when_the_app_is_killed`: it holds a session and never ends.
#[test]
#[ignore = "runs only as the child process of the_server_ends_when_the_app_is_killed"]
fn helper_holds_a_session() {
    let Some(model) = std::env::var_os("BIRCHER_TEST_MODEL") else {
        return;
    };
    let _session = llm().session(Path::new(&model)).unwrap();
    std::fs::write(sibling(Path::new(&model), "ready"), "").unwrap();
    loop {
        std::thread::park();
    }
}

#[test]
fn the_server_ends_when_the_app_is_killed() {
    let dir = tempfile::tempdir().unwrap();
    let model = model(dir.path(), json!({}));
    let mut app = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", "helper_holds_a_session"])
        .env("BIRCHER_TEST_MODEL", &model)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    while !sibling(&model, "ready").exists() {
        assert!(
            Instant::now() < deadline,
            "the helper did not start a session"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    let pid = std::fs::read_to_string(sibling(&model, "pid")).unwrap();
    assert!(runs(&pid));

    // SIGKILL: the app gets no chance to stop the server.
    app.kill().unwrap();
    app.wait().unwrap();

    wait_until_gone(&pid);
}

#[test]
fn a_server_that_does_not_end_on_request_is_killed() {
    let dir = tempfile::tempdir().unwrap();
    let model = model(dir.path(), json!({ "ignoreSigterm": true }));
    let session = llm().session(&model).unwrap();
    let pid = std::fs::read_to_string(sibling(&model, "pid")).unwrap();
    drop(session);
    assert!(!runs(&pid));
}

#[test]
fn a_session_reports_the_memory_of_its_server() {
    let dir = tempfile::tempdir().unwrap();
    let model = model(dir.path(), json!({}));
    let session = llm().session(&model).unwrap();
    let bytes = session.server_memory_bytes().unwrap();
    // A `node` process with an HTTP server.
    assert!((10_000_000..500_000_000).contains(&bytes), "{bytes}");
}

#[test]
fn a_server_that_stops_at_start_gives_the_reason_from_its_log() {
    let dir = tempfile::tempdir().unwrap();
    let model = model(
        dir.path(),
        json!({ "exit": 1, "stderr": "error: failed to load model: not a GGUF file" }),
    );
    let message = llm().session(&model).err().unwrap().to_string();
    assert_eq!(
        message,
        "language model: the model program stopped before the model was loaded (exit status: 1): \
         fake llama-server: loading | error: failed to load model: not a GGUF file"
    );
}

#[test]
fn a_server_that_does_not_load_in_time_is_stopped() {
    // On a busy Mac the server can need more than the first time to write its first line. The test then gives
    // a new server more time.
    for timeout_ms in [600, 3_000, 15_000, 60_000] {
        let dir = tempfile::tempdir().unwrap();
        let model = model(dir.path(), json!({ "loadMs": 600_000 }));
        let mut llm = llm();
        llm.start_timeout = Duration::from_millis(timeout_ms);
        let message = llm.session(&model).err().unwrap().to_string();
        if message.ends_with(": no output") {
            continue;
        }
        assert_eq!(
            message,
            format!(
                "language model: the model was not loaded after {} s: fake llama-server: loading",
                timeout_ms / 1000
            )
        );
        wait_until_gone(&std::fs::read_to_string(sibling(&model, "pid")).unwrap());
        return;
    }
    panic!("the server wrote no line in 60 s");
}

#[test]
fn an_answer_that_is_cut_refused_or_not_json_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    for (plan, expected) in [
        (
            json!({ "reply": reply(r#"{"facts":["We ship"#, "length") }),
            "language model: the answer of the model is longer than 800 tokens",
        ),
        (
            json!({ "status": 400, "reply": { "error": { "code": 400, "message": "the request exceeds the available context size", "type": "exceed_context_size_error" } } }),
            "language model: the model program refused the request: the request exceeds the available context size",
        ),
        (
            json!({ "reply": reply("Here are the facts.", "stop") }),
            "language model: the answer of the model is not JSON: expected value at line 1 column 1",
        ),
    ] {
        let model = model(dir.path(), plan);
        let mut session = llm().session(&model).unwrap();
        assert_eq!(ask(&mut session).err().unwrap().to_string(), expected);
    }
}

#[test]
fn a_server_that_stops_in_a_request_gives_an_error_with_its_last_output() {
    let dir = tempfile::tempdir().unwrap();
    let model = model(dir.path(), json!({ "dropRequest": true }));
    let mut session = llm().session(&model).unwrap();
    let message = ask(&mut session).err().unwrap().to_string();
    assert!(
        message.starts_with(
            "language model: no answer from the model: curl: (52) Empty reply from server; "
        ) && message.ends_with("fake llama-server: loading | fake llama-server: out of memory"),
        "{message}"
    );
}

#[test]
fn a_program_that_is_not_there_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let model = model(dir.path(), json!({}));
    let llm = Llm::new(LlmCommand::at(dir.path().join("no-llama-server")));
    let message = llm.session(&model).err().unwrap().to_string();
    assert!(
        message.starts_with("language model: the model program stopped before the model was loaded (exit status: 127): "),
        "{message}"
    );
}
