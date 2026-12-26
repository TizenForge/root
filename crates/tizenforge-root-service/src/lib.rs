//! The persistent TizenForge root service.
//!
//! The boot hook starts this library as root through the loader host. It binds a Unix
//! socket, checks the peer credentials and Smack label, and serves TFR1 `PING` and
//! streamed `EXEC` requests.

use std::ffi::c_int;
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tizenforge_root_core::host::{ABI, Host};
use tizenforge_root_core::process::{CAPTURE_DRAIN_TIMEOUT, kill_group};
use tizenforge_root_core::service::{
    self, FLAG_DRAIN_TIMEOUT, FLAG_TIMED_OUT, MAX_COMMAND_LEN, OP_EXEC, OP_PING, ServiceStatus,
    error_reply, exit_frame, ping_reply, stderr_frame, stdout_frame, timeout_duration,
    validate_timeout,
};
use tizenforge_root_reconcile::{
    Options as ReconcileOptions, ReconcileReport, ReconcileRequest, reconcile_and_mark,
    report_text, scan_interval, socket_path as reconcile_socket_path, status_text,
};

const MAX_CONNECTIONS: usize = 16;
const READ_TIMEOUT: Duration = Duration::from_secs(10);
const WRITE_TIMEOUT: Duration = Duration::from_secs(30);
const STREAM_CHUNK: usize = 32 * 1024;
const STREAM_QUEUE: usize = 32;

/// The entry of the root service library.
///
/// # Safety
/// `host` must point to a valid [`Host`] whose pointers stay valid until the call returns.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tizenforge_app_main(host: *const Host) -> c_int {
    if host.is_null() {
        eprintln!("root service received no host");
        return 1;
    }
    // SAFETY: the host loader passes a valid pointer for the lifetime of the call.
    let host = unsafe { &*host };
    if host.abi != ABI {
        eprintln!("the loader has interface {}, the crate has {ABI}", host.abi);
        return 1;
    }
    let arguments = unsafe { tizenforge_root_core::host::arguments(host) };
    let socket = arguments
        .first()
        .cloned()
        .unwrap_or_else(|| service::DEFAULT_SOCKET.to_string());
    match run(&socket) {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("root service: {error}");
            1
        }
    }
}

fn run(socket: &str) -> io::Result<()> {
    // SAFETY: geteuid has no preconditions.
    if unsafe { libc::geteuid() } != 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "the root service must run as root",
        ));
    }
    let path = std::path::Path::new(socket);
    if let Ok(mut stream) = UnixStream::connect(path) {
        let _ = stream.write_all(&service::ping_request());
        return Ok(());
    }
    let _ = fs::remove_file(path);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let listener = UnixListener::bind(path)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o666))?;
    // SAFETY: geteuid has no preconditions.
    let uid = unsafe { libc::geteuid() };
    let status_path = service::status_path();
    let started = now_seconds();
    let start_instant = Instant::now();
    let pid = std::process::id();
    let mut reported = false;
    let status = ServiceStatus {
        version: service::STATUS_VERSION,
        uid,
        pid,
        started,
        heartbeat: started,
    };
    if let Err(error) = write_status(&status_path, &status) {
        eprintln!("root service: cannot write the status file: {error}");
        reported = true;
    }
    let heartbeat_path = status_path.clone();
    thread::spawn(move || {
        loop {
            thread::sleep(Duration::from_secs(service::STATUS_HEARTBEAT_SECONDS));
            // The TV clock can change after a start, at boot in particular. Subtract the monotonic uptime
            // from the current clock, so a clock sync corrects `started` on the next heartbeat.
            let heartbeat = now_seconds();
            let status = ServiceStatus {
                version: service::STATUS_VERSION,
                uid,
                pid,
                started: heartbeat.saturating_sub(start_instant.elapsed().as_secs()),
                heartbeat,
            };
            if let Err(error) = write_status(&heartbeat_path, &status) {
                if !reported {
                    eprintln!("root service: cannot write the status file: {error}");
                    reported = true;
                }
            } else {
                reported = false;
            }
        }
    });
    start_reconcile_threads();
    let active = Arc::new(AtomicUsize::new(0));
    for stream in listener.incoming() {
        match stream {
            Ok(stream) => {
                if active.load(Ordering::Relaxed) >= MAX_CONNECTIONS {
                    let _ = write_stream(&stream, &error_reply("too many connections"));
                    continue;
                }
                active.fetch_add(1, Ordering::Relaxed);
                let active = Arc::clone(&active);
                thread::spawn(move || {
                    let _ = handle(stream);
                    active.fetch_sub(1, Ordering::Relaxed);
                });
            }
            Err(error) => {
                if error.kind() != io::ErrorKind::Interrupted {
                    thread::sleep(Duration::from_millis(100));
                }
            }
        }
    }
    Ok(())
}

struct ReconcileState {
    options: ReconcileOptions,
    lock: Mutex<()>,
}

impl ReconcileState {
    fn new() -> ReconcileState {
        ReconcileState {
            options: ReconcileOptions::default(),
            lock: Mutex::new(()),
        }
    }

    fn run(&self) -> ReconcileReport {
        let _guard = self
            .lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        reconcile_and_mark(&self.options)
    }

    fn unmount_package(&self, package_id: &str) -> ReconcileReport {
        let _guard = self
            .lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        tizenforge_root_reconcile::unmount_package(&self.options, package_id)
    }

    fn status(&self) -> String {
        status_text(&self.options.done_path)
    }
}

fn log_reconcile(what: &str, report: &ReconcileReport) {
    if report.ok() {
        eprintln!(
            "root service: {what} reconcile: {} marked, {} mounted, {} unmounted, {} unchanged",
            report.marked, report.mounted, report.unmounted, report.unchanged
        );
    } else {
        eprintln!(
            "root service: {what} reconcile: {} marked, {} mounted, {} unmounted, {} errors",
            report.marked,
            report.mounted,
            report.unmounted,
            report.errors.len()
        );
        for error in &report.errors {
            eprintln!("root service: reconcile: {error}");
        }
    }
}

fn start_reconcile_threads() {
    let state = Arc::new(ReconcileState::new());
    {
        let state = Arc::clone(&state);
        thread::spawn(move || {
            let report = state.run();
            log_reconcile("boot", &report);
        });
    }
    {
        let state = Arc::clone(&state);
        let socket = reconcile_socket_path();
        thread::spawn(move || serve_reconcile(&socket, state));
    }
    if let Some(interval) = scan_interval() {
        thread::spawn(move || {
            loop {
                thread::sleep(interval);
                let report = state.run();
                if !report.ok() || report.mounted > 0 || report.unmounted > 0 {
                    log_reconcile("periodic", &report);
                }
            }
        });
    }
}

fn serve_reconcile(socket: &Path, state: Arc<ReconcileState>) -> io::Result<()> {
    let _ = fs::remove_file(socket);
    if let Some(parent) = socket.parent() {
        fs::create_dir_all(parent)?;
    }
    let listener = UnixListener::bind(socket)?;
    fs::set_permissions(socket, fs::Permissions::from_mode(0o666))?;
    for stream in listener.incoming() {
        match stream {
            Ok(stream) => {
                let state = Arc::clone(&state);
                thread::spawn(move || {
                    let _ = handle_reconcile(stream, &state);
                });
            }
            Err(error) => {
                if error.kind() != io::ErrorKind::Interrupted {
                    thread::sleep(Duration::from_millis(100));
                }
            }
        }
    }
    Ok(())
}

fn handle_reconcile(mut stream: UnixStream, state: &ReconcileState) -> io::Result<()> {
    stream.set_read_timeout(Some(READ_TIMEOUT))?;
    stream.set_write_timeout(Some(WRITE_TIMEOUT))?;
    let peer = peer(stream.as_raw_fd());
    if let Err(message) = authorize(&peer) {
        return stream.write_all(format!("error {message}\n").as_bytes());
    }
    let mut buffer = [0u8; 512];
    let mut used = 0;
    loop {
        if used == buffer.len() {
            break;
        }
        let count = stream.read(&mut buffer[used..])?;
        if count == 0 {
            break;
        }
        used += count;
        if buffer[..used].contains(&b'\n') {
            break;
        }
    }
    let line = String::from_utf8_lossy(&buffer[..used]);
    let reply = match ReconcileRequest::parse(&line) {
        Some(ReconcileRequest::Run) => {
            let report = state.run();
            log_reconcile("request", &report);
            report_text(&report)
        }
        Some(ReconcileRequest::Status) => state.status(),
        Some(ReconcileRequest::Unmount(package_id)) => {
            let report = state.unmount_package(&package_id);
            log_reconcile("unmount", &report);
            report_text(&report)
        }
        None => "error unknown request\n".into(),
    };
    stream.write_all(reply.as_bytes())
}

fn now_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

fn write_status(path: &Path, status: &ServiceStatus) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("status");
    let pending = path.with_file_name(format!(".{name}.{}.tmp", std::process::id()));
    let _ = fs::remove_file(&pending);
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o644)
        .open(&pending)?;
    file.write_all(status.encode().as_bytes())?;
    file.sync_all()?;
    fs::set_permissions(&pending, fs::Permissions::from_mode(0o644))?;
    fs::rename(&pending, path)
}

fn handle(mut stream: UnixStream) -> io::Result<()> {
    stream.set_read_timeout(Some(READ_TIMEOUT))?;
    stream.set_write_timeout(Some(WRITE_TIMEOUT))?;
    let peer = peer(stream.as_raw_fd());
    if let Err(message) = authorize(&peer) {
        let _ = write_stream(&stream, &error_reply(&message));
        return Ok(());
    }
    let mut operation = [0u8; 4];
    match stream.read_exact(&mut operation) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => return Ok(()),
        Err(error) => return Err(error),
    }
    if operation == OP_PING {
        return write_stream(&stream, &ping_reply(0));
    }
    if operation != OP_EXEC {
        return write_stream(&stream, &error_reply("unknown request"));
    }
    let mut header = [0u8; 8];
    if let Err(error) = stream.read_exact(&mut header) {
        if error.kind() == io::ErrorKind::UnexpectedEof {
            return write_stream(&stream, &error_reply("the request is incomplete"));
        }
        return Err(error);
    }
    let timeout_seconds = u32::from_le_bytes(header[..4].try_into().expect("four-byte slice"));
    let command_len = u32::from_le_bytes(header[4..8].try_into().expect("four-byte slice"));
    if let Err(error) = validate_timeout(timeout_seconds) {
        return write_stream(&stream, &error_reply(&error.to_string()));
    }
    if command_len == 0 || command_len as usize > MAX_COMMAND_LEN {
        return write_stream(&stream, &error_reply("the command length is out of range"));
    }
    let mut bytes = vec![0u8; command_len as usize];
    if let Err(error) = stream.read_exact(&mut bytes) {
        if error.kind() == io::ErrorKind::UnexpectedEof {
            return write_stream(&stream, &error_reply("the request is incomplete"));
        }
        return Err(error);
    }
    let Ok(command) = String::from_utf8(bytes) else {
        return write_stream(&stream, &error_reply("the command is not UTF-8"));
    };
    if command.contains('\0') {
        return write_stream(&stream, &error_reply("the command contains NUL"));
    }
    stream_command(&stream, &command, timeout_duration(timeout_seconds))
}

fn write_stream(mut stream: &UnixStream, bytes: &[u8]) -> io::Result<()> {
    stream.write_all(bytes)
}

#[derive(Debug, Clone, Copy)]
struct Peer {
    uid: u32,
    pid: i32,
}

fn peer(fd: i32) -> Peer {
    // SAFETY: ucred is a plain structure that getsockopt fills.
    let mut credential = libc::ucred {
        pid: 0,
        uid: u32::MAX,
        gid: u32::MAX,
    };
    let mut length = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: the descriptor is open, and the pointer and length are valid for the option.
    let result = unsafe {
        libc::getsockopt(
            fd,
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&mut credential as *mut libc::ucred).cast(),
            &mut length,
        )
    };
    if result != 0 {
        return Peer {
            uid: u32::MAX,
            pid: 0,
        };
    }
    Peer {
        uid: credential.uid,
        pid: credential.pid,
    }
}

fn authorize(peer: &Peer) -> Result<(), String> {
    if peer.pid <= 0 {
        return Err("the caller has no process id".into());
    }
    if peer.uid != 0 && peer.uid != 5001 {
        return Err(format!("the caller has uid {}", peer.uid));
    }
    let label = fs::read_to_string(format!("/proc/{}/attr/current", peer.pid))
        .map_err(|_| "cannot read the Smack label of the caller".to_string())?;
    let label = label.trim_end_matches(['\0', '\n', '\r']);
    if peer.uid == 0 || label.starts_with("User::Pkg::") || label.starts_with("System") {
        Ok(())
    } else {
        Err("the caller has an unknown Smack label".to_string())
    }
}

enum StreamFrame {
    Stdout(Vec<u8>),
    Stderr(Vec<u8>),
}

fn spawn_reader(
    mut pipe: impl Read + Send + 'static,
    stderr: bool,
    sender: SyncSender<StreamFrame>,
) {
    thread::spawn(move || {
        let mut buffer = [0u8; STREAM_CHUNK];
        loop {
            match pipe.read(&mut buffer) {
                Ok(0) => break,
                Ok(count) => {
                    let data = buffer[..count].to_vec();
                    let frame = if stderr {
                        StreamFrame::Stderr(data)
                    } else {
                        StreamFrame::Stdout(data)
                    };
                    if sender.send(frame).is_err() {
                        break;
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
    });
}

fn abort_child(child: &mut Child, child_done: bool) {
    kill_group(child.id());
    if !child_done {
        let _ = child.wait();
    }
}

fn stream_command(stream: &UnixStream, command: &str, timeout: Duration) -> io::Result<()> {
    let child = Command::new("/bin/sh")
        .arg("-c")
        .arg(command)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .spawn();
    let mut child = match child {
        Ok(child) => child,
        Err(error) => {
            write_stream(
                stream,
                &stderr_frame(format!("cannot start the command: {error}\n").as_bytes()),
            )?;
            return write_stream(stream, &exit_frame(127, 0, 0));
        }
    };
    let stdout = child.stdout.take().expect("piped stdout");
    let stderr = child.stderr.take().expect("piped stderr");
    let (sender, receiver) = mpsc::sync_channel::<StreamFrame>(STREAM_QUEUE);
    let stdout_sender = sender.clone();
    let stderr_sender = sender;
    spawn_reader(stdout, false, stdout_sender);
    spawn_reader(stderr, true, stderr_sender);

    let deadline = Instant::now() + timeout;
    let mut child_done = false;
    let mut timed_out = false;
    let mut drain_timed_out = false;
    let mut code = 1;
    let mut drain_deadline: Option<Instant> = None;
    loop {
        if !child_done {
            match child.try_wait() {
                Ok(Some(status)) => {
                    code = status
                        .code()
                        .unwrap_or_else(|| 128 + status.signal().unwrap_or(0));
                    child_done = true;
                    drain_deadline = Some(Instant::now() + CAPTURE_DRAIN_TIMEOUT);
                }
                Ok(None) => {
                    if Instant::now() >= deadline {
                        kill_group(child.id());
                        let _ = child.wait();
                        code = 124;
                        timed_out = true;
                        child_done = true;
                        drain_deadline = Some(Instant::now() + CAPTURE_DRAIN_TIMEOUT);
                    }
                }
                Err(_) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    child_done = true;
                    drain_deadline = Some(Instant::now());
                }
            }
        }
        let now = Instant::now();
        if child_done && now >= drain_deadline.expect("child done sets a drain deadline") {
            drain_timed_out = true;
            drop(receiver);
            break;
        }
        let wait = if child_done {
            drain_deadline
                .expect("child done sets a drain deadline")
                .saturating_duration_since(now)
        } else {
            deadline.saturating_duration_since(now)
        };
        match receiver.recv_timeout(wait.min(Duration::from_millis(20))) {
            Ok(StreamFrame::Stdout(data)) => {
                if let Err(error) = write_stream(stream, &stdout_frame(&data)) {
                    abort_child(&mut child, child_done);
                    return Err(error);
                }
            }
            Ok(StreamFrame::Stderr(data)) => {
                if let Err(error) = write_stream(stream, &stderr_frame(&data)) {
                    abort_child(&mut child, child_done);
                    return Err(error);
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                if child_done {
                    break;
                }
                thread::sleep(Duration::from_millis(10));
            }
        }
    }
    let mut flags = 0;
    if timed_out {
        flags |= FLAG_TIMED_OUT;
    }
    if drain_timed_out {
        flags |= FLAG_DRAIN_TIMEOUT;
    }
    write_stream(stream, &exit_frame(code, flags, 0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tizenforge_root_core::service::read_exec_reply;

    fn run_stream(command: &str, timeout: Duration) -> service::ExecOutput {
        let (service_side, client_side) = UnixStream::pair().unwrap();
        stream_command(&service_side, command, timeout).unwrap();
        drop(service_side);
        read_exec_reply(&mut &client_side).unwrap()
    }

    #[test]
    fn a_command_streams_both_outputs() {
        let output = run_stream("printf out; printf err >&2; exit 7", Duration::from_secs(2));
        assert_eq!(output.code, 7);
        assert_eq!(output.stdout, b"out");
        assert_eq!(output.stderr, b"err");
        assert_eq!(output.flags, 0);
    }

    #[test]
    fn a_command_times_out_and_stops() {
        let started = Instant::now();
        let output = run_stream("sleep 5", Duration::from_millis(100));
        assert!(output.flags & FLAG_TIMED_OUT != 0);
        assert_eq!(output.code, 124);
        assert!(started.elapsed() < Duration::from_secs(3));
    }

    #[test]
    fn the_service_uses_only_the_tfr1_protocol() {
        assert_eq!(service::OP_PING, *b"PING");
        assert_eq!(service::OP_EXEC, *b"EXEC");
        assert_eq!(service::SERVICE_VERSION, 1);
        assert_eq!(service::DEFAULT_SOCKET, "/run/tizenforge-root.sock");
        assert_eq!(
            service::STATUS_PATH,
            "/opt/usr/home/owner/share/tizenforge-root.status"
        );
        assert_eq!(service::ping_request(), b"PING");
        assert!(
            service::exec_request("id -u", 5)
                .unwrap()
                .starts_with(b"EXEC")
        );
    }

    #[test]
    fn the_status_file_is_replaced() {
        let dir = std::env::temp_dir().join(format!(
            "tizenforge-root-service-{}-{}",
            std::process::id(),
            now_seconds()
        ));
        let path = dir.join("status");
        let first = ServiceStatus {
            version: service::STATUS_VERSION,
            uid: 0,
            pid: 123,
            started: 100,
            heartbeat: 100,
        };
        let second = ServiceStatus {
            heartbeat: 105,
            ..first
        };
        write_status(&path, &first).unwrap();
        assert_eq!(
            ServiceStatus::parse(&fs::read_to_string(&path).unwrap()).unwrap(),
            first
        );
        write_status(&path, &second).unwrap();
        assert_eq!(
            ServiceStatus::parse(&fs::read_to_string(&path).unwrap()).unwrap(),
            second
        );
        let _ = fs::remove_dir_all(&dir);
    }
}
