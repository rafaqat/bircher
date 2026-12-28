//! The Unix socket that carries the messages of other programs to `mcp::answer`, and the bridge that a
//! client starts as `bircher --mcp` (docs/architecture.md, "Access for other programs"). A message is one
//! line of JSON, as on the standard streams of an MCP server.

use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crate::lock;
use crate::mcp;
use crate::meetings::Meetings;

/// The socket in a data folder. Its folder is for the user only, so that no other user of the Mac can reach
/// the socket: the data folder itself is open to them.
pub fn socket_path(data_dir: &Path) -> PathBuf {
    data_dir.join("programs").join("mcp.sock")
}

/// A longer message gets no answer, and the connection ends.
const MAX_LINE_BYTES: usize = 1 << 20;
/// More programs at one time get no connection.
const MAX_CLIENTS: usize = 8;
/// How often a thread looks if the user turned the access off.
const POLL: Duration = Duration::from_millis(200);
/// A program that does not read its answers loses the connection after this time.
const WRITE_WAIT: Duration = Duration::from_secs(10);

/// The socket of one data folder. It is there only while the access for other programs is on.
pub struct ProgramSocket {
    core: Weak<Meetings>,
    path: PathBuf,
    open: Mutex<Option<Open>>,
}

struct Open {
    closed: Arc<AtomicBool>,
    accepts: JoinHandle<()>,
}

impl ProgramSocket {
    /// The threads of the socket hold `core` only for the time of one message.
    pub fn new(core: Weak<Meetings>, path: PathBuf) -> ProgramSocket {
        ProgramSocket {
            core,
            path,
            open: Mutex::new(None),
        }
    }

    /// Makes the socket when `on`, and removes it when not. The connections of a socket that is removed
    /// end in less than a second.
    pub fn apply(&self, on: bool) -> io::Result<()> {
        let mut open = lock(&self.open);
        if on == open.is_some() {
            return Ok(());
        }
        if let Some(was) = open.take() {
            was.closed.store(true, Ordering::SeqCst);
            let _ = was.accepts.join();
            let _ = fs::remove_file(&self.path);
            return Ok(());
        }
        let listener = listen(&self.path)?;
        listener.set_nonblocking(true)?;
        let closed = Arc::new(AtomicBool::new(false));
        let (core, flag) = (self.core.clone(), closed.clone());
        let accepts = thread::Builder::new()
            .name("program-socket".into())
            .spawn(move || accept(listener, core, flag))?;
        *open = Some(Open { closed, accepts });
        Ok(())
    }
}

impl Drop for ProgramSocket {
    fn drop(&mut self) {
        let _ = self.apply(false);
    }
}

/// A socket that only the user can open, in a folder that only the user can open. The app has the lock of
/// the data folder, so a socket file that is there is from a run that ended without its cleanup.
fn listen(path: &Path) -> io::Result<UnixListener> {
    let folder = path
        .parent()
        .ok_or_else(|| io::Error::other("the socket has no folder"))?;
    match fs::DirBuilder::new().mode(0o700).create(folder) {
        Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(e),
        _ => {}
    }
    let there = fs::symlink_metadata(folder)?;
    if !there.file_type().is_dir() {
        return Err(io::Error::other(format!(
            "{} is not a folder",
            folder.display()
        )));
    }
    fs::set_permissions(folder, fs::Permissions::from_mode(0o700))?;
    match fs::symlink_metadata(path) {
        Ok(old) if old.file_type().is_socket() => fs::remove_file(path)?,
        Ok(_) => {
            return Err(io::Error::other(format!(
                "{} is not a socket",
                path.display()
            )))
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let listener = UnixListener::bind(path)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    Ok(listener)
}

fn accept(listener: UnixListener, core: Weak<Meetings>, closed: Arc<AtomicBool>) {
    let clients = Arc::new(AtomicUsize::new(0));
    while !closed.load(Ordering::SeqCst) {
        let stream = match listener.accept() {
            Ok((stream, _)) => stream,
            Err(e) => {
                if e.kind() != io::ErrorKind::WouldBlock {
                    log::warn!("the socket for other programs: {e}");
                }
                thread::sleep(POLL);
                continue;
            }
        };
        if clients.fetch_add(1, Ordering::SeqCst) >= MAX_CLIENTS {
            clients.fetch_sub(1, Ordering::SeqCst);
            log::warn!("more than {MAX_CLIENTS} programs at one time: a connection is refused");
            continue;
        }
        let (core, closed, clients) = (core.clone(), closed.clone(), clients.clone());
        let started = thread::Builder::new()
            .name("program-client".into())
            .spawn(move || {
                if let Err(e) = serve(&stream, &core, &closed) {
                    log::info!("a connection of another program ended: {e}");
                }
                clients.fetch_sub(1, Ordering::SeqCst);
            });
        if let Err(e) = started {
            log::warn!("no thread for a connection of another program: {e}");
        }
    }
}

/// Answers the messages of one program until it closes the connection, or the user turns the access off,
/// or the app ends.
fn serve(stream: &UnixStream, core: &Weak<Meetings>, closed: &AtomicBool) -> io::Result<()> {
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(POLL))?;
    stream.set_write_timeout(Some(WRITE_WAIT))?;
    let mut reader = BufReader::new(stream);
    let mut writer = stream;
    let mut line: Vec<u8> = vec![];
    while !closed.load(Ordering::SeqCst) {
        let room = (MAX_LINE_BYTES + 1 - line.len()) as u64;
        match reader.by_ref().take(room).read_until(b'\n', &mut line) {
            // The bytes that came before the wait are in `line`.
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock
                        | io::ErrorKind::TimedOut
                        | io::ErrorKind::Interrupted
                ) =>
            {
                continue
            }
            Err(e) => return Err(e),
            Ok(_) if line.last() == Some(&b'\n') => {}
            Ok(_) if line.len() > MAX_LINE_BYTES => {
                return Err(io::Error::other(format!(
                    "a message has more than {MAX_LINE_BYTES} bytes"
                )))
            }
            // The program closed the connection.
            Ok(_) => return Ok(()),
        }
        let message = String::from_utf8_lossy(&line);
        if !message.trim().is_empty() {
            let Some(core) = core.upgrade() else {
                return Ok(());
            };
            if let Some(mut reply) = mcp::answer(&core, message.trim()) {
                reply.push('\n');
                writer.write_all(reply.as_bytes())?;
                writer.flush()?;
            }
        }
        line.clear();
    }
    Ok(())
}

/// What `bircher --mcp` does: it carries the lines between the program that started it and the app. The
/// result is the exit code.
pub fn bridge(socket: &Path) -> i32 {
    let stream = match UnixStream::connect(socket) {
        Ok(stream) => stream,
        Err(e) => {
            eprintln!(
                "Bircher is not open, or the access for other programs is off in its settings ({}: {e}).",
                socket.display()
            );
            return 1;
        }
    };
    let to_app = match stream.try_clone() {
        Ok(to_app) => to_app,
        Err(e) => {
            eprintln!("Bircher: {e}");
            return 1;
        }
    };
    thread::spawn(move || {
        let mut to_app = to_app;
        let _ = io::copy(&mut io::stdin().lock(), &mut to_app);
        // The program closed its side: the app then closes the connection, and the copy below ends.
        let _ = to_app.shutdown(std::net::Shutdown::Write);
    });
    let mut from_app = &stream;
    let mut out = io::stdout().lock();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        match from_app.read(&mut buffer) {
            Ok(0) => return 0,
            Ok(n) => {
                if out
                    .write_all(&buffer[..n])
                    .and_then(|()| out.flush())
                    .is_err()
                {
                    return 0;
                }
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => {
                eprintln!("Bircher: {e}");
                return 1;
            }
        }
    }
}
