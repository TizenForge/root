//! The persistent TSR1 root session that the coordinator reuses between app launches.

use crate::shell::{cleanup_session, start_session_with_key_file};
use rand_core::{OsRng, RngCore};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tizenforge_root_core::bootstrap::staging::{STAGING_ROOT, valid_package_name};
use tizenforge_root_core::session::{
    EXEC_REPLY_HEADER_BYTES, EXEC_REQUEST_HEADER_BYTES, KEY_BYTES, MAX_COMMAND_LEN,
    MAX_IDLE_SECONDS, MAX_PORT, MAX_TIMEOUT_SECONDS, MIN_IDLE_SECONDS, MIN_PORT,
    MIN_TIMEOUT_SECONDS, OP_PING, OP_STOP, PING_REPLY_BYTES, STOP_REPLY, exec_header,
    parse_exec_reply_header, parse_ping_reply, simple_request,
};
use tizenforge_sdb_loopback::connect_restoring;

const FILE_NAME: &str = "tizenforge-session";
const LOCK_NAME: &str = "tizenforge-session.lock";
const SIGNING_KEY_NAME: &str = "tizenforge-signing-key";
const MAGIC: &str = "TFS1";
const IDLE_SECONDS: u64 = 900;
const PING_TIMEOUT: Duration = Duration::from_secs(2);
const START_TIMEOUT: Duration = Duration::from_secs(25);
const STOP_TIMEOUT: Duration = Duration::from_secs(2);
const PORT_MIN: u16 = 22_000;
const PORT_SPAN: u32 = 4_000;

/// A running root session daemon and its saved secret.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Session {
    port: u16,
    key: [u8; KEY_BYTES],
    directory: String,
    idle_seconds: u64,
    started: u64,
}

impl Session {
    /// The loopback port of the session daemon.
    pub fn port(&self) -> u16 {
        self.port
    }
}

/// The result of one session command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Output {
    /// The exit code of the command.
    pub code: i32,
    /// The captured standard output.
    pub stdout: Vec<u8>,
    /// The captured standard error.
    pub stderr: Vec<u8>,
}

struct Lock {
    file: File,
}

impl Drop for Lock {
    fn drop(&mut self) {
        // SAFETY: the descriptor belongs to this lock guard.
        unsafe { libc::flock(self.file.as_raw_fd(), libc::LOCK_UN) };
    }
}

fn lock(data_dir: &Path) -> Result<Lock, String> {
    let path = data_dir.join(LOCK_NAME);
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(&path)
        .map_err(|error| format!("cannot open the session lock: {error}"))?;
    loop {
        // SAFETY: flock takes a valid open descriptor and the exclusive lock flag.
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) } == 0 {
            break;
        }
        let error = io::Error::last_os_error();
        if error.kind() == io::ErrorKind::Interrupted {
            continue;
        }
        return Err(format!("cannot lock the session state: {error}"));
    }
    Ok(Lock { file })
}

fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut output = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        output.push(DIGITS[(byte >> 4) as usize] as char);
        output.push(DIGITS[(byte & 15) as usize] as char);
    }
    output
}

fn digit(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        _ => None,
    }
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    let bytes = text.as_bytes();
    let (pairs, rest) = bytes.as_chunks::<2>();
    if !rest.is_empty() {
        return None;
    }
    let mut output = Vec::with_capacity(pairs.len());
    for pair in pairs {
        output.push((digit(pair[0])? << 4) | digit(pair[1])?);
    }
    Some(output)
}

fn valid_directory(directory: &str) -> bool {
    let prefix = format!("{STAGING_ROOT}/");
    directory
        .strip_prefix(&prefix)
        .map(valid_package_name)
        .unwrap_or(false)
}

fn encode(session: &Session) -> String {
    format!(
        "{MAGIC}\nport={}\nkey={}\ndir={}\nidle={}\nstarted={}\n",
        session.port,
        hex(&session.key),
        session.directory,
        session.idle_seconds,
        session.started
    )
}

fn decode(text: &str) -> Option<Session> {
    let mut lines = text.lines();
    if lines.next()? != MAGIC {
        return None;
    }
    let mut port = None;
    let mut key = None;
    let mut directory = None;
    let mut idle = None;
    let mut started = None;
    for line in lines {
        let (name, value) = line.split_once('=')?;
        match name {
            "port" => {
                let parsed: u16 = value.parse().ok()?;
                if !(MIN_PORT..=MAX_PORT).contains(&parsed) || port.replace(parsed).is_some() {
                    return None;
                }
            }
            "key" => {
                let parsed: [u8; KEY_BYTES] = unhex(value)?.try_into().ok()?;
                if key.replace(parsed).is_some() {
                    return None;
                }
            }
            "dir" => {
                if !valid_directory(value) || directory.replace(value.to_string()).is_some() {
                    return None;
                }
            }
            "idle" => {
                let parsed: u64 = value.parse().ok()?;
                if !(MIN_IDLE_SECONDS..=MAX_IDLE_SECONDS).contains(&parsed)
                    || idle.replace(parsed).is_some()
                {
                    return None;
                }
            }
            "started" => {
                let parsed: u64 = value.parse().ok()?;
                if started.replace(parsed).is_some() {
                    return None;
                }
            }
            _ => return None,
        }
    }
    Some(Session {
        port: port?,
        key: key?,
        directory: directory?,
        idle_seconds: idle?,
        started: started?,
    })
}

fn load(data_dir: &Path) -> Option<Session> {
    decode(&fs::read_to_string(data_dir.join(FILE_NAME)).ok()?)
}

fn save(data_dir: &Path, session: &Session) -> Result<(), String> {
    let path = data_dir.join(FILE_NAME);
    let temp = data_dir.join(format!(".{FILE_NAME}.{}", std::process::id()));
    let _ = fs::remove_file(&temp);
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(&temp)
        .map_err(|error| format!("cannot write the session state: {error}"))?;
    file.write_all(encode(session).as_bytes())
        .map_err(|error| format!("cannot write the session state: {error}"))?;
    file.sync_all()
        .map_err(|error| format!("cannot sync the session state: {error}"))?;
    if let Err(error) = fs::rename(&temp, &path) {
        let _ = fs::remove_file(&temp);
        return Err(format!("cannot save the session state: {error}"));
    }
    Ok(())
}

fn clear(data_dir: &Path) {
    let _ = fs::remove_file(data_dir.join(FILE_NAME));
}

fn connect(port: u16, timeout: Duration) -> Result<TcpStream, String> {
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let stream = TcpStream::connect_timeout(&address, timeout)
        .map_err(|error| format!("cannot connect to port {port}: {error}"))?;
    let _ = stream.set_nodelay(true);
    stream
        .set_read_timeout(Some(timeout))
        .map_err(|error| format!("cannot set the session read timeout: {error}"))?;
    stream
        .set_write_timeout(Some(timeout))
        .map_err(|error| format!("cannot set the session write timeout: {error}"))?;
    Ok(stream)
}

/// Checks that the daemon answers a PING with a root identity.
pub fn ping(session: &Session, timeout: Duration) -> Result<(), String> {
    let mut stream = connect(session.port, timeout)?;
    stream
        .write_all(&simple_request(&session.key, &OP_PING))
        .map_err(|error| format!("cannot send the session ping: {error}"))?;
    stream
        .flush()
        .map_err(|error| format!("cannot send the session ping: {error}"))?;
    let mut reply = [0u8; PING_REPLY_BYTES];
    stream
        .read_exact(&mut reply)
        .map_err(|error| format!("cannot read the session ping reply: {error}"))?;
    let reply =
        parse_ping_reply(&reply).map_err(|error| format!("invalid session ping reply: {error}"))?;
    if reply.uid != 0 {
        return Err(format!("the session ping reports uid {}", reply.uid));
    }
    Ok(())
}

/// Runs `command` through the session daemon with `timeout_seconds`.
pub fn execute(session: &Session, command: &str, timeout_seconds: u32) -> Result<Output, String> {
    if !(MIN_TIMEOUT_SECONDS..=MAX_TIMEOUT_SECONDS).contains(&timeout_seconds) {
        return Err(format!(
            "invalid session command timeout: {timeout_seconds}"
        ));
    }
    let bytes = command.as_bytes();
    if bytes.is_empty() || bytes.len() > MAX_COMMAND_LEN || bytes.contains(&0) {
        return Err("the session command is empty, too long or contains NUL".to_string());
    }
    let header = exec_header(&session.key, timeout_seconds, bytes.len() as u32)
        .map_err(|error| error.to_string())?;
    let mut stream = connect(session.port, Duration::from_secs(5))?;
    let read_timeout = Duration::from_secs(u64::from(timeout_seconds).saturating_add(15));
    stream
        .set_read_timeout(Some(read_timeout))
        .map_err(|error| format!("cannot set the session read timeout: {error}"))?;
    stream
        .set_write_timeout(Some(Duration::from_secs(60)))
        .map_err(|error| format!("cannot set the session write timeout: {error}"))?;
    let mut frame = Vec::with_capacity(EXEC_REQUEST_HEADER_BYTES + bytes.len());
    frame.extend_from_slice(&header);
    frame.extend_from_slice(bytes);
    stream
        .write_all(&frame)
        .map_err(|error| format!("cannot send the session command: {error}"))?;
    stream
        .flush()
        .map_err(|error| format!("cannot send the session command: {error}"))?;
    let mut header = [0u8; EXEC_REPLY_HEADER_BYTES];
    stream
        .read_exact(&mut header)
        .map_err(|error| format!("cannot read the session reply: {error}"))?;
    let header = parse_exec_reply_header(&header)
        .map_err(|error| format!("invalid session reply: {error}"))?;
    if header.uid != 0 {
        return Err(format!("the session command reports uid {}", header.uid));
    }
    let mut stdout = vec![0u8; header.stdout_len as usize];
    let mut stderr = vec![0u8; header.stderr_len as usize];
    stream
        .read_exact(&mut stdout)
        .map_err(|error| format!("cannot read the session output: {error}"))?;
    stream
        .read_exact(&mut stderr)
        .map_err(|error| format!("cannot read the session output: {error}"))?;
    Ok(Output {
        code: header.code,
        stdout,
        stderr,
    })
}

fn stop(session: &Session, timeout: Duration) -> Result<(), String> {
    let mut stream = connect(session.port, timeout)?;
    stream
        .write_all(&simple_request(&session.key, &OP_STOP))
        .map_err(|error| format!("cannot stop the session: {error}"))?;
    stream
        .flush()
        .map_err(|error| format!("cannot stop the session: {error}"))?;
    let mut reply = [0u8; 4];
    stream
        .read_exact(&mut reply)
        .map_err(|error| format!("cannot stop the session: {error}"))?;
    if reply != STOP_REPLY {
        return Err("the session stop reply is invalid".to_string());
    }
    Ok(())
}

fn remove_directory(directory: &str) {
    let _ = cleanup_session(directory);
}

fn random_port() -> Result<u16, String> {
    let mut bytes = [0u8; 4];
    OsRng
        .try_fill_bytes(&mut bytes)
        .map_err(|error| format!("cannot make a session port: {error}"))?;
    let offset = u32::from_le_bytes(bytes) % PORT_SPAN;
    Ok(PORT_MIN + offset as u16)
}

fn start(data_dir: &Path, log: &dyn Fn(&str)) -> Result<Session, String> {
    let mut key = [0u8; KEY_BYTES];
    OsRng
        .try_fill_bytes(&mut key)
        .map_err(|error| format!("cannot make a session key: {error}"))?;
    let port = random_port()?;
    let started = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0);
    let loopback = connect_restoring(&|message| log(message))?;
    let key_file = data_dir.join(SIGNING_KEY_NAME);
    let launched = start_session_with_key_file(loopback.sdb(), &key, port, IDLE_SECONDS, &key_file);
    let close_result = loopback.close();
    if let Err(error) = close_result {
        log(&format!("warning: cannot restore the vconf key: {error}"));
    }
    let directory = launched.map_err(|error| format!("root session start: {error}"))?;
    let session = Session {
        port,
        key,
        directory,
        idle_seconds: IDLE_SECONDS,
        started,
    };
    let deadline = Instant::now() + START_TIMEOUT;
    let mut last_error = String::new();
    while Instant::now() < deadline {
        match ping(&session, Duration::from_secs(1)) {
            Ok(()) => {
                let script = tizenforge_root_bootstrap::install_script(
                    &tizenforge_root_bootstrap::Paths::default_tv(),
                );
                match execute(&session, &script, 30) {
                    Ok(output) if output.code == 0 => {}
                    Ok(output) => log(&format!(
                        "warning: cannot install the boot hook: exit code {}",
                        output.code
                    )),
                    Err(error) => log(&format!("warning: cannot install the boot hook: {error}")),
                }
                return Ok(session);
            }
            Err(error) => {
                last_error = error;
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    }
    let _ = stop(&session, STOP_TIMEOUT);
    remove_directory(&session.directory);
    Err(format!(
        "the root session daemon did not answer: {last_error}"
    ))
}

/// Loads the saved session or starts one, and gives `true` when the call started a new daemon.
///
/// A file lock in `data_dir` serializes concurrent app processes, so only one process starts the daemon.
pub fn acquire(data_dir: &Path, log: &dyn Fn(&str)) -> Result<(Session, bool), String> {
    if let Some(session) = load(data_dir)
        && ping(&session, PING_TIMEOUT).is_ok()
    {
        return Ok((session, false));
    }
    let _guard = lock(data_dir)?;
    if let Some(session) = load(data_dir) {
        match ping(&session, PING_TIMEOUT) {
            Ok(()) => return Ok((session, false)),
            Err(error) => {
                log(&format!(
                    "warning: discarding root session on port {}: {error}",
                    session.port
                ));
                let _ = stop(&session, STOP_TIMEOUT);
                remove_directory(&session.directory);
                clear(data_dir);
            }
        }
    }
    let session = start(data_dir, log)?;
    if let Err(error) = save(data_dir, &session) {
        let _ = stop(&session, STOP_TIMEOUT);
        remove_directory(&session.directory);
        clear(data_dir);
        return Err(error);
    }
    Ok((session, true))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::os::unix::fs::PermissionsExt;
    use std::thread;
    use tizenforge_root_core::session::{STOP_REPLY, exec_reply_header, ping_reply};

    fn test_session() -> Session {
        Session {
            port: 23000,
            key: [7u8; KEY_BYTES],
            directory: "/home/owner/share/tmp/sdk_tools/archive-root-0123456789abcdef".to_string(),
            idle_seconds: 900,
            started: 1234,
        }
    }

    #[test]
    fn session_state_round_trips_and_rejects_invalid_fields() {
        let session = test_session();
        assert_eq!(decode(&encode(&session)).unwrap(), session);
        let text = encode(&session);
        for bad in [
            text.replace("port=23000", "port=80"),
            text.replace(&hex(&session.key), "abcd"),
            text.replace("archive-root-0123456789abcdef", "../other"),
            text.replace("idle=900", "idle=5"),
            text.replace("TFS1", "TFS2"),
            format!("{text}extra=1\n"),
            text.replace("dir=/home", "dir=/tmp"),
        ] {
            assert!(decode(&bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn the_session_state_file_is_private() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let directory = std::env::temp_dir().join(format!(
            "tf-root-session-test-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&directory).unwrap();
        let session = test_session();
        save(&directory, &session).unwrap();
        let path = directory.join(FILE_NAME);
        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        assert_eq!(load(&directory).unwrap(), session);
        clear(&directory);
        assert!(load(&directory).is_none());
        let _ = fs::remove_dir_all(&directory);
    }

    #[test]
    fn the_session_lock_serializes_two_holders() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let directory =
            std::env::temp_dir().join(format!("tf-root-lock-test-{}-{nanos}", std::process::id()));
        fs::create_dir_all(&directory).unwrap();
        let first = lock(&directory).unwrap();
        let directory_for_thread = directory.clone();
        let handle = thread::spawn(move || {
            let second = lock(&directory_for_thread).unwrap();
            let acquired = Instant::now();
            drop(second);
            acquired
        });
        thread::sleep(Duration::from_millis(100));
        let released = Instant::now();
        drop(first);
        let acquired = handle.join().unwrap();
        assert!(
            acquired >= released,
            "the second holder got the lock before the first released it"
        );
        let path = directory.join(LOCK_NAME);
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let _ = fs::remove_dir_all(&directory);
    }

    #[test]
    fn the_client_pings_executes_and_stops() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let key = [5u8; KEY_BYTES];
        let worker = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0u8; KEY_BYTES + 4];
            stream.read_exact(&mut request).unwrap();
            assert_eq!(&request[..KEY_BYTES], &key);
            assert_eq!(&request[KEY_BYTES..], b"PING");
            stream.write_all(&ping_reply(0, 900)).unwrap();

            let (mut stream, _) = listener.accept().unwrap();
            let mut header = [0u8; EXEC_REQUEST_HEADER_BYTES];
            stream.read_exact(&mut header).unwrap();
            assert_eq!(&header[..KEY_BYTES], &key);
            assert_eq!(&header[KEY_BYTES..KEY_BYTES + 4], b"EXEC");
            let timeout =
                u32::from_le_bytes(header[KEY_BYTES + 4..KEY_BYTES + 8].try_into().unwrap());
            let length =
                u32::from_le_bytes(header[KEY_BYTES + 8..KEY_BYTES + 12].try_into().unwrap())
                    as usize;
            assert_eq!(timeout, 5);
            let mut command = vec![0u8; length];
            stream.read_exact(&mut command).unwrap();
            assert_eq!(command, b"printf hi");
            let reply = exec_reply_header(3, 2, 1, 0, 0).unwrap();
            stream.write_all(&reply).unwrap();
            stream.write_all(b"hi").unwrap();
            stream.write_all(b"!").unwrap();

            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0u8; KEY_BYTES + 4];
            stream.read_exact(&mut request).unwrap();
            assert_eq!(&request[KEY_BYTES..], b"STOP");
            stream.write_all(&STOP_REPLY).unwrap();
        });
        let session = Session {
            port,
            key,
            directory: test_session().directory,
            idle_seconds: 900,
            started: 1,
        };
        ping(&session, Duration::from_secs(60)).unwrap();
        let output = execute(&session, "printf hi", 5).unwrap();
        assert_eq!(
            output,
            Output {
                code: 3,
                stdout: b"hi".to_vec(),
                stderr: b"!".to_vec()
            }
        );
        stop(&session, Duration::from_secs(60)).unwrap();
        worker.join().unwrap();
    }

    #[test]
    fn a_non_root_ping_reply_is_rejected() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let key = [5u8; KEY_BYTES];
        let worker = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0u8; KEY_BYTES + 4];
            stream.read_exact(&mut request).unwrap();
            stream.write_all(&ping_reply(5001, 900)).unwrap();
        });
        let session = Session {
            port,
            key,
            directory: test_session().directory,
            idle_seconds: 900,
            started: 1,
        };
        let error = ping(&session, Duration::from_secs(60)).unwrap_err();
        assert!(error.contains("uid 5001"), "{error}");
        worker.join().unwrap();
    }
}
