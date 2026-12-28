//! The interface for other programs (`mcp.rs`): the answers to the messages of a client, and what the three
//! tools give with the access on and off. The last tests use the socket and the bridge program.

use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use bircher_lib::capture::{CaptureCommand, CaptureConfig};
use bircher_lib::domain::*;
use bircher_lib::events::{CoreEvent, EventSink};
use bircher_lib::keys::MemoryKeys;
use bircher_lib::mcp::answer;
use bircher_lib::meetings::Meetings;
use bircher_lib::program_socket::{socket_path, ProgramSocket};
use serde_json::{json, Value};

struct NoEvents;

impl EventSink for NoEvents {
    fn emit(&self, _: CoreEvent) {}
}

struct App {
    meetings: Arc<Meetings>,
    dir: tempfile::TempDir,
}

impl App {
    fn data_dir(&self) -> PathBuf {
        self.dir.path().join("data")
    }

    /// The socket of this data folder, closed.
    fn socket(&self) -> (ProgramSocket, PathBuf) {
        let path = socket_path(&self.data_dir());
        let socket = ProgramSocket::new(Arc::downgrade(&self.meetings), path.clone());
        (socket, path)
    }
}

fn app() -> App {
    let dir = tempfile::tempdir().unwrap();
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let capture = CaptureCommand::at(repo.join("scripts/fake-capture.mjs"))
        .with_env("FAKE_CAPTURE_SPEED", "20");
    let meetings = Meetings::open(
        dir.path().join("data"),
        &MemoryKeys::default(),
        CaptureConfig::new(capture),
        Arc::new(NoEvents),
    )
    .unwrap();
    App {
        meetings: Arc::new(meetings),
        dir,
    }
}

fn set_access(meetings: &Meetings, on: bool) {
    let settings = Settings {
        auto_enhance: false,
        program_access: on,
        ..Settings::default()
    };
    meetings.set_settings(settings).unwrap();
}

/// Records the fixture meeting of the fake capture program.
fn record(meetings: &Meetings, title: &str) -> MeetingId {
    let meeting = meetings.create(title).unwrap();
    meetings.start_capture(&meeting.id, None).unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    while !meetings
        .detail(&meeting.id)
        .unwrap()
        .segments
        .iter()
        .any(|s| s.text.ends_with("on older Macs."))
    {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for the last utterance"
        );
        std::thread::sleep(Duration::from_millis(25));
    }
    meetings.stop_capture(&meeting.id).unwrap();
    meeting.id
}

/// The answer to a request, as JSON. The line of the answer has no line break.
fn ask(meetings: &Meetings, request: Value) -> Value {
    let line = answer(meetings, &request.to_string()).expect("an answer");
    assert!(!line.contains('\n'), "{line}");
    serde_json::from_str(&line).unwrap()
}

/// A call of a tool by a client that started with `initialize`: the text of the result, and `isError`.
fn call(meetings: &Meetings, name: &str, arguments: Value) -> (String, bool) {
    let request = json!({
        "jsonrpc": "2.0", "id": 7, "method": "tools/call",
        "params": { "name": name, "arguments": arguments },
    });
    let reply = ask(meetings, request);
    assert_eq!(reply["id"], 7, "{reply}");
    let result = &reply["result"];
    assert_eq!(result["content"].as_array().unwrap().len(), 1, "{reply}");
    assert_eq!(result["content"][0]["type"], "text", "{reply}");
    (
        result["content"][0]["text"].as_str().unwrap().to_string(),
        result["isError"].as_bool().unwrap(),
    )
}

/// The day of today from the `date` program: not from the code under test.
fn today(format: &str) -> String {
    let out = Command::new("date")
        .arg(format)
        .env("LC_ALL", "C")
        .output()
        .unwrap();
    String::from_utf8(out.stdout).unwrap().trim().to_string()
}

fn modern(mut params: Value) -> Value {
    params["_meta"] = json!({
        "io.modelcontextprotocol/protocolVersion": "2026-07-28",
        "io.modelcontextprotocol/clientCapabilities": {},
    });
    params
}

const OFF: &str =
    "The access for other programs is off. The user turns it on in the settings of Bircher.";
const NOT_OPEN: &str = "No meeting with this id is open to other programs.";

#[test]
fn a_client_that_starts_with_initialize_gets_its_version_and_the_three_tools() {
    let app = app();
    let reply = ask(
        &app.meetings,
        json!({
            "jsonrpc": "2.0", "id": 1, "method": "initialize",
            "params": {
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": { "name": "test", "version": "1" },
            },
        }),
    );
    assert_eq!(reply["jsonrpc"], "2.0");
    assert_eq!(reply["id"], 1);
    assert_eq!(reply["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(reply["result"]["capabilities"], json!({ "tools": {} }));
    assert_eq!(reply["result"]["serverInfo"]["name"], "bircher");
    assert!(reply["result"].get("resultType").is_none(), "{reply}");

    // A version that the server does not know gets the newest version of this kind.
    let reply = ask(
        &app.meetings,
        json!({ "jsonrpc": "2.0", "id": "a", "method": "initialize", "params": { "protocolVersion": "2030-01-01" } }),
    );
    assert_eq!(reply["id"], "a");
    assert_eq!(reply["result"]["protocolVersion"], "2025-11-25");

    let note = json!({ "jsonrpc": "2.0", "method": "notifications/initialized" });
    assert_eq!(answer(&app.meetings, &note.to_string()), None);

    let reply = ask(
        &app.meetings,
        json!({ "jsonrpc": "2.0", "id": 2, "method": "ping" }),
    );
    assert_eq!(reply, json!({ "jsonrpc": "2.0", "id": 2, "result": {} }));

    let reply = ask(
        &app.meetings,
        json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/list" }),
    );
    let tools = reply["result"]["tools"].as_array().unwrap();
    let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["list_meetings", "get_meeting", "search_meetings"]);
    for tool in tools {
        assert_eq!(tool["inputSchema"]["type"], "object", "{tool}");
        assert_eq!(tool["annotations"]["readOnlyHint"], true, "{tool}");
        assert!(!tool["description"].as_str().unwrap().is_empty(), "{tool}");
    }
    assert_eq!(tools[1]["inputSchema"]["required"], json!(["id"]));
    assert_eq!(tools[2]["inputSchema"]["required"], json!(["query"]));
    assert_eq!(reply["result"].as_object().unwrap().len(), 1, "{reply}");
}

#[test]
fn a_client_that_sends_its_version_with_each_request_gets_the_results_of_that_version() {
    let app = app();
    let reply = ask(
        &app.meetings,
        json!({ "jsonrpc": "2.0", "id": "discover-1", "method": "server/discover", "params": modern(json!({})) }),
    );
    assert_eq!(reply["id"], "discover-1");
    let result = &reply["result"];
    assert_eq!(result["resultType"], "complete");
    assert_eq!(result["supportedVersions"], json!(["2026-07-28"]));
    assert_eq!(result["capabilities"], json!({ "tools": {} }));
    assert_eq!(result["ttlMs"], 3_600_000);
    assert_eq!(result["cacheScope"], "private");
    assert_eq!(
        result["_meta"]["io.modelcontextprotocol/serverInfo"]["name"],
        "bircher"
    );

    let reply = ask(
        &app.meetings,
        json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": modern(json!({})) }),
    );
    assert_eq!(reply["result"]["resultType"], "complete");
    assert_eq!(reply["result"]["ttlMs"], 3_600_000);
    assert_eq!(reply["result"]["cacheScope"], "private");
    assert_eq!(reply["result"]["tools"].as_array().unwrap().len(), 3);

    let reply = ask(
        &app.meetings,
        json!({
            "jsonrpc": "2.0", "id": 3, "method": "tools/call",
            "params": modern(json!({ "name": "list_meetings", "arguments": {} })),
        }),
    );
    assert_eq!(
        reply["result"],
        json!({ "resultType": "complete", "content": [{ "type": "text", "text": OFF }], "isError": true })
    );

    // A version that the server does not have.
    let mut params = modern(json!({}));
    params["_meta"]["io.modelcontextprotocol/protocolVersion"] = json!("1900-01-01");
    let reply = ask(
        &app.meetings,
        json!({ "jsonrpc": "2.0", "id": 4, "method": "tools/list", "params": params }),
    );
    assert_eq!(
        reply,
        json!({
            "jsonrpc": "2.0", "id": 4,
            "error": {
                "code": -32022,
                "message": "Unsupported protocol version",
                "data": { "supported": ["2026-07-28"], "requested": "1900-01-01" },
            },
        })
    );

    // The version without the capabilities of the client.
    let params = json!({ "_meta": { "io.modelcontextprotocol/protocolVersion": "2026-07-28" } });
    let reply = ask(
        &app.meetings,
        json!({ "jsonrpc": "2.0", "id": 5, "method": "tools/list", "params": params }),
    );
    assert_eq!(reply["error"]["code"], -32602, "{reply}");

    // `server/discover` is not a method of the older versions.
    let reply = ask(
        &app.meetings,
        json!({ "jsonrpc": "2.0", "id": 6, "method": "server/discover" }),
    );
    assert_eq!(reply["error"]["code"], -32602, "{reply}");
}

#[test]
fn the_tools_read_only_the_meetings_that_the_user_opened() {
    let app = app();
    let meetings = &app.meetings;
    set_access(meetings, true);
    let day = today("+%Y-%m-%d");
    let open = record(meetings, "Launch plan");
    let closed = record(meetings, "Pay review");
    let note = BlockInput {
        block_id: BlockId("b1".into()),
        typed_at_ms: None,
        text: "Ask Priya about the beta".into(),
    };
    meetings
        .save_notes(&open, json!({ "type": "doc" }), vec![note])
        .unwrap();

    // No meeting is open yet.
    let (text, is_error) = call(meetings, "list_meetings", json!({}));
    assert!(
        text.starts_with("The user has opened no meeting to other programs."),
        "{text}"
    );
    assert!(!is_error);
    assert_eq!(
        call(meetings, "get_meeting", json!({ "id": open.0 })),
        (NOT_OPEN.into(), true)
    );
    assert_eq!(
        call(meetings, "search_meetings", json!({ "query": "beta" })),
        ("[]".into(), false)
    );

    meetings.set_program_access(&open, true).unwrap();
    let (text, is_error) = call(meetings, "list_meetings", json!({}));
    assert!(!is_error);
    assert_eq!(
        serde_json::from_str::<Value>(&text).unwrap(),
        json!([{ "id": open.0, "title": "Launch plan", "date": day, "state": "stopped" }])
    );

    let (text, is_error) = call(meetings, "get_meeting", json!({ "id": open.0 }));
    assert!(!is_error);
    let words = today("+%A %-d %B %Y");
    let expected = format!(
        "# Launch plan\n\n{words}. State: stopped.\n\n## Notes of the user\n\nAsk Priya about the beta\n\n## Transcript\n\n"
    );
    assert!(text.starts_with(&expected), "{text}");
    let spoken: Vec<&str> = text[expected.len()..].lines().collect();
    assert_eq!(
        &spoken[..3],
        [
            "[0:01] Them: Thanks for joining. Let's review the launch plan for the notes app.",
            "[0:06] You: Sure. I think we should ship the capture work first.",
            "[0:11] Them: Agreed. Priya suggested we move the beta to March fifteenth.",
        ]
    );
    assert!(spoken.last().unwrap().ends_with("on older Macs."), "{text}");

    // The closed meeting has the same words. A program gets the same answer for it as for no meeting.
    assert_eq!(
        call(meetings, "get_meeting", json!({ "id": closed.0 })),
        (NOT_OPEN.into(), true)
    );
    assert_eq!(
        call(meetings, "get_meeting", json!({ "id": "no-such-id" })),
        (NOT_OPEN.into(), true)
    );
    let (text, is_error) = call(meetings, "search_meetings", json!({ "query": "beta" }));
    assert!(!is_error);
    let hits: Value = serde_json::from_str(&text).unwrap();
    let hits = hits.as_array().unwrap();
    assert_eq!(hits.len(), 2, "{text}");
    for hit in hits {
        assert_eq!(hit["meetingId"], open.0, "{text}");
        assert_eq!(hit["meetingTitle"], "Launch plan");
        assert_eq!(hit["date"], day);
    }
    let spoken = hits
        .iter()
        .find(|hit| hit["in"] == "transcript")
        .expect("a transcript line");
    assert_eq!(spoken["speaker"], "Them");
    assert_eq!(spoken["time"], "0:11");
    assert_eq!(
        spoken["text"],
        "Agreed. Priya suggested we move the beta to March fifteenth."
    );
    let typed = hits
        .iter()
        .find(|hit| hit["in"] == "notes of the user")
        .expect("a note");
    assert_eq!(typed["text"], "Ask Priya about the beta");
    assert!(
        typed.get("speaker").is_none() && typed.get("time").is_none(),
        "{typed}"
    );

    // The user closes the meeting again.
    meetings.set_program_access(&open, false).unwrap();
    assert_eq!(
        call(meetings, "get_meeting", json!({ "id": open.0 })),
        (NOT_OPEN.into(), true)
    );
    assert_eq!(
        call(meetings, "search_meetings", json!({ "query": "beta" })),
        ("[]".into(), false)
    );
}

#[test]
fn with_the_access_off_each_tool_gives_an_error_that_the_model_of_the_client_can_read() {
    let app = app();
    let meetings = &app.meetings;
    let open = record(meetings, "Launch plan");
    meetings.set_program_access(&open, true).unwrap();
    // The access is off in a new data folder.
    assert!(!meetings.settings().unwrap().program_access);
    assert_eq!(
        call(meetings, "list_meetings", json!({})),
        (OFF.into(), true)
    );
    assert_eq!(
        call(meetings, "get_meeting", json!({ "id": open.0 })),
        (OFF.into(), true)
    );
    assert_eq!(
        call(meetings, "search_meetings", json!({ "query": "beta" })),
        (OFF.into(), true)
    );

    set_access(meetings, true);
    assert!(!call(meetings, "get_meeting", json!({ "id": open.0 })).1);
    set_access(meetings, false);
    assert_eq!(
        call(meetings, "get_meeting", json!({ "id": open.0 })),
        (OFF.into(), true)
    );
}

#[test]
fn a_message_that_is_not_a_good_request_gets_a_json_rpc_error_or_no_answer() {
    let app = app();
    let meetings = &app.meetings;
    let error = |line: &str| -> Value {
        let reply: Value =
            serde_json::from_str(&answer(meetings, line).expect("an answer")).unwrap();
        assert_eq!(reply["jsonrpc"], "2.0");
        json!([
            reply["id"],
            reply["error"]["code"],
            reply["error"]["message"]
        ])
    };
    assert_eq!(error("{not json"), json!([null, -32700, "Parse error"]));
    assert_eq!(
        error("[]"),
        json!([
            null,
            -32600,
            "Invalid request: a message is one JSON object"
        ])
    );
    assert_eq!(
        error(r#"{"jsonrpc":"2.0","id":9}"#),
        json!([9, -32600, "Invalid request: the message has no method"])
    );
    assert_eq!(
        error(r#"{"jsonrpc":"2.0","id":1,"method":"resources/list"}"#),
        json!([1, -32601, "Method not found: resources/list"])
    );
    assert_eq!(
        error(
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"delete_meeting"}}"#
        ),
        json!([2, -32602, "Unknown tool: delete_meeting"])
    );
    assert_eq!(
        error(
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"get_meeting","arguments":[]}}"#
        ),
        json!([
            3,
            -32602,
            "Invalid params for tools/call: 'arguments' must be an object"
        ])
    );
    assert_eq!(
        error(r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{}}"#),
        json!([
            4,
            -32602,
            "Invalid params for tools/call: 'name' must be a string"
        ])
    );
    // A response of the client, and a notification: no answer.
    assert_eq!(
        answer(meetings, r#"{"jsonrpc":"2.0","id":5,"result":{}}"#),
        None
    );
    assert_eq!(
        answer(
            meetings,
            r#"{"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":1}}"#
        ),
        None
    );
    // An argument that is not there is a fault of the tool, which the model of the client can read.
    set_access(meetings, true);
    assert_eq!(
        call(meetings, "get_meeting", json!({})),
        ("The argument 'id' must be a string.".into(), true)
    );
    assert_eq!(
        call(meetings, "search_meetings", json!({ "query": 5 })),
        ("The argument 'query' must be a string.".into(), true)
    );
}

// ---- The socket and the bridge.

fn mode(path: &Path) -> u32 {
    std::fs::symlink_metadata(path)
        .unwrap()
        .permissions()
        .mode()
        & 0o777
}

fn connect(path: &Path) -> UnixStream {
    let stream = UnixStream::connect(path).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    stream
}

fn send(mut stream: &UnixStream, text: &str) {
    stream.write_all(text.as_bytes()).unwrap();
}

/// The next line from the app, as JSON. `None` when the app closed the connection.
fn next(reader: &mut BufReader<&UnixStream>) -> Option<Value> {
    let mut line = String::new();
    match reader.read_line(&mut line).expect("an answer in 5 s") {
        0 => None,
        _ => Some(serde_json::from_str(&line).unwrap()),
    }
}

const PING: &str = r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#;

fn pong(id: i64) -> Option<Value> {
    Some(json!({ "jsonrpc": "2.0", "id": id, "result": {} }))
}

#[test]
fn the_socket_is_there_only_while_the_access_is_on_and_only_the_user_can_open_it() {
    let app = app();
    let (socket, path) = app.socket();
    assert!(!path.exists());
    socket.apply(true).unwrap();
    socket.apply(true).unwrap();
    assert_eq!(mode(&path), 0o600);
    assert_eq!(mode(path.parent().unwrap()), 0o700);

    let stream = connect(&path);
    let mut reader = BufReader::new(&stream);
    send(&stream, &format!("{PING}\n"));
    assert_eq!(next(&mut reader), pong(1));
    // A message that comes in two parts, with a wait that is longer than one look of the app at the socket.
    let (start, end) = PING.split_at(20);
    send(&stream, start);
    std::thread::sleep(Duration::from_millis(600));
    send(&stream, &format!("{end}\n"));
    assert_eq!(next(&mut reader), pong(1));
    // Two messages in one write, an empty line, and a notification between them.
    let second = PING.replace(r#""id":1"#, r#""id":2"#);
    let note = r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#;
    send(&stream, &format!("{PING}\n\n{note}\n{second}\n"));
    assert_eq!(next(&mut reader), pong(1));
    assert_eq!(next(&mut reader), pong(2));

    socket.apply(false).unwrap();
    assert!(!path.exists());
    assert_eq!(next(&mut reader), None, "the open connection ends");
    assert!(UnixStream::connect(&path).is_err());

    socket.apply(true).unwrap();
    let stream = connect(&path);
    send(&stream, &format!("{PING}\n"));
    assert_eq!(next(&mut BufReader::new(&stream)), pong(1));
    drop(socket);
    assert!(!path.exists(), "the socket goes away with its owner");
}

#[test]
fn a_socket_file_of_an_earlier_run_is_replaced_and_another_file_is_not() {
    let app = app();
    let (socket, path) = app.socket();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::set_permissions(
        path.parent().unwrap(),
        std::fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    drop(UnixListener::bind(&path).unwrap());
    // A program that another test starts at this moment has a copy of the listener until its own code
    // starts. The file is the one of an earlier run when no listener is left.
    let deadline = Instant::now() + Duration::from_secs(10);
    while UnixStream::connect(&path).is_ok() {
        assert!(Instant::now() < deadline, "the socket file has a listener");
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(path.exists());
    socket.apply(true).unwrap();
    assert_eq!(mode(path.parent().unwrap()), 0o700);
    let stream = connect(&path);
    send(&stream, &format!("{PING}\n"));
    assert_eq!(next(&mut BufReader::new(&stream)), pong(1));
    socket.apply(false).unwrap();

    std::fs::write(&path, "a file of the user").unwrap();
    let error = socket.apply(true).unwrap_err().to_string();
    assert!(error.ends_with("mcp.sock is not a socket"), "{error}");
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "a file of the user"
    );
}

#[test]
fn a_message_of_one_mebibyte_gets_an_answer_and_a_longer_one_ends_the_connection() {
    let app = app();
    let (socket, path) = app.socket();
    socket.apply(true).unwrap();
    let limit = 1 << 20;
    let around = r#"{"jsonrpc":"2.0","id":1,"method":"ping","params":{"pad":""}}"#;
    let message = around.replace(
        r#""pad":"""#,
        &format!(r#""pad":"{}""#, "a".repeat(limit - around.len())),
    );
    assert_eq!(message.len(), limit);

    let stream = connect(&path);
    send(&stream, &format!("{message}\n"));
    assert_eq!(next(&mut BufReader::new(&stream)), pong(1));

    let stream = connect(&path);
    send(&stream, &format!("{message}a"));
    assert_eq!(next(&mut BufReader::new(&stream)), None);
}

#[test]
fn a_ninth_program_gets_no_connection_until_one_of_the_eight_ends() {
    let app = app();
    let (socket, path) = app.socket();
    socket.apply(true).unwrap();
    let eight: Vec<UnixStream> = (0..8)
        .map(|_| {
            let stream = connect(&path);
            send(&stream, &format!("{PING}\n"));
            assert_eq!(next(&mut BufReader::new(&stream)), pong(1));
            stream
        })
        .collect();
    let ninth = connect(&path);
    let mut byte = [0u8; 1];
    assert_eq!(
        (&ninth).read(&mut byte).unwrap(),
        0,
        "the app closes the ninth connection"
    );

    drop(eight);
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let stream = connect(&path);
        let _ = (&stream).write_all(format!("{PING}\n").as_bytes());
        let mut line = String::new();
        if BufReader::new(&stream).read_line(&mut line).unwrap_or(0) > 0 {
            assert_eq!(serde_json::from_str::<Value>(&line).ok(), pong(1));
            break;
        }
        assert!(
            Instant::now() < deadline,
            "no connection after the eight ended"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Starts the real program as an MCP client does: `bircher --mcp`, with the data folder of the test.
fn bridge(app: &App) -> std::process::Child {
    Command::new(env!("CARGO_BIN_EXE_bircher"))
        .arg("--mcp")
        .env("BIRCHER_DATA_DIR", app.data_dir())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap()
}

fn exit_code(child: &mut std::process::Child) -> i32 {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            return status.code().expect("an exit code");
        }
        assert!(Instant::now() < deadline, "the bridge did not end");
        std::thread::sleep(Duration::from_millis(25));
    }
}

#[test]
fn the_bridge_program_carries_the_messages_of_a_client_and_ends_with_it() {
    let app = app();
    let (socket, _) = app.socket();

    // No socket: the app is closed, or the access is off.
    let mut closed = bridge(&app);
    assert_eq!(exit_code(&mut closed), 1);
    let mut said = String::new();
    closed
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut said)
        .unwrap();
    assert!(
        said.starts_with(
            "Bircher is not open, or the access for other programs is off in its settings ("
        ),
        "{said}"
    );

    set_access(&app.meetings, true);
    socket.apply(true).unwrap();
    let id = app.meetings.create("Launch plan").unwrap().id;
    app.meetings.set_program_access(&id, true).unwrap();
    let mut child = bridge(&app);
    let mut to_bridge = child.stdin.take().unwrap();
    let mut from_bridge = BufReader::new(child.stdout.take().unwrap());
    let mut exchange = |request: Value| -> Value {
        writeln!(to_bridge, "{request}").unwrap();
        to_bridge.flush().unwrap();
        let mut line = String::new();
        from_bridge.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    };
    let reply = exchange(json!({
        "jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": { "protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": { "name": "t", "version": "1" } },
    }));
    assert_eq!(reply["result"]["protocolVersion"], "2025-11-25");
    let reply = exchange(json!({
        "jsonrpc": "2.0", "id": 2, "method": "tools/call",
        "params": { "name": "list_meetings", "arguments": {} },
    }));
    let text = reply["result"]["content"][0]["text"].as_str().unwrap();
    let list: Value = serde_json::from_str(text).unwrap();
    assert_eq!(list[0]["id"], id.0);
    assert_eq!(list[0]["title"], "Launch plan");
    assert_eq!(list.as_array().unwrap().len(), 1);

    // The client closes its side: the bridge ends.
    drop(exchange);
    drop(to_bridge);
    assert_eq!(exit_code(&mut child), 0);
}
