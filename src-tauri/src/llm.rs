//! The language model worker (docs/architecture.md, "Language model worker").
//!
//! The model runs in `llama-server` from llama.cpp, a separate process. A fault or a memory limit in the
//! model then ends that process and not the app. The process listens on a Unix socket in a directory that
//! only this user can open. It has no TCP port.

use std::ffi::{OsStr, OsString};
use std::fs::{self, DirBuilder, File};
use std::io::Write;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::error::{Error, Result};
use crate::lock;
use crate::trust::SidecarRequirement;

/// `sun_path` of a Unix socket address on macOS holds 104 bytes with the final zero.
const MAX_SOCKET_PATH_BYTES: usize = 103;

/// The most tokens of one text for an embedding.
pub const EMBEDDING_CONTEXT_TOKENS: u32 = 2048;

/// Runs the server and ends it when the standard input of this shell closes. The app holds the other end of
/// that pipe, so the server also ends when the app stops for any reason. Without this, a fault in the app
/// leaves a process that holds the whole model in memory.
/// A server that does not end on SIGTERM in 3 s gets SIGKILL. The shell has not waited for the server at
/// that time, so the process id is still the id of the server.
/// The first argument is the file that gets the process id of the server.
/// After the server ends, the standard error of the shell goes to /dev/null. If the shell sees the end of
/// the watcher before its own exit, it reports that as a "Terminated" line, and that line would be the last
/// output of the model program in an error message.
const RUN_UNTIL_STDIN_CLOSES: &str = r#"pid_file=$1
shift
exec 3<&0
"$@" 3<&- </dev/null &
server=$!
echo "$server" > "$pid_file"
(cat <&3 >/dev/null; kill "$server" 2>/dev/null; sleep 3; kill -9 "$server" 2>/dev/null) &
watch=$!
wait "$server"
status=$?
exec 2>/dev/null
kill "$watch"
exit "$status""#;

#[derive(Debug, Clone)]
pub struct LlmCommand {
    program: PathBuf,
    leading_args: Vec<OsString>,
    /// The signature the program file must have before each run.
    signature: Option<SidecarRequirement>,
}

impl LlmCommand {
    /// `BIRCHER_LLAMA_BIN` first, then the program that `scripts/build-app.sh` puts in the app bundle.
    pub fn resolve(env_override: Option<OsString>, exe_dir: &Path) -> LlmCommand {
        match env_override.filter(|v| !v.is_empty()) {
            Some(path) => LlmCommand::at(PathBuf::from(path)),
            None => LlmCommand::at(exe_dir.join("../Helpers/llama/llama-server")),
        }
    }

    /// A `.mjs` script runs with `node`.
    pub fn at(path: PathBuf) -> LlmCommand {
        if path.extension() == Some(OsStr::new("mjs")) {
            LlmCommand {
                program: "node".into(),
                leading_args: vec![path.into_os_string()],
                signature: None,
            }
        } else {
            LlmCommand {
                program: path,
                leading_args: vec![],
                signature: None,
            }
        }
    }

    pub fn signed_as(mut self, signature: Option<SidecarRequirement>) -> LlmCommand {
        self.signature = signature;
        self
    }
}

#[derive(Debug, Clone)]
pub struct Llm {
    command: LlmCommand,
    /// The most tokens that one request and its answer can have together.
    pub context_tokens: u32,
    /// How long the server may take to load the model.
    pub start_timeout: Duration,
    /// How long one request may take.
    pub request_timeout: Duration,
}

/// One request: a system text, a user text, and the JSON schema that the answer must satisfy.
#[derive(Debug, Clone, Copy)]
pub struct Completion<'a> {
    pub system: &'a str,
    pub user: &'a str,
    pub schema: &'a Value,
    pub max_tokens: u32,
}

/// The answer of the model. `text` is JSON that satisfies the schema of the request.
#[derive(Debug, Clone, PartialEq)]
pub struct Answer {
    pub text: String,
    pub json: Value,
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    /// The tokens of the request that the model read for this answer. The server keeps its last request, so
    /// a request that starts with the same text reads only the rest.
    pub read_tokens: u64,
}

impl Llm {
    pub fn new(command: LlmCommand) -> Llm {
        Llm {
            command,
            context_tokens: 16384,
            start_timeout: Duration::from_secs(300),
            request_timeout: Duration::from_secs(1800),
        }
    }

    /// Starts a server with the model file and waits until the model is loaded. The server, and the memory
    /// of the model, live as long as the session.
    pub fn session(&self, model: &Path) -> Result<LlmSession> {
        self.start(model, &["--ctx-size", &self.context_tokens.to_string()])
    }

    /// Starts a server that gives the embedding of a text and writes no text. `model` is an embedding model
    /// that takes its embedding from the last token (Qwen3-Embedding). A text can have
    /// `EMBEDDING_CONTEXT_TOKENS` tokens at most.
    pub fn embedding_session(&self, model: &Path) -> Result<LlmSession> {
        let tokens = EMBEDDING_CONTEXT_TOKENS.to_string();
        self.start(
            model,
            &[
                "--ctx-size",
                &tokens,
                // The server reads a text in one batch.
                "--ubatch-size",
                &tokens,
                "--embedding",
                "--pooling",
                "last",
            ],
        )
    }

    fn start(&self, model: &Path, mode: &[&str]) -> Result<LlmSession> {
        if let Some(signature) = &self.command.signature {
            signature.check(&self.command.program)?;
        }
        let dir = private_dir()?;
        let socket = dir.join("llm.sock");
        if socket.as_os_str().len() > MAX_SOCKET_PATH_BYTES {
            let _ = fs::remove_dir_all(&dir);
            return Err(Error::Model(format!(
                "the socket path `{}` is longer than {MAX_SOCKET_PATH_BYTES} bytes",
                socket.display()
            )));
        }
        let log = dir.join("server.log");
        let started = File::create(&log).and_then(|out| {
            let err = out.try_clone()?;
            Command::new("/bin/sh")
                .arg("-c")
                .arg(RUN_UNTIL_STDIN_CLOSES)
                .arg("bircher-llm")
                .arg(dir.join("server.pid"))
                .arg(&self.command.program)
                .args(&self.command.leading_args)
                .arg("--model")
                .arg(model)
                .arg("--host")
                .arg(&socket)
                .args(mode)
                // One request at a time: one slot gets the whole context.
                .args(["--parallel", "1"])
                // No network, no chat page, and no endpoint that shows the text of a request.
                .args(["--offline", "--no-webui", "--no-slots"])
                // Below the priority of the app and of the capture sidecar.
                .args(["--prio", "-1"])
                // A variable such as LLAMA_ARG_HOST in the environment of the user would change the server.
                // PATH stays: the shell needs it to find `node` for a script in a development build.
                .env_clear()
                .envs(std::env::var_os("PATH").map(|path| ("PATH", path)))
                .stdin(Stdio::piped())
                .stdout(out)
                .stderr(err)
                .spawn()
        });
        let mut child = match started {
            Ok(child) => child,
            Err(e) => {
                let _ = fs::remove_dir_all(&dir);
                return Err(Error::Model(format!(
                    "cannot start the model program `{}`: {e}",
                    self.command.program.display()
                )));
            }
        };
        let mut session = LlmSession {
            stdin: Arc::new(Mutex::new(child.stdin.take())),
            child,
            dir,
            socket,
            log,
            request_timeout: self.request_timeout,
        };
        session.wait_until_ready(self.start_timeout)?;
        Ok(session)
    }
}

/// A new directory that only this user can open, for the socket and the log of one server.
fn private_dir() -> Result<PathBuf> {
    let mut random = [0u8; 8];
    getrandom::fill(&mut random).map_err(|e| Error::Model(format!("no random bytes: {e}")))?;
    let name: String = random.iter().map(|b| format!("{b:02x}")).collect();
    let dir = std::env::temp_dir().join(format!("bircher-llm-{name}"));
    // `create` fails when the path exists, so another program cannot prepare the directory.
    DirBuilder::new().mode(0o700).create(&dir)?;
    Ok(dir)
}

pub struct LlmSession {
    child: Child,
    /// The pipe that keeps the server alive (`RUN_UNTIL_STDIN_CLOSES`).
    stdin: Arc<Mutex<Option<ChildStdin>>>,
    dir: PathBuf,
    socket: PathBuf,
    log: PathBuf,
    request_timeout: Duration,
}

impl LlmSession {
    fn wait_until_ready(&mut self, timeout: Duration) -> Result<()> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(status) = self.child.try_wait()? {
                return Err(Error::Model(format!(
                    "the model program stopped before the model was loaded ({status}): {}",
                    self.log_tail()
                )));
            }
            if self.socket.exists() {
                let health = self
                    .curl(Duration::from_secs(2))
                    .arg("http://localhost/health")
                    .output()?;
                let ready = serde_json::from_slice::<Value>(&health.stdout)
                    .is_ok_and(|body| body["status"] == "ok");
                if ready {
                    return Ok(());
                }
            }
            if Instant::now() >= deadline {
                return Err(Error::Model(format!(
                    "the model was not loaded after {} s: {}",
                    timeout.as_secs(),
                    self.log_tail()
                )));
            }
            thread::sleep(Duration::from_millis(200));
        }
    }

    fn curl(&self, max_time: Duration) -> Command {
        let mut curl = Command::new("/usr/bin/curl");
        // `--disable` must be the first argument: curl then does not read `~/.curlrc`. An option in that
        // file, or a proxy variable in the environment, could send the text of a request to another place.
        curl.env_clear()
            .args(["--disable", "--noproxy", "*"])
            .args(["--silent", "--show-error", "--max-time"])
            .arg(max_time.as_secs().max(1).to_string())
            .arg("--unix-socket")
            .arg(&self.socket);
        curl
    }

    /// The last lines of the server log. The log has no text of a request.
    fn log_tail(&self) -> String {
        let text = fs::read_to_string(&self.log).unwrap_or_default();
        let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
        match lines.len() {
            0 => "no output".into(),
            n => lines[n.saturating_sub(5)..].join(" | "),
        }
    }

    /// The physical memory that the server process has now, as `ps` reports it. It includes the pages of
    /// the model file that are in memory.
    pub fn server_memory_bytes(&self) -> Option<u64> {
        let pid = fs::read_to_string(self.dir.join("server.pid")).ok()?;
        let ps = Command::new("/bin/ps")
            .args(["-o", "rss=", "-p", pid.trim()])
            .output()
            .ok()?;
        let kib: u64 = String::from_utf8(ps.stdout).ok()?.trim().parse().ok()?;
        Some(kib * 1024)
    }

    /// Ends the server from another thread. A request that runs at that time fails. After it, the session
    /// can only drop.
    pub fn stopper(&self) -> impl FnOnce() + Send + 'static {
        let stdin = self.stdin.clone();
        move || drop(lock(&stdin).take())
    }

    /// Sends one request and waits for the whole reply. The text of the request goes to `curl` on its
    /// standard input, so it is not in the argument list of a process.
    fn post(&mut self, url: &str, body: &Value) -> Result<Value> {
        let mut curl = self
            .curl(self.request_timeout)
            .args(["--header", "Content-Type: application/json"])
            .args(["--data-binary", "@-"])
            .arg(url)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        if let Some(mut stdin) = curl.stdin.take() {
            stdin.write_all(&serde_json::to_vec(body)?)?;
        }
        let output = curl.wait_with_output()?;
        if !output.status.success() {
            let server = match self.child.try_wait()? {
                Some(status) => format!("the model program stopped ({status})"),
                None => "the model program runs".into(),
            };
            return Err(Error::Model(format!(
                "no answer from the model: {}; {server}: {}",
                String::from_utf8_lossy(&output.stderr).trim(),
                self.log_tail()
            )));
        }
        let reply: Value = serde_json::from_slice(&output.stdout).map_err(|e| {
            Error::Model(format!(
                "the model program gave a reply that is not JSON: {e}"
            ))
        })?;
        if let Some(message) = reply["error"]["message"].as_str() {
            return Err(Error::Model(format!(
                "the model program refused the request: {message}"
            )));
        }
        Ok(reply)
    }

    /// The embedding of each text, in the order of `texts`. For a session from `embedding_session`.
    pub fn embed(&mut self, texts: &[String]) -> Result<Vec<Vec<f32>>> {
        let reply = self.post(
            "http://localhost/v1/embeddings",
            &json!({ "input": texts, "encoding_format": "float" }),
        )?;
        let mut embeddings: Vec<Option<Vec<f32>>> = vec![None; texts.len()];
        for item in reply["data"].as_array().into_iter().flatten() {
            let place = item["index"]
                .as_u64()
                .and_then(|index| embeddings.get_mut(index as usize));
            if let Some(place) = place {
                *place = serde_json::from_value(item["embedding"].clone()).ok();
            }
        }
        embeddings
            .into_iter()
            .collect::<Option<Vec<_>>>()
            .ok_or_else(|| {
                Error::Model(format!(
                    "the model program did not give an embedding for each of the {} texts",
                    texts.len()
                ))
            })
    }

    /// Sends one request and waits for the whole answer.
    pub fn complete(&mut self, request: Completion<'_>) -> Result<Answer> {
        let body = json!({
            "messages": [
                { "role": "system", "content": request.system },
                { "role": "user", "content": request.user },
            ],
            "response_format": {
                "type": "json_schema",
                "json_schema": { "name": "answer", "strict": true, "schema": request.schema },
            },
            // Gemma writes its reasoning first by default. That used a whole answer of 800 tokens in the
            // measurement of unit 4.3.
            "chat_template_kwargs": { "enable_thinking": false },
            "temperature": 0,
            "seed": 0,
            "max_tokens": request.max_tokens,
        });
        let reply = self.post("http://localhost/v1/chat/completions", &body)?;
        let choice = &reply["choices"][0];
        let text = choice["message"]["content"].as_str().unwrap_or_default();
        match choice["finish_reason"].as_str() {
            Some("stop") => {}
            Some("length") => {
                return Err(Error::Model(format!(
                    "the answer of the model is longer than {} tokens",
                    request.max_tokens
                )))
            }
            other => {
                return Err(Error::Model(format!(
                    "the answer of the model has the finish reason {other:?}"
                )))
            }
        }
        let json = serde_json::from_str(text)
            .map_err(|e| Error::Model(format!("the answer of the model is not JSON: {e}")))?;
        let prompt_tokens = reply["usage"]["prompt_tokens"].as_u64().unwrap_or(0);
        Ok(Answer {
            text: text.into(),
            json,
            prompt_tokens,
            completion_tokens: reply["usage"]["completion_tokens"].as_u64().unwrap_or(0),
            read_tokens: reply["timings"]["prompt_n"]
                .as_u64()
                .unwrap_or(prompt_tokens),
        })
    }
}

impl Drop for LlmSession {
    fn drop(&mut self) {
        // The shell ends the server when its standard input closes.
        drop(lock(&self.stdin).take());
        let deadline = Instant::now() + Duration::from_secs(6);
        while matches!(self.child.try_wait(), Ok(None)) && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(20));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = fs::remove_dir_all(&self.dir);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_program_comes_from_the_variable_or_from_the_app_bundle() {
        let exe_dir = Path::new("/Applications/Bircher.app/Contents/MacOS");
        assert_eq!(
            LlmCommand::resolve(None, exe_dir).program,
            Path::new("/Applications/Bircher.app/Contents/MacOS/../Helpers/llama/llama-server")
        );
        assert_eq!(
            LlmCommand::resolve(Some("".into()), exe_dir).program,
            Path::new("/Applications/Bircher.app/Contents/MacOS/../Helpers/llama/llama-server")
        );
        let chosen = LlmCommand::resolve(Some("/opt/llama/llama-server".into()), exe_dir);
        assert_eq!(chosen.program, Path::new("/opt/llama/llama-server"));
        let script = LlmCommand::resolve(Some("/tmp/fake.mjs".into()), exe_dir);
        assert_eq!(
            (script.program, script.leading_args),
            (PathBuf::from("node"), vec![OsString::from("/tmp/fake.mjs")])
        );
    }

    #[test]
    fn a_program_with_another_signature_does_not_start() {
        let requirement = SidecarRequirement::parse_for_test(
            "identifier \"app.bircher.llama-server\" and anchor apple generic and certificate leaf[subject.OU] = \"AB12CD34EF\"",
        );
        let llm = Llm::new(LlmCommand::at("/bin/ls".into()).signed_as(Some(requirement)));
        let message = llm
            .session(Path::new("/tmp/no-model.gguf"))
            .err()
            .unwrap()
            .to_string();
        assert!(
            message.starts_with(
                "capture: the helper program `/bin/ls` does not have the signature of the app: "
            ),
            "{message}"
        );
    }
}
