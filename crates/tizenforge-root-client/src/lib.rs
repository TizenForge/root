//! Client of the persistent TizenForge root service.

use std::fmt;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tizenforge_root_core::service::{
    self, MAX_ERROR_LEN, PingReply, REPLY_PONG, TAG_ERROR, exec_request, parse_ping_reply,
    ping_request, read_exec_reply,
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

/// The result of one root command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandOutput {
    /// The exit code. It is 124 on a timeout and 128 plus the signal number on a signal exit.
    pub exit_code: i32,
    /// True when the command timed out and the service stopped its process group.
    pub timed_out: bool,
    /// The bytes of standard output.
    pub stdout: Vec<u8>,
    /// The bytes of standard error.
    pub stderr: Vec<u8>,
}

impl CommandOutput {
    /// Gives the standard output as text and replaces invalid UTF-8.
    pub fn stdout_text(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }

    /// Gives the standard error as text and replaces invalid UTF-8.
    pub fn stderr_text(&self) -> String {
        String::from_utf8_lossy(&self.stderr).into_owned()
    }
}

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
        let mut header = [0u8; 4];
        stream
            .read_exact(&mut header)
            .map_err(|e| error(e.to_string()))?;
        if header == TAG_ERROR {
            let mut length = [0u8; 4];
            stream
                .read_exact(&mut length)
                .map_err(|e| error(e.to_string()))?;
            let length = u32::from_le_bytes(length) as usize;
            if length > MAX_ERROR_LEN {
                return Err(error("the error message is too large"));
            }
            let mut message = vec![0u8; length];
            stream
                .read_exact(&mut message)
                .map_err(|e| error(e.to_string()))?;
            return Err(error(format!(
                "the root service refused the request: {}",
                String::from_utf8_lossy(&message)
            )));
        }
        if header != REPLY_PONG {
            return Err(error("invalid pong reply"));
        }
        let mut reply = [0u8; service::PING_REPLY_BYTES];
        reply[..4].copy_from_slice(&header);
        stream
            .read_exact(&mut reply[4..])
            .map_err(|e| error(e.to_string()))?;
        let reply = parse_ping_reply(&reply).map_err(|e| error(e.to_string()))?;
        if reply.uid != 0 {
            return Err(error(format!("the root service has uid {}", reply.uid)));
        }
        Ok(reply)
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
        let output = read_exec_reply(&mut stream).map_err(|e| error(e.to_string()))?;
        if output.uid != 0 {
            return Err(error(format!("the root service has uid {}", output.uid)));
        }
        Ok(CommandOutput {
            exit_code: output.code,
            timed_out: output.flags & service::FLAG_TIMED_OUT != 0,
            stdout: output.stdout,
            stderr: output.stderr,
        })
    }

    /// Returns true when the service answers a short ping.
    pub fn available(&self) -> bool {
        self.ping(Duration::from_millis(500)).is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_service_fails_instead_of_blocking() {
        let client = Client::with_path("/nonexistent/tizenforge-root.sock");
        let error = client.ping(Duration::from_millis(100)).unwrap_err();
        assert!(error.to_string().contains("cannot connect"));
    }

    #[test]
    fn a_ping_and_an_exec_round_trip() {
        use std::os::unix::net::UnixListener;
        let dir = std::env::temp_dir().join(format!(
            "tfr1-client-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("sock");
        let listener = UnixListener::bind(&path).unwrap();
        let server = std::thread::spawn(move || {
            let (mut ping, _) = listener.accept().unwrap();
            let mut op = [0u8; 4];
            ping.read_exact(&mut op).unwrap();
            assert_eq!(&op, b"PING");
            ping.write_all(&service::ping_reply(0)).unwrap();
            let (mut exec, _) = listener.accept().unwrap();
            let mut header = [0u8; service::EXEC_REQUEST_HEADER_BYTES];
            exec.read_exact(&mut header).unwrap();
            let len = u32::from_le_bytes(header[8..12].try_into().unwrap()) as usize;
            let mut command = vec![0u8; len];
            exec.read_exact(&mut command).unwrap();
            assert_eq!(command, b"id -u");
            exec.write_all(&service::stdout_frame(b"0\n")).unwrap();
            exec.write_all(&service::exit_frame(0, 0, 0)).unwrap();
        });
        let client = Client::with_path(&path);
        assert!(client.available());
        let output = client.execute("id -u", Duration::from_secs(2)).unwrap();
        assert_eq!(output.stdout, b"0\n");
        assert_eq!(output.exit_code, 0);
        server.join().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
