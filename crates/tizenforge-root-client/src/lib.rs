//! Client of the persistent TizenForge root service.

use std::fmt;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tizenforge_root_core::agent::CommandOutput;
use tizenforge_root_core::service::{
    self, ExecReplyHeader, PingReply, exec_request, parse_error_line, parse_exec_reply_line,
    parse_ping_reply, ping_request,
};

/// An error of the root service client.
#[derive(Debug)]
pub struct Error(String);

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

/// A result with the client error type.
pub type Result<T> = std::result::Result<T, Error>;

fn error(message: impl Into<String>) -> Error {
    Error(message.into())
}

/// A connection target of the root service.
#[derive(Debug, Clone)]
pub struct Client {
    path: PathBuf,
}

impl Default for Client {
    fn default() -> Self {
        Client::new()
    }
}

impl Client {
    /// Uses the default socket path, or the `TIZENFORGE_ROOT_SOCKET` override.
    pub fn new() -> Client {
        Client {
            path: service::socket_path(),
        }
    }

    /// Uses a socket at `path`.
    pub fn with_path(path: impl Into<PathBuf>) -> Client {
        Client { path: path.into() }
    }

    /// The socket path.
    pub fn path(&self) -> &Path {
        &self.path
    }

    fn connect(&self, read: Duration) -> Result<UnixStream> {
        let stream = UnixStream::connect(&self.path)
            .map_err(|e| error(format!("cannot connect to the root service: {e}")))?;
        stream
            .set_read_timeout(Some(read))
            .map_err(|e| error(e.to_string()))?;
        stream
            .set_write_timeout(Some(Duration::from_secs(2)))
            .map_err(|e| error(e.to_string()))?;
        Ok(stream)
    }

    /// Asks the service for its identity and protocol version.
    pub fn ping(&self, timeout: Duration) -> Result<PingReply> {
        let mut stream = self.connect(timeout)?;
        stream
            .write_all(&ping_request())
            .map_err(|e| error(e.to_string()))?;
        let mut reader = BufReader::new(stream);
        let line = read_line(&mut reader)?;
        if let Ok(length) = parse_error_line(&line) {
            return Err(error(read_error(&mut reader, length)?));
        }
        parse_ping_reply(&line).map_err(|e| error(e.to_string()))
    }

    /// Runs `command` with `timeout` through the root service.
    pub fn execute(&self, command: &str, timeout: Duration) -> Result<CommandOutput> {
        let seconds = timeout
            .as_secs()
            .clamp(1, u64::from(service::MAX_TIMEOUT_SECONDS)) as u32;
        let request = exec_request(command, seconds).map_err(|e| error(e.to_string()))?;
        let mut stream = self.connect(timeout + Duration::from_secs(5))?;
        stream
            .write_all(&request)
            .map_err(|e| error(e.to_string()))?;
        let mut reader = BufReader::new(stream);
        let line = read_line(&mut reader)?;
        if let Ok(length) = parse_error_line(&line) {
            return Err(error(read_error(&mut reader, length)?));
        }
        let header = parse_exec_reply_line(&line).map_err(|e| error(e.to_string()))?;
        read_output(&mut reader, header)
    }

    /// Returns true when the service answers a short ping.
    pub fn available(&self) -> bool {
        self.ping(Duration::from_millis(500)).is_ok()
    }
}

fn read_line(reader: &mut impl BufRead) -> Result<String> {
    let mut line = String::new();
    reader
        .read_line(&mut line)
        .map_err(|e| error(e.to_string()))?;
    if line.is_empty() {
        return Err(error("the root service closed the connection"));
    }
    Ok(line.trim_end_matches(['\r', '\n']).to_string())
}

fn read_error(reader: &mut impl Read, length: usize) -> Result<String> {
    let mut message = vec![0u8; length];
    reader
        .read_exact(&mut message)
        .map_err(|e| error(e.to_string()))?;
    Ok(format!(
        "the root service refused the request: {}",
        String::from_utf8_lossy(&message)
    ))
}

fn read_output(reader: &mut impl Read, header: ExecReplyHeader) -> Result<CommandOutput> {
    let mut stdout = vec![0u8; header.stdout_len as usize];
    reader
        .read_exact(&mut stdout)
        .map_err(|e| error(e.to_string()))?;
    let mut stderr = vec![0u8; header.stderr_len as usize];
    reader
        .read_exact(&mut stderr)
        .map_err(|e| error(e.to_string()))?;
    Ok(CommandOutput {
        exit_code: header.code,
        timed_out: header.flags & service::FLAG_TIMED_OUT != 0,
        stdout,
        stderr,
    })
}
