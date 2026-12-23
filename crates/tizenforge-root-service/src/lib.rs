//! The persistent TizenForge root service.
//!
//! The boot hook starts this library as root through the loader host. It binds a Unix
//! socket, checks the peer credentials and Smack label, and serves `PING` and `EXEC`.

use std::ffi::c_int;
use std::fs::{self, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::os::unix::process::ExitStatusExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tizenforge_root_core::host::{ABI, Host};
use tizenforge_root_core::process::{CAPTURE_DRAIN_TIMEOUT, Capture, drain, kill_group};
use tizenforge_root_core::service::{
    self, EXEC_CAP, FLAG_STDERR_TRUNCATED, FLAG_STDOUT_TRUNCATED, FLAG_TIMED_OUT, MAX_HEADER_LEN,
    Request, ServiceStatus, error_reply, exec_reply_line, parse_request_line, ping_reply,
    timeout_duration,
};

const MAX_CONNECTIONS: usize = 16;
const READ_TIMEOUT: Duration = Duration::from_secs(10);
const WRITE_TIMEOUT: Duration = Duration::from_secs(30);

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

fn handle(stream: UnixStream) -> io::Result<()> {
    stream.set_read_timeout(Some(READ_TIMEOUT))?;
    stream.set_write_timeout(Some(WRITE_TIMEOUT))?;
    let peer = peer(stream.as_raw_fd());
    if let Err(message) = authorize(&peer) {
        let _ = write_stream(&stream, &error_reply(&message));
        return Ok(());
    }
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut line = Vec::new();
    read_header(&mut reader, &mut line)?;
    let line = String::from_utf8_lossy(&line);
    let request = match parse_request_line(&line) {
        Ok(request) => request,
        Err(error) => {
            let _ = write_stream(&stream, &error_reply(&error.to_string()));
            return Ok(());
        }
    };
    match request {
        Request::Ping => write_stream(&stream, ping_reply(0).as_bytes()),
        Request::Exec {
            timeout_seconds,
            command_len,
        } => {
            let mut bytes = vec![0u8; command_len as usize];
            reader.read_exact(&mut bytes)?;
            let Ok(command) = String::from_utf8(bytes) else {
                let _ = write_stream(&stream, &error_reply("the command is not UTF-8"));
                return Ok(());
            };
            let output = run_command(&command, timeout_duration(timeout_seconds));
            let header = exec_reply_line(
                output.code,
                output.stdout.len() as u32,
                output.stderr.len() as u32,
                output.flags,
                0,
            )
            .map_err(io::Error::other)?;
            let mut reply = header.into_bytes();
            reply.extend_from_slice(&output.stdout);
            reply.extend_from_slice(&output.stderr);
            write_stream(&stream, &reply)
        }
    }
}

fn read_header(reader: &mut impl BufRead, line: &mut Vec<u8>) -> io::Result<()> {
    loop {
        let mut byte = [0u8; 1];
        match reader.read(&mut byte) {
            Ok(0) => {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "connection closed",
                ));
            }
            Ok(_) => {
                if byte[0] == b'\n' {
                    return Ok(());
                }
                if line.len() >= MAX_HEADER_LEN {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "header is too long",
                    ));
                }
                line.push(byte[0]);
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        }
    }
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

struct Output {
    code: i32,
    flags: u32,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

fn run_command(command: &str, timeout: Duration) -> Output {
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
            return Output {
                code: 127,
                flags: 0,
                stdout: Vec::new(),
                stderr: format!("cannot start the command: {error}\n").into_bytes(),
            };
        }
    };
    let stdout = Capture::start(child.stdout.take().expect("piped stdout"), EXEC_CAP);
    let stderr = Capture::start(child.stderr.take().expect("piped stderr"), EXEC_CAP);
    let deadline = Instant::now() + timeout;
    let mut timed_out = false;
    let mut code = 1;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                code = status
                    .code()
                    .unwrap_or_else(|| 128 + status.signal().unwrap_or(0));
                break;
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    kill_group(child.id());
                    let _ = child.wait();
                    timed_out = true;
                    code = 124;
                    break;
                }
                thread::sleep(Duration::from_millis(20));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                break;
            }
        }
    }
    drain(&[&stdout, &stderr], CAPTURE_DRAIN_TIMEOUT);
    let out = stdout.snapshot();
    let err = stderr.snapshot();
    let mut flags = 0;
    if timed_out {
        flags |= FLAG_TIMED_OUT;
    }
    if out.truncated {
        flags |= FLAG_STDOUT_TRUNCATED;
    }
    if err.truncated {
        flags |= FLAG_STDERR_TRUNCATED;
    }
    Output {
        code,
        flags,
        stdout: out.data,
        stderr: err.data,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_captures_both_streams() {
        let output = run_command("printf out; printf err >&2; exit 7", Duration::from_secs(2));
        assert_eq!(output.code, 7);
        assert_eq!(output.stdout, b"out");
        assert_eq!(output.stderr, b"err");
        assert_eq!(output.flags, 0);
    }

    #[test]
    fn a_command_times_out_and_stops() {
        let started = Instant::now();
        let output = run_command("sleep 5", Duration::from_millis(100));
        assert!(output.flags & FLAG_TIMED_OUT != 0);
        assert_eq!(output.code, 124);
        assert!(started.elapsed() < Duration::from_secs(3));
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
