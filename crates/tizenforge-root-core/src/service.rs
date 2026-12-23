//! Wire protocol of the persistent TizenForge root service.
//!
//! TFR1 is a binary protocol over a byte stream. A connection carries one request.
//! A request starts with a four-byte operation name. `PING` returns a 12-byte `PONG`.
//! `EXEC` carries a timeout and a command, and returns a stream of fixed-header frames:
//! `SOUT` and `SERR` carry output chunks, and `EXIT` carries the result. Request errors
//! use the `ERR1` frame with a UTF-8 message.

use std::fmt;
use std::io::{self, Read};
use std::path::PathBuf;
use std::time::Duration;

/// The protocol version that the service reports in `PONG`.
pub const SERVICE_VERSION: u32 = 1;
/// The default socket path on the TV.
pub const DEFAULT_SOCKET: &str = "/run/tizenforge-root.sock";
/// The environment variable that changes the socket path.
pub const SOCKET_ENV: &str = "TIZENFORGE_ROOT_SOCKET";
/// The status file that the service updates for host tools.
pub const STATUS_PATH: &str = "/opt/usr/home/owner/share/tizenforge-root.status";
/// The environment variable that changes the status file path.
pub const STATUS_ENV: &str = "TIZENFORGE_ROOT_STATUS";
/// The version of the status file format.
pub const STATUS_VERSION: u32 = 1;
/// The time between two updates of the status file in seconds.
pub const STATUS_HEARTBEAT_SECONDS: u64 = 5;
/// The maximum age of a status heartbeat in seconds.
pub const STATUS_MAX_AGE_SECONDS: u64 = 15;
/// The maximum command bytes in one `EXEC` request.
pub const MAX_COMMAND_LEN: usize = 65_536;
/// The minimum command timeout in seconds.
pub const MIN_TIMEOUT_SECONDS: u32 = 1;
/// The maximum command timeout in seconds.
pub const MAX_TIMEOUT_SECONDS: u32 = 300;
/// The maximum payload bytes of one output frame.
pub const MAX_FRAME_LEN: usize = 1_048_576;
/// The maximum bytes of an error message.
pub const MAX_ERROR_LEN: usize = 4096;
/// The flag bit that says the command timed out.
pub const FLAG_TIMED_OUT: u32 = 1;
/// The flag bit that says a descendant held the output pipes after the command ended.
pub const FLAG_DRAIN_TIMEOUT: u32 = 2;

/// The operation name of `PING`.
pub const OP_PING: [u8; 4] = *b"PING";
/// The operation name of `EXEC`.
pub const OP_EXEC: [u8; 4] = *b"EXEC";
/// The reply magic of `PING`.
pub const REPLY_PONG: [u8; 4] = *b"PONG";
/// The frame tag of a standard output chunk.
pub const TAG_STDOUT: [u8; 4] = *b"SOUT";
/// The frame tag of a standard error chunk.
pub const TAG_STDERR: [u8; 4] = *b"SERR";
/// The frame tag of the command result.
pub const TAG_EXIT: [u8; 4] = *b"EXIT";
/// The frame tag of a protocol error.
pub const TAG_ERROR: [u8; 4] = *b"ERR1";

/// The size of a `PING` reply.
pub const PING_REPLY_BYTES: usize = 12;
/// The size of an `EXEC` request header before the command bytes.
pub const EXEC_REQUEST_HEADER_BYTES: usize = 12;
/// The size of a reply frame header before the payload.
pub const FRAME_HEADER_BYTES: usize = 8;
/// The size of the `EXIT` frame payload.
pub const EXIT_PAYLOAD_BYTES: usize = 12;

/// The socket path of the root service.
pub fn socket_path() -> PathBuf {
    std::env::var_os(SOCKET_ENV)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(DEFAULT_SOCKET))
}

/// The status file path of the root service.
pub fn status_path() -> PathBuf {
    std::env::var_os(STATUS_ENV)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(STATUS_PATH))
}

/// The text of the status file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ServiceStatus {
    /// The status format version.
    pub version: u32,
    /// The user ID of the service.
    pub uid: u32,
    /// The process ID of the service.
    pub pid: u32,
    /// The start time in Unix seconds.
    pub started: u64,
    /// The last heartbeat in Unix seconds.
    pub heartbeat: u64,
}

impl ServiceStatus {
    /// Returns the text of the status file.
    pub fn encode(&self) -> String {
        format!(
            "version {}\nuid {}\npid {}\nstarted {}\nheartbeat {}\n",
            self.version, self.uid, self.pid, self.started, self.heartbeat
        )
    }

    /// Parses the text of the status file.
    pub fn parse(text: &str) -> Result<ServiceStatus> {
        fn set<'a>(slot: &mut Option<&'a str>, value: &'a str) -> Result<()> {
            if slot.replace(value).is_some() {
                Err(invalid_data("duplicate status field"))
            } else {
                Ok(())
            }
        }
        let mut version = None;
        let mut uid = None;
        let mut pid = None;
        let mut started = None;
        let mut heartbeat = None;
        for line in text.lines() {
            let Some((key, value)) = line.split_once(' ') else {
                return Err(invalid_data("invalid status line"));
            };
            match key {
                "version" => set(&mut version, value)?,
                "uid" => set(&mut uid, value)?,
                "pid" => set(&mut pid, value)?,
                "started" => set(&mut started, value)?,
                "heartbeat" => set(&mut heartbeat, value)?,
                _ => return Err(invalid_data("unknown status field")),
            }
        }
        let parse = |value: Option<&str>, name: &str| -> Result<u64> {
            value
                .ok_or_else(|| invalid_data(format!("the status has no {name}")))?
                .parse::<u64>()
                .map_err(|_| invalid_data(format!("invalid status {name}")))
        };
        let version = parse(version, "version")?;
        if version != u64::from(STATUS_VERSION) {
            return Err(invalid_data("unsupported status version"));
        }
        let parse_u32 = |value: Option<&str>, name: &str| -> Result<u32> {
            u32::try_from(parse(value, name)?)
                .map_err(|_| invalid_data(format!("invalid status {name}")))
        };
        let status = ServiceStatus {
            version: version as u32,
            uid: parse_u32(uid, "uid")?,
            pid: parse_u32(pid, "pid")?,
            started: parse(started, "started")?,
            heartbeat: parse(heartbeat, "heartbeat")?,
        };
        if status.pid == 0 {
            return Err(invalid_data("invalid status pid"));
        }
        if status.heartbeat < status.started {
            return Err(invalid_data("the status heartbeat is before the start"));
        }
        Ok(status)
    }

    /// Returns true when the heartbeat is not older than [`STATUS_MAX_AGE_SECONDS`].
    pub fn fresh(&self, now: u64) -> bool {
        self.heartbeat <= now.saturating_add(2)
            && now.saturating_sub(self.heartbeat) <= STATUS_MAX_AGE_SECONDS
    }
}

/// A parsed `PONG` reply.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PingReply {
    /// The user ID of the service.
    pub uid: u32,
    /// The protocol version.
    pub version: u32,
}

/// The result of an `EXEC` reply stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecOutput {
    /// The command exit code.
    pub code: i32,
    /// The result flags.
    pub flags: u32,
    /// The user ID of the service.
    pub uid: u32,
    /// The collected standard output.
    pub stdout: Vec<u8>,
    /// The collected standard error.
    pub stderr: Vec<u8>,
}

/// One frame of an `EXEC` reply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Frame {
    /// A standard output chunk.
    Stdout(Vec<u8>),
    /// A standard error chunk.
    Stderr(Vec<u8>),
    /// The command result.
    Exit {
        /// The command exit code.
        code: i32,
        /// The result flags.
        flags: u32,
        /// The user ID of the service.
        uid: u32,
    },
    /// A protocol error from the service.
    Error(String),
}

/// An error of the root service protocol.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error(String);

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

/// A protocol result.
pub type Result<T> = std::result::Result<T, Error>;

fn invalid_data(message: impl Into<String>) -> Error {
    Error(message.into())
}

/// The request bytes for `PING`.
pub fn ping_request() -> Vec<u8> {
    OP_PING.to_vec()
}

/// Checks the timeout range of an `EXEC` request.
pub fn validate_timeout(timeout_seconds: u32) -> Result<()> {
    if !(MIN_TIMEOUT_SECONDS..=MAX_TIMEOUT_SECONDS).contains(&timeout_seconds) {
        return Err(invalid_data("the timeout is out of range"));
    }
    Ok(())
}

/// The request bytes for `EXEC`.
pub fn exec_request(command: &str, timeout_seconds: u32) -> Result<Vec<u8>> {
    if command.is_empty() {
        return Err(invalid_data("the command is empty"));
    }
    if command.len() > MAX_COMMAND_LEN {
        return Err(invalid_data("the command is too long"));
    }
    if command.as_bytes().contains(&0) {
        return Err(invalid_data("the command contains NUL"));
    }
    validate_timeout(timeout_seconds)?;
    let mut request = Vec::with_capacity(EXEC_REQUEST_HEADER_BYTES + command.len());
    request.extend_from_slice(&OP_EXEC);
    request.extend_from_slice(&timeout_seconds.to_le_bytes());
    request.extend_from_slice(&(command.len() as u32).to_le_bytes());
    request.extend_from_slice(command.as_bytes());
    Ok(request)
}

/// Builds a `PONG` reply.
pub fn ping_reply(uid: u32) -> [u8; PING_REPLY_BYTES] {
    let mut reply = [0u8; PING_REPLY_BYTES];
    reply[..4].copy_from_slice(&REPLY_PONG);
    reply[4..8].copy_from_slice(&uid.to_le_bytes());
    reply[8..12].copy_from_slice(&SERVICE_VERSION.to_le_bytes());
    reply
}

/// Parses a `PONG` reply.
pub fn parse_ping_reply(bytes: &[u8; PING_REPLY_BYTES]) -> Result<PingReply> {
    if bytes[..4] != REPLY_PONG {
        return Err(invalid_data("invalid pong reply"));
    }
    let uid = u32::from_le_bytes(bytes[4..8].try_into().expect("four-byte slice"));
    let version = u32::from_le_bytes(bytes[8..12].try_into().expect("four-byte slice"));
    if version != SERVICE_VERSION {
        return Err(invalid_data(format!(
            "unsupported service version {version}"
        )));
    }
    Ok(PingReply { uid, version })
}

/// Builds an `ERR1` frame.
pub fn error_reply(message: &str) -> Vec<u8> {
    let bytes = message.as_bytes();
    let mut len = bytes.len().min(MAX_ERROR_LEN);
    while len > 0 && !message.is_char_boundary(len) {
        len -= 1;
    }
    let mut reply = Vec::with_capacity(FRAME_HEADER_BYTES + len);
    reply.extend_from_slice(&TAG_ERROR);
    reply.extend_from_slice(&(len as u32).to_le_bytes());
    reply.extend_from_slice(&bytes[..len]);
    reply
}

/// Builds a `SOUT` frame.
pub fn stdout_frame(chunk: &[u8]) -> Vec<u8> {
    let mut frame = Vec::with_capacity(FRAME_HEADER_BYTES + chunk.len());
    frame.extend_from_slice(&TAG_STDOUT);
    frame.extend_from_slice(&(chunk.len() as u32).to_le_bytes());
    frame.extend_from_slice(chunk);
    frame
}

/// Builds a `SERR` frame.
pub fn stderr_frame(chunk: &[u8]) -> Vec<u8> {
    let mut frame = Vec::with_capacity(FRAME_HEADER_BYTES + chunk.len());
    frame.extend_from_slice(&TAG_STDERR);
    frame.extend_from_slice(&(chunk.len() as u32).to_le_bytes());
    frame.extend_from_slice(chunk);
    frame
}

/// Builds an `EXIT` frame.
pub fn exit_frame(code: i32, flags: u32, uid: u32) -> Vec<u8> {
    let mut frame = Vec::with_capacity(FRAME_HEADER_BYTES + EXIT_PAYLOAD_BYTES);
    frame.extend_from_slice(&TAG_EXIT);
    frame.extend_from_slice(&(EXIT_PAYLOAD_BYTES as u32).to_le_bytes());
    frame.extend_from_slice(&code.to_le_bytes());
    frame.extend_from_slice(&flags.to_le_bytes());
    frame.extend_from_slice(&uid.to_le_bytes());
    frame
}

/// Reads one reply frame.
pub fn read_frame(reader: &mut impl Read) -> Result<Frame> {
    let mut header = [0u8; FRAME_HEADER_BYTES];
    read_exact(reader, &mut header)?;
    let tag: [u8; 4] = header[..4].try_into().expect("four-byte slice");
    let length = u32::from_le_bytes(header[4..8].try_into().expect("four-byte slice")) as usize;
    let payload_max = match tag {
        TAG_ERROR => MAX_ERROR_LEN,
        TAG_STDOUT | TAG_STDERR => MAX_FRAME_LEN,
        TAG_EXIT => EXIT_PAYLOAD_BYTES,
        _ => return Err(invalid_data("unknown reply frame")),
    };
    if length > payload_max {
        return Err(invalid_data("the reply frame is too large"));
    }
    if tag == TAG_EXIT && length != EXIT_PAYLOAD_BYTES {
        return Err(invalid_data("invalid exit frame length"));
    }
    let mut payload = vec![0u8; length];
    read_exact(reader, &mut payload)?;
    match tag {
        TAG_STDOUT => Ok(Frame::Stdout(payload)),
        TAG_STDERR => Ok(Frame::Stderr(payload)),
        TAG_EXIT => {
            let code = i32::from_le_bytes(payload[..4].try_into().expect("four-byte slice"));
            let flags = u32::from_le_bytes(payload[4..8].try_into().expect("four-byte slice"));
            let uid = u32::from_le_bytes(payload[8..12].try_into().expect("four-byte slice"));
            Ok(Frame::Exit { code, flags, uid })
        }
        TAG_ERROR => Ok(Frame::Error(String::from_utf8_lossy(&payload).into_owned())),
        _ => unreachable!("the tag was checked above"),
    }
}

/// Reads an `EXEC` reply stream until its `EXIT` frame.
pub fn read_exec_reply(reader: &mut impl Read) -> Result<ExecOutput> {
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    loop {
        match read_frame(reader)? {
            Frame::Stdout(data) => stdout.extend_from_slice(&data),
            Frame::Stderr(data) => stderr.extend_from_slice(&data),
            Frame::Exit { code, flags, uid } => {
                return Ok(ExecOutput {
                    code,
                    flags,
                    uid,
                    stdout,
                    stderr,
                });
            }
            Frame::Error(message) => return Err(Error(message)),
        }
    }
}

fn read_exact(reader: &mut impl Read, buffer: &mut [u8]) -> Result<()> {
    reader.read_exact(buffer).map_err(|error| {
        if error.kind() == io::ErrorKind::UnexpectedEof {
            invalid_data("the root service closed the connection")
        } else {
            invalid_data(error.to_string())
        }
    })
}

/// Gives the timeout as a duration.
pub fn timeout_duration(seconds: u32) -> Duration {
    Duration::from_secs(u64::from(seconds))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_round_trip() {
        let request = exec_request("id -u", 5).unwrap();
        assert_eq!(&request[..4], b"EXEC");
        assert_eq!(u32::from_le_bytes(request[4..8].try_into().unwrap()), 5);
        assert_eq!(u32::from_le_bytes(request[8..12].try_into().unwrap()), 5);
        assert_eq!(&request[12..], b"id -u");
        assert!(exec_request("", 5).is_err());
        assert!(exec_request("id\0", 5).is_err());
        assert!(exec_request("id", 0).is_err());
        assert!(exec_request("id", 301).is_err());
        assert_eq!(ping_request(), b"PING");
    }

    #[test]
    fn pong_round_trips() {
        let reply = ping_reply(0);
        assert_eq!(
            parse_ping_reply(&reply).unwrap(),
            PingReply {
                uid: 0,
                version: SERVICE_VERSION
            }
        );
        let mut bad = reply;
        bad[8] = 2;
        assert!(parse_ping_reply(&bad).is_err());
    }

    #[test]
    fn exec_frames_round_trip() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&stdout_frame(b"out"));
        bytes.extend_from_slice(&stderr_frame(b"err"));
        bytes.extend_from_slice(&exit_frame(7, FLAG_TIMED_OUT, 0));
        let output = read_exec_reply(&mut bytes.as_slice()).unwrap();
        assert_eq!(
            output,
            ExecOutput {
                code: 7,
                flags: FLAG_TIMED_OUT,
                uid: 0,
                stdout: b"out".to_vec(),
                stderr: b"err".to_vec()
            }
        );
        let mut error = error_reply("denied");
        error.extend_from_slice(b"ignored");
        let stream = read_exec_reply(&mut error.as_slice()).unwrap_err();
        assert_eq!(stream.to_string(), "denied");
        let mut bad = stdout_frame(b"x");
        bad[4..8].copy_from_slice(&(MAX_FRAME_LEN as u32 + 1).to_le_bytes());
        assert!(read_exec_reply(&mut bad.as_slice()).is_err());
    }

    #[test]
    fn status_round_trips_and_checks_the_heartbeat() {
        let status = ServiceStatus {
            version: STATUS_VERSION,
            uid: 0,
            pid: 123,
            started: 100,
            heartbeat: 105,
        };
        assert_eq!(ServiceStatus::parse(&status.encode()).unwrap(), status);
        assert!(status.fresh(120));
        assert!(status.fresh(107));
        assert!(!status.fresh(121));
        assert!(status.fresh(103));
        assert!(!status.fresh(102));
        let wrong = ServiceStatus {
            version: 2,
            ..status
        };
        assert!(ServiceStatus::parse(&wrong.encode()).is_err());
        assert!(ServiceStatus::parse("version 1\nuid 0\n").is_err());
        assert!(ServiceStatus::parse(&format!("{}\nextra 1\n", status.encode())).is_err());
        let late = ServiceStatus {
            heartbeat: 99,
            ..status
        };
        assert!(ServiceStatus::parse(&late.encode()).is_err());
    }
}
