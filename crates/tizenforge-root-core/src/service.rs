//! Local protocol of the persistent TizenForge root service.
//!
//! The service listens on a Unix socket. A request starts with one ASCII header line:
//! `PING\n` or `EXEC <timeout_seconds> <command_length>\n` followed by the command bytes.
//! A reply starts with one ASCII header line: `PONG <uid> <version>\n`,
//! `TSR2 <code> <stdout_length> <stderr_length> <flags> <uid>\n` followed by the two output
//! buffers, or `ERR <message_length>\n` followed by a UTF-8 message.

use std::fmt;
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
/// The maximum header line bytes.
pub const MAX_HEADER_LEN: usize = 256;
/// The minimum command timeout in seconds.
pub const MIN_TIMEOUT_SECONDS: u32 = 1;
/// The maximum command timeout in seconds.
pub const MAX_TIMEOUT_SECONDS: u32 = 300;
/// The maximum bytes of one captured output stream.
pub const EXEC_CAP: usize = 1_048_576;
/// The flag bit that says the command timed out.
pub const FLAG_TIMED_OUT: u32 = 1;
/// The flag bit that says standard output was truncated.
pub const FLAG_STDOUT_TRUNCATED: u32 = 2;
/// The flag bit that says standard error was truncated.
pub const FLAG_STDERR_TRUNCATED: u32 = 4;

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

/// A request on the root service socket.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Request {
    /// Asks the service to report its identity and version.
    Ping,
    /// Runs a command as root with the given timeout in seconds.
    Exec {
        /// The timeout in seconds.
        timeout_seconds: u32,
        /// The command byte length that follows the header.
        command_len: u32,
    },
}

/// A parsed `PONG` line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PingReply {
    /// The user ID of the service.
    pub uid: u32,
    /// The protocol version.
    pub version: u32,
}

/// A parsed `TSR2` line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExecReplyHeader {
    /// The command exit code.
    pub code: i32,
    /// The standard output byte length.
    pub stdout_len: u32,
    /// The standard error byte length.
    pub stderr_len: u32,
    /// The result flags.
    pub flags: u32,
    /// The user ID of the service.
    pub uid: u32,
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
    b"PING\n".to_vec()
}

/// The request bytes for `EXEC`.
pub fn exec_request(command: &str, timeout_seconds: u32) -> Result<Vec<u8>> {
    if command.is_empty() {
        return Err(invalid_data("the command is empty"));
    }
    if command.len() > MAX_COMMAND_LEN {
        return Err(invalid_data("the command is too long"));
    }
    validate_timeout(timeout_seconds)?;
    let mut request = format!("EXEC {timeout_seconds} {}\n", command.len()).into_bytes();
    request.extend_from_slice(command.as_bytes());
    Ok(request)
}

/// Checks the timeout range of an `EXEC` request.
pub fn validate_timeout(timeout_seconds: u32) -> Result<()> {
    if !(MIN_TIMEOUT_SECONDS..=MAX_TIMEOUT_SECONDS).contains(&timeout_seconds) {
        return Err(invalid_data("the timeout is out of range"));
    }
    Ok(())
}

/// Parses a request header line without its trailing newline.
pub fn parse_request_line(line: &str) -> Result<Request> {
    if line.len() > MAX_HEADER_LEN {
        return Err(invalid_data("the request header is too long"));
    }
    let fields: Vec<&str> = line.split_whitespace().collect();
    match fields.as_slice() {
        ["PING"] => Ok(Request::Ping),
        ["EXEC", timeout, length] => {
            let timeout_seconds = timeout
                .parse::<u32>()
                .map_err(|_| invalid_data("invalid timeout"))?;
            let command_len = length
                .parse::<u32>()
                .map_err(|_| invalid_data("invalid command length"))?;
            validate_timeout(timeout_seconds)?;
            if command_len == 0 || command_len as usize > MAX_COMMAND_LEN {
                return Err(invalid_data("the command length is out of range"));
            }
            Ok(Request::Exec {
                timeout_seconds,
                command_len,
            })
        }
        _ => Err(invalid_data("unknown request")),
    }
}

/// Builds a `PONG` reply line.
pub fn ping_reply(uid: u32) -> String {
    format!("PONG {uid} {SERVICE_VERSION}\n")
}

/// Parses a `PONG` line without its trailing newline.
pub fn parse_ping_reply(line: &str) -> Result<PingReply> {
    let fields: Vec<&str> = line.split_whitespace().collect();
    match fields.as_slice() {
        ["PONG", uid, version] => {
            let uid = uid
                .parse::<u32>()
                .map_err(|_| invalid_data("invalid uid"))?;
            let version = version
                .parse::<u32>()
                .map_err(|_| invalid_data("invalid version"))?;
            if version != SERVICE_VERSION {
                return Err(invalid_data(format!(
                    "unsupported service version {version}"
                )));
            }
            Ok(PingReply { uid, version })
        }
        _ => Err(invalid_data("invalid pong reply")),
    }
}

/// Builds a `TSR2` header line.
pub fn exec_reply_line(
    code: i32,
    stdout_len: u32,
    stderr_len: u32,
    flags: u32,
    uid: u32,
) -> Result<String> {
    if stdout_len as usize > EXEC_CAP || stderr_len as usize > EXEC_CAP {
        return Err(invalid_data("the output length is over the limit"));
    }
    Ok(format!(
        "TSR2 {code} {stdout_len} {stderr_len} {flags} {uid}\n"
    ))
}

/// Parses a `TSR2` header line without its trailing newline.
pub fn parse_exec_reply_line(line: &str) -> Result<ExecReplyHeader> {
    let fields: Vec<&str> = line.split_whitespace().collect();
    match fields.as_slice() {
        ["TSR2", code, stdout_len, stderr_len, flags, uid] => {
            let code = code
                .parse::<i32>()
                .map_err(|_| invalid_data("invalid exit code"))?;
            let stdout_len = stdout_len
                .parse::<u32>()
                .map_err(|_| invalid_data("invalid stdout length"))?;
            let stderr_len = stderr_len
                .parse::<u32>()
                .map_err(|_| invalid_data("invalid stderr length"))?;
            let flags = flags
                .parse::<u32>()
                .map_err(|_| invalid_data("invalid flags"))?;
            let uid = uid
                .parse::<u32>()
                .map_err(|_| invalid_data("invalid uid"))?;
            if stdout_len as usize > EXEC_CAP || stderr_len as usize > EXEC_CAP {
                return Err(invalid_data("the output length is over the limit"));
            }
            Ok(ExecReplyHeader {
                code,
                stdout_len,
                stderr_len,
                flags,
                uid,
            })
        }
        _ => Err(invalid_data("invalid exec reply")),
    }
}

/// Builds an `ERR` reply.
pub fn error_reply(message: &str) -> Vec<u8> {
    let bytes = message.as_bytes();
    let mut len = bytes.len().min(4096);
    while len > 0 && !message.is_char_boundary(len) {
        len -= 1;
    }
    let mut reply = format!("ERR {len}\n").into_bytes();
    reply.extend_from_slice(&bytes[..len]);
    reply
}

/// Parses an `ERR` line and gives the message byte length that follows.
pub fn parse_error_line(line: &str) -> Result<usize> {
    let fields: Vec<&str> = line.split_whitespace().collect();
    match fields.as_slice() {
        ["ERR", length] => {
            let length = length
                .parse::<u32>()
                .map_err(|_| invalid_data("invalid error length"))?
                as usize;
            if length > 4096 {
                return Err(invalid_data("the error message is too long"));
            }
            Ok(length)
        }
        _ => Err(invalid_data("invalid error reply")),
    }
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
        assert_eq!(parse_request_line("PING").unwrap(), Request::Ping);
        assert_eq!(
            parse_request_line("EXEC 30 7").unwrap(),
            Request::Exec {
                timeout_seconds: 30,
                command_len: 7
            }
        );
        assert!(parse_request_line("EXEC 0 7").is_err());
        assert!(parse_request_line("EXEC 301 7").is_err());
        assert!(parse_request_line("EXEC 30 0").is_err());
        assert!(parse_request_line("EXEC 30 65537").is_err());
        assert!(parse_request_line("PING extra").is_err());
        let request = exec_request("id -u", 5).unwrap();
        let line = std::str::from_utf8(&request)
            .unwrap()
            .split_once('\n')
            .unwrap()
            .0;
        assert_eq!(
            parse_request_line(line).unwrap(),
            Request::Exec {
                timeout_seconds: 5,
                command_len: 5
            }
        );
        assert_eq!(&request[request.len() - 5..], b"id -u");
    }

    #[test]
    fn replies_round_trip() {
        let pong = ping_reply(0);
        assert_eq!(
            parse_ping_reply(pong.trim_end()).unwrap(),
            PingReply {
                uid: 0,
                version: SERVICE_VERSION
            }
        );
        assert!(parse_ping_reply("PONG 0 2").is_err());
        let line = exec_reply_line(7, 3, 2, FLAG_TIMED_OUT, 0).unwrap();
        assert_eq!(
            parse_exec_reply_line(line.trim_end()).unwrap(),
            ExecReplyHeader {
                code: 7,
                stdout_len: 3,
                stderr_len: 2,
                flags: FLAG_TIMED_OUT,
                uid: 0
            }
        );
        assert!(exec_reply_line(0, EXEC_CAP as u32 + 1, 0, 0, 0).is_err());
        let error = error_reply("denied");
        let header = std::str::from_utf8(&error)
            .unwrap()
            .split_once('\n')
            .unwrap();
        assert_eq!(parse_error_line(header.0).unwrap(), header.1.len());
        assert_eq!(header.1.as_bytes(), b"denied");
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
