//! On-demand root session daemon for Samsung Tizen TVs.
//!
//! The daemon runs as root on the TV. Host tools stage the library with the .NET host and start it over SDB. It binds only to `127.0.0.1:<port>` and
//! accepts connections through SDB `tcp:<port>` forwarding. Each request starts with the per-session 256-bit secret
//! and a four-byte operation name. The daemon serves `PING`, `EXEC`, `PULL` and `STOP`, exits at idle expiry and
//! removes its staging directory on exit.

use std::ffi::c_int;
use std::fmt;
use std::fs;
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::process::ExitStatusExt;
use std::path::Path;
use std::process::{Command, ExitStatus, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use tizenforge_root_core::process::{
    CAPTURE_DRAIN_TIMEOUT, Capture as ProcessCapture, drain, kill_group,
};
use tizenforge_root_core::session::{
    EXEC_CAP, KEY_BYTES, MAX_COMMAND_LEN, MAX_IDLE_SECONDS, MAX_PATH_LEN, MAX_PORT,
    MAX_TIMEOUT_SECONDS, MIN_IDLE_SECONDS, MIN_PORT, MIN_TIMEOUT_SECONDS, OP_EXEC, OP_PING,
    OP_PULL, OP_STOP, PULL_CAP, STOP_REPLY, exec_reply_header, ping_reply, pull_error_reply,
    pull_reply_header,
};

use tizenforge_root_core::bootstrap::staging::{ON_DEMAND_ROOT, STAGING_ROOT, valid_package_name};

const MAX_CONNECTIONS: usize = 16;

pub use tizenforge_root_core::host::{ABI, Host};

/// A session, socket, process or argument error.
#[derive(Debug)]
#[non_exhaustive]
pub enum Error {
    /// A file or socket operation failed.
    Io(io::Error),
    /// A command-line argument was invalid.
    InvalidArgument(String),
    /// A request or response had invalid data.
    InvalidData(String),
    /// A system operation failed.
    InvalidOperation(String),
}

/// A result with [`Error`] as the default error type.
pub type Result<T, E = Error> = std::result::Result<T, E>;

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io(error) => write!(f, "{error}"),
            Error::InvalidArgument(message)
            | Error::InvalidData(message)
            | Error::InvalidOperation(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Io(error) => Some(error),
            _ => None,
        }
    }
}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Error {
        Error::Io(error)
    }
}

impl Error {
    fn exception_message(&self) -> String {
        match self {
            Error::Io(error) => format!("IOException: {error}"),
            Error::InvalidArgument(message)
            | Error::InvalidData(message)
            | Error::InvalidOperation(message) => {
                format!("InvalidOperationException: {message}")
            }
        }
    }
}

/// # Safety
/// `host` must point to a valid [`Host`] whose pointers are valid until the call returns.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tizenforge_app_main(host: *const Host) -> c_int {
    if host.is_null() {
        eprintln!("root session received no host");
        return 1;
    }
    let host = unsafe { &*host };
    if host.abi != ABI {
        eprintln!("the loader has interface {}, the crate has {ABI}", host.abi);
        return 1;
    }
    let arguments = unsafe { tizenforge_root_core::host::arguments(host) };
    run_arguments(&arguments)
}

fn read_key_file(path: &Path) -> io::Result<Vec<u8>> {
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK)
        .open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.len() != KEY_BYTES as u64 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "session.key is not a regular key file",
        ));
    }
    let mut secret = Vec::with_capacity(KEY_BYTES);
    file.take((KEY_BYTES + 1) as u64).read_to_end(&mut secret)?;
    Ok(secret)
}

fn run_arguments(arguments: &[String]) -> i32 {
    if arguments.len() != 3 {
        eprintln!("usage: tizenforge-root-session DIRECTORY PORT IDLE_SECONDS");
        return 2;
    }
    let directory = &arguments[0];
    let Ok(port) = arguments[1].parse::<u16>() else {
        return 2;
    };
    if !(MIN_PORT..=MAX_PORT).contains(&port) {
        return 2;
    }
    let Ok(idle_seconds) = arguments[2].parse::<u64>() else {
        return 2;
    };
    if !(MIN_IDLE_SECONDS..=MAX_IDLE_SECONDS).contains(&idle_seconds) {
        return 2;
    }
    // SAFETY: geteuid has no preconditions and no memory effects.
    let uid = unsafe { libc::geteuid() };
    if uid != 0 {
        return 3;
    }
    let key_path = Path::new(directory).join("session.key");
    let mut secret = match read_key_file(&key_path) {
        Ok(bytes) => bytes,
        Err(error) => {
            eprintln!("IOException: {error}");
            cleanup(directory);
            return 3;
        }
    };
    if secret.len() != KEY_BYTES {
        cleanup(directory);
        return 2;
    }
    let _ = fs::remove_file(&key_path);
    let listener = match TcpListener::bind((Ipv4Addr::LOCALHOST, port)) {
        Ok(listener) => listener,
        Err(error) => {
            eprintln!("IOException: {error}");
            cleanup(directory);
            return 3;
        }
    };
    let result =
        start_nonblocking(&listener).and_then(|()| serve(&listener, &secret, uid, idle_seconds));
    for byte in &mut secret {
        // SAFETY: the byte is owned and valid, and the write is volatile to keep the clearing operation.
        unsafe { std::ptr::write_volatile(byte, 0) };
    }
    cleanup(directory);
    match result {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("{}", error.exception_message());
            3
        }
    }
}

fn start_nonblocking(listener: &TcpListener) -> Result<()> {
    listener.set_nonblocking(true)?;
    Ok(())
}

struct SessionState {
    expiry: Instant,
    stopping: bool,
    active: usize,
    connections: usize,
}

impl SessionState {
    fn try_begin_connection(&mut self) -> bool {
        if self.connections >= MAX_CONNECTIONS {
            return false;
        }
        self.connections += 1;
        true
    }
}

fn lock_state(state: &Mutex<SessionState>) -> std::sync::MutexGuard<'_, SessionState> {
    state.lock().unwrap_or_else(|error| error.into_inner())
}

struct ActiveGuard {
    state: Arc<Mutex<SessionState>>,
    idle_seconds: u64,
}

impl ActiveGuard {
    fn enter(state: &Arc<Mutex<SessionState>>, idle_seconds: u64) -> Option<ActiveGuard> {
        {
            let mut session = lock_state(state);
            if session.stopping {
                return None;
            }
            session.active += 1;
            session.expiry = Instant::now() + Duration::from_secs(idle_seconds);
        }
        Some(ActiveGuard {
            state: Arc::clone(state),
            idle_seconds,
        })
    }
}

impl Drop for ActiveGuard {
    fn drop(&mut self) {
        let mut session = lock_state(&self.state);
        session.active = session.active.saturating_sub(1);
        session.expiry = Instant::now() + Duration::from_secs(self.idle_seconds);
    }
}

struct ConnectionGuard {
    state: Arc<Mutex<SessionState>>,
}

impl Drop for ConnectionGuard {
    fn drop(&mut self) {
        let mut session = lock_state(&self.state);
        session.connections = session.connections.saturating_sub(1);
    }
}

fn serve(listener: &TcpListener, secret: &[u8], uid: u32, idle_seconds: u64) -> Result<()> {
    let state = Arc::new(Mutex::new(SessionState {
        expiry: Instant::now() + Duration::from_secs(idle_seconds),
        stopping: false,
        active: 0,
        connections: 0,
    }));
    let secret = Arc::new(secret.to_vec());
    loop {
        let stopping = {
            let mut session = lock_state(&state);
            if session.stopping {
                if session.active == 0 {
                    break;
                }
                true
            } else if session.active == 0 && Instant::now() >= session.expiry {
                session.stopping = true;
                true
            } else {
                false
            }
        };
        if stopping {
            thread::sleep(Duration::from_millis(10));
            continue;
        }
        let connections_full = {
            let session = lock_state(&state);
            session.connections >= MAX_CONNECTIONS
        };
        if connections_full {
            thread::sleep(Duration::from_millis(10));
            continue;
        }
        match listener.accept() {
            Ok((stream, _)) => {
                {
                    let mut session = lock_state(&state);
                    if session.stopping || !session.try_begin_connection() {
                        continue;
                    }
                }
                let client_state = Arc::clone(&state);
                let connection_guard = ConnectionGuard {
                    state: Arc::clone(&state),
                };
                let secret = Arc::clone(&secret);
                thread::spawn(move || {
                    let _connection_guard = connection_guard;
                    if let Err(error) =
                        handle_client(stream, secret.as_slice(), uid, idle_seconds, &client_state)
                    {
                        eprintln!("root session request failed: {}", error.exception_message());
                    }
                });
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(10));
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(Error::Io(error)),
        }
    }
    Ok(())
}

fn handle_client(
    mut stream: TcpStream,
    secret: &[u8],
    uid: u32,
    idle_seconds: u64,
    state: &Arc<Mutex<SessionState>>,
) -> Result<()> {
    let _ = stream.set_nodelay(true);
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    stream.set_write_timeout(Some(Duration::from_secs(60)))?;
    let mut received = [0u8; KEY_BYTES];
    if read_exact(&mut stream, &mut received).is_err() {
        return Ok(());
    }
    if !equal(&received, secret) {
        return Ok(());
    }
    let mut operation = [0u8; 4];
    if read_exact(&mut stream, &mut operation).is_err() {
        return Ok(());
    }
    let Some(_active) = ActiveGuard::enter(state, idle_seconds) else {
        return Ok(());
    };
    match operation {
        operation if operation == OP_PING => {
            let remaining = {
                let session = lock_state(state);
                session
                    .expiry
                    .saturating_duration_since(Instant::now())
                    .as_secs()
                    .min(u32::MAX as u64) as u32
            };
            let response = ping_reply(uid, remaining);
            stream.write_all(&response)?;
            stream.flush()?;
        }
        operation if operation == OP_STOP => {
            lock_state(state).stopping = true;
            stream.write_all(&STOP_REPLY)?;
            stream.flush()?;
        }
        operation if operation == OP_EXEC => {
            let timeout_seconds = read_u32(&mut stream)?;
            let command_length = read_u32(&mut stream)?;
            if !(MIN_TIMEOUT_SECONDS..=MAX_TIMEOUT_SECONDS).contains(&timeout_seconds)
                || command_length == 0
                || command_length as usize > MAX_COMMAND_LEN
            {
                return Ok(());
            }
            let mut command_bytes = vec![0u8; command_length as usize];
            read_exact(&mut stream, &mut command_bytes)?;
            let command = String::from_utf8_lossy(&command_bytes);
            let write_timeout = (u64::from(timeout_seconds) + 15) * 1000;
            stream.set_write_timeout(Some(Duration::from_millis(write_timeout)))?;
            let result = run_command(&command, timeout_seconds)?;
            let header = exec_reply_header(
                result.code,
                result.stdout.len() as u32,
                result.stderr.len() as u32,
                result.flags,
                uid,
            )
            .map_err(|error| Error::InvalidOperation(error.to_string()))?;
            let mut response =
                Vec::with_capacity(header.len() + result.stdout.len() + result.stderr.len());
            response.extend_from_slice(&header);
            response.extend_from_slice(&result.stdout);
            response.extend_from_slice(&result.stderr);
            stream.write_all(&response)?;
            stream.flush()?;
        }
        operation if operation == OP_PULL => {
            handle_pull(&mut stream)?;
        }
        _ => {}
    }
    Ok(())
}

fn equal(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut difference = 0u8;
    for (left, right) in left.iter().zip(right) {
        difference |= left ^ right;
    }
    difference == 0
}

fn read_exact(stream: &mut TcpStream, buffer: &mut [u8]) -> io::Result<()> {
    let mut position = 0;
    while position < buffer.len() {
        match stream.read(&mut buffer[position..]) {
            Ok(0) => {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "session client disconnected",
                ));
            }
            Ok(count) => position += count,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

fn read_u32(stream: &mut TcpStream) -> io::Result<u32> {
    let mut buffer = [0u8; 4];
    read_exact(stream, &mut buffer)?;
    Ok(u32::from_le_bytes(buffer))
}

struct CommandResult {
    code: i32,
    flags: u32,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

fn setsid() -> &'static str {
    if Path::new("/usr/bin/setsid").exists() {
        "/usr/bin/setsid"
    } else {
        "setsid"
    }
}

fn shell() -> &'static str {
    if Path::new("/bin/sh").exists() {
        "/bin/sh"
    } else {
        "sh"
    }
}

fn run_command(command: &str, timeout_seconds: u32) -> Result<CommandResult> {
    let mut child = Command::new(setsid())
        .arg(shell())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| Error::InvalidOperation("stdout was not piped".into()))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| Error::InvalidOperation("stderr was not piped".into()))?;
    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| Error::InvalidOperation("stdin was not piped".into()))?;
    let stdout_capture = ProcessCapture::start(stdout, EXEC_CAP);
    let stderr_capture = ProcessCapture::start(stderr, EXEC_CAP);
    let input = format!("{command}\n");
    let _input_thread = thread::spawn(move || {
        let _ = stdin.write_all(input.as_bytes());
        let _ = stdin.flush();
    });

    let process_id = child.id();
    let deadline = Instant::now() + Duration::from_secs(u64::from(timeout_seconds));
    let mut flags = 0u32;
    let mut timed_out = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if Instant::now() >= deadline => {
                timed_out = true;
                flags |= 1;
                kill_group(process_id);
                let _ = child.kill();
                let wait_deadline = Instant::now() + Duration::from_secs(3);
                let waited = loop {
                    match child.try_wait() {
                        Ok(Some(status)) => break Some(status),
                        Ok(None) if Instant::now() >= wait_deadline => break None,
                        Ok(None) => thread::sleep(Duration::from_millis(5)),
                        Err(_) => break None,
                    }
                };
                break waited;
            }
            Ok(None) => thread::sleep(Duration::from_millis(5)),
            Err(error) => {
                kill_group(process_id);
                let _ = child.kill();
                let _ = child.wait();
                return Err(Error::Io(error));
            }
        }
    };
    let drained = drain(&[&stdout_capture, &stderr_capture], CAPTURE_DRAIN_TIMEOUT);
    if !drained {
        flags |= 8;
        if status.is_none() {
            kill_group(process_id);
        }
    }
    let stdout = stdout_capture.snapshot();
    let stderr = stderr_capture.snapshot();
    if stdout.truncated {
        flags |= 2;
    }
    if stderr.truncated {
        flags |= 4;
    }
    let code = if timed_out {
        124
    } else {
        status.map(status_code).unwrap_or(125)
    };
    Ok(CommandResult {
        code,
        flags,
        stdout: stdout.data,
        stderr: stderr.data,
    })
}

fn status_code(status: ExitStatus) -> i32 {
    status
        .code()
        .unwrap_or_else(|| 128 + status.signal().unwrap_or(0))
}

fn handle_pull(stream: &mut TcpStream) -> Result<()> {
    let path_length = match read_u32(stream) {
        Ok(length) => length,
        Err(_) => return Ok(()),
    };
    if path_length == 0 || path_length as usize > MAX_PATH_LEN {
        write_pull_error(stream, "Invalid path length")?;
        return Ok(());
    }
    let mut path_bytes = vec![0u8; path_length as usize];
    if read_exact(stream, &mut path_bytes).is_err() {
        return Ok(());
    }
    let path = String::from_utf8_lossy(&path_bytes).into_owned();
    if path.contains('\0') || !path.starts_with('/') {
        write_pull_error(stream, "Absolute NUL-free path required")?;
        return Ok(());
    }
    // O_NONBLOCK stops a FIFO from blocking the open; the regular-file check below rejects it.
    let file = match fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC)
        .open(&path)
    {
        Ok(file) => file,
        Err(error) => {
            write_pull_error(stream, &format!("IOException: {error}"))?;
            return Ok(());
        }
    };
    let metadata = match file.metadata() {
        Ok(metadata) if metadata.is_file() => metadata,
        Ok(_) => {
            write_pull_error(stream, "IOException: path is not a regular file")?;
            return Ok(());
        }
        Err(error) => {
            write_pull_error(stream, &format!("IOException: {error}"))?;
            return Ok(());
        }
    };
    let total = metadata.len();
    if total > PULL_CAP {
        write_pull_error(stream, "File exceeds 32 MiB limit")?;
        return Ok(());
    }
    let mut data = Vec::new();
    let mut limited = file.take(PULL_CAP + 1);
    if let Err(error) = limited.read_to_end(&mut data) {
        write_pull_error(stream, &format!("IOException: {error}"))?;
        return Ok(());
    }
    if data.len() as u64 > PULL_CAP {
        write_pull_error(stream, "File exceeds 32 MiB limit")?;
        return Ok(());
    }
    let header = pull_reply_header(data.len() as u32)
        .map_err(|error| Error::InvalidOperation(error.to_string()))?;
    stream.write_all(&header)?;
    stream.write_all(&data)?;
    stream.flush()?;
    Ok(())
}

fn write_pull_error(stream: &mut TcpStream, message: &str) -> Result<()> {
    stream.write_all(&pull_error_reply(message))?;
    stream.flush()?;
    Ok(())
}

fn cleanup(directory: &str) {
    let prefix = format!("{STAGING_ROOT}/");
    let Some(name) = directory.strip_prefix(&prefix) else {
        return;
    };
    if !valid_package_name(name) {
        return;
    }
    let _ = fs::remove_dir_all(directory);
    for suffix in [".tar.gz", ".tar.gz.signature"] {
        let _ = fs::remove_file(format!("{ON_DEMAND_ROOT}/{name}{suffix}"));
    }
    if let Some(suffix) =
        name.strip_prefix(tizenforge_root_core::bootstrap::staging::PACKAGE_PREFIX)
    {
        let link = format!("/tmp/tf-{suffix}");
        if fs::read_link(&link)
            .map(|target| target.ends_with(name))
            .unwrap_or(false)
        {
            let _ = fs::remove_file(link);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tizenforge_root_core::process::Captured;
    use tizenforge_root_core::session::{EXEC_REPLY, PING_REPLY, PULL_ERROR, PULL_REPLY};

    fn read_exact_from_client(stream: &mut TcpStream, buffer: &mut [u8]) {
        let mut position = 0;
        while position < buffer.len() {
            let count = stream.read(&mut buffer[position..]).unwrap();
            assert!(count > 0);
            position += count;
        }
    }

    #[test]
    fn session_directories_need_the_archive_root_prefix_and_sixteen_hex_digits() {
        assert!(valid_package_name("archive-root-0123456789abcdef"));
        assert!(!valid_package_name("archive-root-0123456789ABCDEF"));
        assert!(!valid_package_name("archive-root-0123"));
        assert!(!valid_package_name("other-0123456789abcdef"));
        assert!(!valid_package_name("archive-root-0123456789abcdef/.."));
    }

    #[test]
    fn stopping_rejects_new_active_requests() {
        let state = Arc::new(Mutex::new(SessionState {
            expiry: Instant::now() + Duration::from_secs(30),
            stopping: true,
            active: 0,
            connections: 0,
        }));
        assert!(ActiveGuard::enter(&state, 30).is_none());
        assert_eq!(lock_state(&state).active, 0);
        lock_state(&state).stopping = false;
        let guard = ActiveGuard::enter(&state, 30);
        assert!(guard.is_some());
        assert_eq!(lock_state(&state).active, 1);
        drop(guard);
        assert_eq!(lock_state(&state).active, 0);
    }

    #[test]
    fn connection_limit_is_sixteen_and_releases_slots() {
        let state = Arc::new(Mutex::new(SessionState {
            expiry: Instant::now() + Duration::from_secs(30),
            stopping: false,
            active: 0,
            connections: 0,
        }));
        for _ in 0..MAX_CONNECTIONS {
            assert!(lock_state(&state).try_begin_connection());
        }
        assert_eq!(lock_state(&state).connections, MAX_CONNECTIONS);
        assert!(!lock_state(&state).try_begin_connection());
        drop(ConnectionGuard {
            state: Arc::clone(&state),
        });
        assert_eq!(lock_state(&state).connections, MAX_CONNECTIONS - 1);
        assert!(lock_state(&state).try_begin_connection());
    }

    #[test]
    fn exec_capture_stops_at_one_mebibyte_and_reports_truncation() {
        let data = vec![b'a'; EXEC_CAP + 10];
        let mut captured = Captured::default();
        captured.append(&data, EXEC_CAP);
        assert_eq!(captured.data.len(), EXEC_CAP);
        assert!(captured.truncated);
    }

    #[test]
    fn the_session_serves_ping_exec_pull_and_stop() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();
        let secret = [7u8; 32];
        let server = thread::spawn(move || serve(&listener, &secret, 0, 30));
        let connect = || {
            let client = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
            client
                .set_read_timeout(Some(Duration::from_secs(60)))
                .unwrap();
            client
        };

        let mut client = connect();
        client.write_all(&secret).unwrap();
        client.write_all(&OP_PING).unwrap();
        let mut pong = [0u8; 12];
        read_exact_from_client(&mut client, &mut pong);
        assert_eq!(&pong[..4], &PING_REPLY);
        assert_eq!(u32::from_le_bytes(pong[4..8].try_into().unwrap()), 0);
        assert!(u32::from_le_bytes(pong[8..12].try_into().unwrap()) <= 30);

        let mut client = connect();
        client.write_all(&secret).unwrap();
        client.write_all(&OP_EXEC).unwrap();
        client.write_all(&60u32.to_le_bytes()).unwrap();
        client.write_all(&(9u32).to_le_bytes()).unwrap();
        client.write_all(b"printf hi").unwrap();
        let mut header = [0u8; 24];
        read_exact_from_client(&mut client, &mut header);
        assert_eq!(&header[..4], &EXEC_REPLY);
        assert_eq!(i32::from_le_bytes(header[4..8].try_into().unwrap()), 0);
        let out_len = u32::from_le_bytes(header[8..12].try_into().unwrap()) as usize;
        let err_len = u32::from_le_bytes(header[12..16].try_into().unwrap()) as usize;
        let flags = u32::from_le_bytes(header[16..20].try_into().unwrap());
        let uid = u32::from_le_bytes(header[20..24].try_into().unwrap());
        assert_eq!(flags, 0);
        assert_eq!(uid, 0);
        let mut output = vec![0u8; out_len + err_len];
        read_exact_from_client(&mut client, &mut output);
        assert_eq!(&output[..out_len], b"hi");
        assert!(err_len == 0);

        let path = std::env::temp_dir().join(format!(
            "tizenforge-root-session-test-{}",
            std::process::id()
        ));
        fs::write(&path, b"pull data").unwrap();
        let path_bytes = path.to_string_lossy().into_owned();
        let mut client = connect();
        client.write_all(&secret).unwrap();
        client.write_all(&OP_PULL).unwrap();
        client
            .write_all(&(path_bytes.len() as u32).to_le_bytes())
            .unwrap();
        client.write_all(path_bytes.as_bytes()).unwrap();
        let mut pull_header = [0u8; 8];
        read_exact_from_client(&mut client, &mut pull_header);
        assert_eq!(&pull_header[..4], &PULL_REPLY);
        let size = u32::from_le_bytes(pull_header[4..8].try_into().unwrap()) as usize;
        let mut pulled = vec![0u8; size];
        read_exact_from_client(&mut client, &mut pulled);
        assert_eq!(pulled, b"pull data");

        let link = std::env::temp_dir().join(format!(
            "tizenforge-root-session-test-link-{}",
            std::process::id()
        ));
        let _ = fs::remove_file(&link);
        std::os::unix::fs::symlink(&path, &link).unwrap();
        let link_bytes = link.to_string_lossy().into_owned();
        let mut client = connect();
        client.write_all(&secret).unwrap();
        client.write_all(&OP_PULL).unwrap();
        client
            .write_all(&(link_bytes.len() as u32).to_le_bytes())
            .unwrap();
        client.write_all(link_bytes.as_bytes()).unwrap();
        read_exact_from_client(&mut client, &mut pull_header);
        assert_eq!(&pull_header[..4], &PULL_REPLY);
        let size = u32::from_le_bytes(pull_header[4..8].try_into().unwrap()) as usize;
        let mut pulled = vec![0u8; size];
        read_exact_from_client(&mut client, &mut pulled);
        assert_eq!(pulled, b"pull data");
        let _ = fs::remove_file(&link);

        let missing = std::env::temp_dir().join(format!(
            "tizenforge-root-session-missing-{}",
            std::process::id()
        ));
        let _ = fs::remove_file(&missing);
        let missing_bytes = missing.to_string_lossy().into_owned();
        let mut client = connect();
        client.write_all(&secret).unwrap();
        client.write_all(&OP_PULL).unwrap();
        client
            .write_all(&(missing_bytes.len() as u32).to_le_bytes())
            .unwrap();
        client.write_all(missing_bytes.as_bytes()).unwrap();
        read_exact_from_client(&mut client, &mut pull_header);
        assert_eq!(&pull_header[..4], &PULL_ERROR);
        let size = u32::from_le_bytes(pull_header[4..8].try_into().unwrap()) as usize;
        let mut message = vec![0u8; size];
        read_exact_from_client(&mut client, &mut message);
        assert!(String::from_utf8_lossy(&message).starts_with("IOException:"));

        let fifo = std::env::temp_dir().join(format!(
            "tizenforge-root-session-fifo-{}",
            std::process::id()
        ));
        let _ = fs::remove_file(&fifo);
        let fifo_c = std::ffi::CString::new(fifo.to_string_lossy().as_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(fifo_c.as_ptr(), 0o600) }, 0);
        let fifo_bytes = fifo.to_string_lossy().into_owned();
        let mut client = connect();
        client.write_all(&secret).unwrap();
        client.write_all(&OP_PULL).unwrap();
        client
            .write_all(&(fifo_bytes.len() as u32).to_le_bytes())
            .unwrap();
        client.write_all(fifo_bytes.as_bytes()).unwrap();
        read_exact_from_client(&mut client, &mut pull_header);
        assert_eq!(&pull_header[..4], &PULL_ERROR);
        let size = u32::from_le_bytes(pull_header[4..8].try_into().unwrap()) as usize;
        let mut message = vec![0u8; size];
        read_exact_from_client(&mut client, &mut message);
        assert!(String::from_utf8_lossy(&message).contains("not a regular file"));
        let _ = fs::remove_file(&fifo);

        let _ = fs::remove_file(&path);

        let mut client = connect();
        client.write_all(&secret).unwrap();
        client.write_all(&OP_STOP).unwrap();
        let mut bye = [0u8; 4];
        read_exact_from_client(&mut client, &mut bye);
        assert_eq!(&bye, &STOP_REPLY);
        server.join().unwrap().unwrap();
    }

    #[test]
    fn a_long_command_does_not_block_ping() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();
        let secret = [9u8; 32];
        let server = thread::spawn(move || serve(&listener, &secret, 0, 30));
        let connect = || {
            let client = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
            client
                .set_read_timeout(Some(Duration::from_secs(60)))
                .unwrap();
            client
        };

        let mut exec = connect();
        exec.write_all(&secret).unwrap();
        exec.write_all(&OP_EXEC).unwrap();
        exec.write_all(&10u32.to_le_bytes()).unwrap();
        exec.write_all(&(8u32).to_le_bytes()).unwrap();
        exec.write_all(b"sleep 10").unwrap();
        thread::sleep(Duration::from_millis(100));

        let started = Instant::now();
        let mut ping = connect();
        ping.write_all(&secret).unwrap();
        ping.write_all(&OP_PING).unwrap();
        let mut pong = [0u8; 12];
        read_exact_from_client(&mut ping, &mut pong);
        assert_eq!(&pong[..4], &PING_REPLY);
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "ping took {:?}",
            started.elapsed()
        );

        let mut header = [0u8; 24];
        read_exact_from_client(&mut exec, &mut header);
        assert_eq!(&header[..4], &EXEC_REPLY);

        let mut stop = connect();
        stop.write_all(&secret).unwrap();
        stop.write_all(&OP_STOP).unwrap();
        let mut bye = [0u8; 4];
        read_exact_from_client(&mut stop, &mut bye);
        assert_eq!(&bye, &STOP_REPLY);
        server.join().unwrap().unwrap();
    }
}
