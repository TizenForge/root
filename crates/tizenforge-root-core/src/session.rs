//! Wire protocol of the on-demand root session of Samsung Tizen TVs.
//!
//! Every request starts with the 32-byte session key and a four-byte operation name. The daemon serves `PING`,
//! `EXEC`, `PULL` and `STOP`. The crate shares the operation names, reply magic values, limits, request headers and
//! reply codecs between the daemon and host tools.

use std::fmt;

/// A request or reply header had invalid data.
#[derive(Debug)]
#[non_exhaustive]
pub enum Error {
    /// A header field is outside the protocol limits.
    InvalidData(String),
}

/// A protocol result.
pub type Result<T, E = Error> = std::result::Result<T, E>;

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::InvalidData(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for Error {}

fn invalid_data(message: impl Into<String>) -> Error {
    Error::InvalidData(message.into())
}

/// The size of the per-session secret key.
pub const KEY_BYTES: usize = 32;
/// The maximum captured size of each command output stream.
pub const EXEC_CAP: usize = 1_048_576;
/// The maximum size of a file that `PULL` sends.
pub const PULL_CAP: u64 = 33_554_432;
/// The maximum size of a `PULL` error message.
pub const MAX_PULL_ERROR_BYTES: usize = 65_536;
/// The maximum command length in bytes.
pub const MAX_COMMAND_LEN: usize = 65_536;
/// The maximum path length in bytes.
pub const MAX_PATH_LEN: usize = 4096;
/// The minimum command timeout in seconds.
pub const MIN_TIMEOUT_SECONDS: u32 = 1;
/// The maximum command timeout in seconds.
pub const MAX_TIMEOUT_SECONDS: u32 = 300;
/// The minimum idle timeout in seconds.
pub const MIN_IDLE_SECONDS: u64 = 10;
/// The maximum idle timeout in seconds.
pub const MAX_IDLE_SECONDS: u64 = 86_400;
/// The minimum listener port.
pub const MIN_PORT: u16 = 1024;
/// The maximum listener port.
pub const MAX_PORT: u16 = 65_535;

/// The operation name of a session ping.
pub const OP_PING: [u8; 4] = *b"PING";
/// The operation name of a command execution.
pub const OP_EXEC: [u8; 4] = *b"EXEC";
/// The operation name of a file pull.
pub const OP_PULL: [u8; 4] = *b"PULL";
/// The operation name of a session stop.
pub const OP_STOP: [u8; 4] = *b"STOP";

/// The first four bytes of a ping reply.
pub const PING_REPLY: [u8; 4] = *b"PONG";
/// The first four bytes of a command reply.
pub const EXEC_REPLY: [u8; 4] = *b"TSR1";
/// The first four bytes of a pull reply with data.
pub const PULL_REPLY: [u8; 4] = *b"OK01";
/// The first four bytes of a pull reply with an error.
pub const PULL_ERROR: [u8; 4] = *b"ERR1";
/// The reply to a stop request.
pub const STOP_REPLY: [u8; 4] = *b"BYE1";

/// The size of a ping or stop request header.
pub const SIMPLE_REQUEST_BYTES: usize = KEY_BYTES + 4;
/// The size of an exec request header before the command.
pub const EXEC_REQUEST_HEADER_BYTES: usize = KEY_BYTES + 4 + 4 + 4;
/// The size of a pull request header before the path.
pub const PULL_REQUEST_HEADER_BYTES: usize = KEY_BYTES + 4 + 4;
/// The size of a ping reply.
pub const PING_REPLY_BYTES: usize = 12;
/// The size of an exec reply header.
pub const EXEC_REPLY_HEADER_BYTES: usize = 24;
/// The size of a pull reply header.
pub const PULL_REPLY_HEADER_BYTES: usize = 8;

/// Builds the request header for `PING` or `STOP`.
pub fn simple_request(secret: &[u8; KEY_BYTES], operation: &[u8; 4]) -> [u8; SIMPLE_REQUEST_BYTES] {
    let mut header = [0u8; SIMPLE_REQUEST_BYTES];
    header[..KEY_BYTES].copy_from_slice(secret);
    header[KEY_BYTES..].copy_from_slice(operation);
    header
}

/// Builds the request header of `EXEC` before the command bytes.
pub fn exec_header(
    secret: &[u8; KEY_BYTES],
    timeout_seconds: u32,
    command_len: u32,
) -> Result<[u8; EXEC_REQUEST_HEADER_BYTES]> {
    if !(MIN_TIMEOUT_SECONDS..=MAX_TIMEOUT_SECONDS).contains(&timeout_seconds) {
        return Err(invalid_data(format!(
            "exec timeout is outside the range: {timeout_seconds}"
        )));
    }
    if command_len == 0 || command_len as usize > MAX_COMMAND_LEN {
        return Err(invalid_data(format!(
            "exec command length is outside the limits: {command_len}"
        )));
    }
    let mut header = [0u8; EXEC_REQUEST_HEADER_BYTES];
    header[..KEY_BYTES].copy_from_slice(secret);
    header[KEY_BYTES..KEY_BYTES + 4].copy_from_slice(&OP_EXEC);
    header[KEY_BYTES + 4..KEY_BYTES + 8].copy_from_slice(&timeout_seconds.to_le_bytes());
    header[KEY_BYTES + 8..KEY_BYTES + 12].copy_from_slice(&command_len.to_le_bytes());
    Ok(header)
}

/// Builds the request header of `PULL` before the path bytes.
pub fn pull_header(
    secret: &[u8; KEY_BYTES],
    path_len: u32,
) -> Result<[u8; PULL_REQUEST_HEADER_BYTES]> {
    if path_len == 0 || path_len as usize > MAX_PATH_LEN {
        return Err(invalid_data(format!(
            "pull path length is outside the limits: {path_len}"
        )));
    }
    let mut header = [0u8; PULL_REQUEST_HEADER_BYTES];
    header[..KEY_BYTES].copy_from_slice(secret);
    header[KEY_BYTES..KEY_BYTES + 4].copy_from_slice(&OP_PULL);
    header[KEY_BYTES + 4..KEY_BYTES + 8].copy_from_slice(&path_len.to_le_bytes());
    Ok(header)
}

/// A parsed ping reply.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PingReply {
    /// The user ID that the session daemon reports.
    pub uid: u32,
    /// The seconds left before the idle timeout closes the session.
    pub remaining_seconds: u32,
}

/// Builds the reply to a `PING` request.
pub fn ping_reply(uid: u32, remaining_seconds: u32) -> [u8; PING_REPLY_BYTES] {
    let mut reply = [0u8; PING_REPLY_BYTES];
    reply[..4].copy_from_slice(&PING_REPLY);
    reply[4..8].copy_from_slice(&uid.to_le_bytes());
    reply[8..12].copy_from_slice(&remaining_seconds.to_le_bytes());
    reply
}

/// Parses the reply to a `PING` request.
pub fn parse_ping_reply(bytes: &[u8; PING_REPLY_BYTES]) -> Result<PingReply> {
    if bytes[..4] != PING_REPLY {
        return Err(invalid_data("invalid ping reply magic"));
    }
    Ok(PingReply {
        uid: u32::from_le_bytes(bytes[4..8].try_into().expect("four-byte slice")),
        remaining_seconds: u32::from_le_bytes(bytes[8..12].try_into().expect("four-byte slice")),
    })
}

/// A parsed `EXEC` reply header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExecReplyHeader {
    /// The exit code. It is 124 on a timeout.
    pub code: i32,
    /// The length of the captured standard output in bytes.
    pub stdout_len: u32,
    /// The length of the captured standard error in bytes.
    pub stderr_len: u32,
    /// The result flags. Bit 0 is a timeout, bit 1 is truncated standard output, bit 2 is truncated standard error and
    /// bit 3 is a drain timeout.
    pub flags: u32,
    /// The user ID that the session daemon reports.
    pub uid: u32,
}

/// Builds the header of an `EXEC` reply before the output bytes.
pub fn exec_reply_header(
    code: i32,
    stdout_len: u32,
    stderr_len: u32,
    flags: u32,
    uid: u32,
) -> Result<[u8; EXEC_REPLY_HEADER_BYTES]> {
    if stdout_len as usize > EXEC_CAP || stderr_len as usize > EXEC_CAP {
        return Err(invalid_data(format!(
            "exec output length is over the limit: {stdout_len} {stderr_len}"
        )));
    }
    let mut header = [0u8; EXEC_REPLY_HEADER_BYTES];
    header[..4].copy_from_slice(&EXEC_REPLY);
    header[4..8].copy_from_slice(&code.to_le_bytes());
    header[8..12].copy_from_slice(&stdout_len.to_le_bytes());
    header[12..16].copy_from_slice(&stderr_len.to_le_bytes());
    header[16..20].copy_from_slice(&flags.to_le_bytes());
    header[20..24].copy_from_slice(&uid.to_le_bytes());
    Ok(header)
}

/// Parses the header of an `EXEC` reply.
pub fn parse_exec_reply_header(bytes: &[u8; EXEC_REPLY_HEADER_BYTES]) -> Result<ExecReplyHeader> {
    if bytes[..4] != EXEC_REPLY {
        return Err(invalid_data("invalid exec reply magic"));
    }
    let code = i32::from_le_bytes(bytes[4..8].try_into().expect("four-byte slice"));
    let stdout_len = u32::from_le_bytes(bytes[8..12].try_into().expect("four-byte slice"));
    let stderr_len = u32::from_le_bytes(bytes[12..16].try_into().expect("four-byte slice"));
    let flags = u32::from_le_bytes(bytes[16..20].try_into().expect("four-byte slice"));
    let uid = u32::from_le_bytes(bytes[20..24].try_into().expect("four-byte slice"));
    if stdout_len as usize > EXEC_CAP || stderr_len as usize > EXEC_CAP {
        return Err(invalid_data(format!(
            "exec output length is over the limit: {stdout_len} {stderr_len}"
        )));
    }
    Ok(ExecReplyHeader {
        code,
        stdout_len,
        stderr_len,
        flags,
        uid,
    })
}

/// The header of a `PULL` reply, with file data or an error message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PullReplyHeader {
    /// A reply with file data after the header.
    File {
        /// The size of the file data in bytes.
        size: u32,
    },
    /// A reply with an error message after the header.
    Error {
        /// The length of the error message in bytes.
        message_len: u32,
    },
}

/// Builds the header of a `PULL` reply with file data.
pub fn pull_reply_header(size: u32) -> Result<[u8; PULL_REPLY_HEADER_BYTES]> {
    if u64::from(size) > PULL_CAP {
        return Err(invalid_data(format!(
            "pull reply size is over the limit: {size}"
        )));
    }
    let mut header = [0u8; PULL_REPLY_HEADER_BYTES];
    header[..4].copy_from_slice(&PULL_REPLY);
    header[4..8].copy_from_slice(&size.to_le_bytes());
    Ok(header)
}

/// Parses the header of a `PULL` reply.
pub fn parse_pull_reply_header(bytes: &[u8; PULL_REPLY_HEADER_BYTES]) -> Result<PullReplyHeader> {
    let size = u32::from_le_bytes(bytes[4..8].try_into().expect("four-byte slice"));
    if bytes[..4] == PULL_REPLY {
        if u64::from(size) > PULL_CAP {
            return Err(invalid_data(format!(
                "pull reply size is over the limit: {size}"
            )));
        }
        Ok(PullReplyHeader::File { size })
    } else if bytes[..4] == PULL_ERROR {
        if size as usize > MAX_PULL_ERROR_BYTES {
            return Err(invalid_data(format!(
                "pull error length is over the limit: {size}"
            )));
        }
        Ok(PullReplyHeader::Error { message_len: size })
    } else {
        Err(invalid_data("invalid pull reply magic"))
    }
}

/// Builds a complete `PULL` error reply.
pub fn pull_error_reply(message: &str) -> Vec<u8> {
    let bytes = message.as_bytes();
    let mut len = bytes.len().min(MAX_PULL_ERROR_BYTES);
    while len > 0 && !message.is_char_boundary(len) {
        len -= 1;
    }
    let bytes = &bytes[..len];
    let mut reply = Vec::with_capacity(PULL_REPLY_HEADER_BYTES + bytes.len());
    reply.extend_from_slice(&PULL_ERROR);
    reply.extend_from_slice(&(len as u32).to_le_bytes());
    reply.extend_from_slice(bytes);
    reply
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_request_headers_carry_the_key_operation_and_lengths() {
        let secret = [3u8; KEY_BYTES];
        let ping = simple_request(&secret, &OP_PING);
        assert_eq!(&ping[..KEY_BYTES], &secret);
        assert_eq!(&ping[KEY_BYTES..], b"PING");

        let exec = exec_header(&secret, 5, 9).unwrap();
        assert_eq!(&exec[..KEY_BYTES], &secret);
        assert_eq!(&exec[KEY_BYTES..KEY_BYTES + 4], b"EXEC");
        assert_eq!(
            u32::from_le_bytes(exec[KEY_BYTES + 4..KEY_BYTES + 8].try_into().unwrap()),
            5
        );
        assert_eq!(
            u32::from_le_bytes(exec[KEY_BYTES + 8..].try_into().unwrap()),
            9
        );

        let pull = pull_header(&secret, 4).unwrap();
        assert_eq!(&pull[KEY_BYTES..KEY_BYTES + 4], b"PULL");
        assert_eq!(
            u32::from_le_bytes(pull[KEY_BYTES + 4..].try_into().unwrap()),
            4
        );

        assert!(exec_header(&secret, 0, 9).is_err());
        assert!(exec_header(&secret, 5, 0).is_err());
        assert!(exec_header(&secret, 5, MAX_COMMAND_LEN as u32 + 1).is_err());
        assert!(pull_header(&secret, 0).is_err());
        assert!(pull_header(&secret, MAX_PATH_LEN as u32 + 1).is_err());
    }

    #[test]
    fn the_reply_codecs_round_trip() {
        let pong = ping_reply(0, 42);
        assert_eq!(
            parse_ping_reply(&pong).unwrap(),
            PingReply {
                uid: 0,
                remaining_seconds: 42
            }
        );
        let mut bad = pong;
        bad[0] = b'X';
        assert!(parse_ping_reply(&bad).is_err());

        let header = exec_reply_header(7, 3, 2, 1, 0).unwrap();
        assert_eq!(
            parse_exec_reply_header(&header).unwrap(),
            ExecReplyHeader {
                code: 7,
                stdout_len: 3,
                stderr_len: 2,
                flags: 1,
                uid: 0
            }
        );
        assert!(exec_reply_header(0, EXEC_CAP as u32 + 1, 0, 0, 0).is_err());

        let header = pull_reply_header(12).unwrap();
        assert_eq!(
            parse_pull_reply_header(&header).unwrap(),
            PullReplyHeader::File { size: 12 }
        );
        assert!(pull_reply_header(PULL_CAP as u32 + 1).is_err());
        let error = pull_error_reply("bad");
        let header: [u8; PULL_REPLY_HEADER_BYTES] =
            error[..PULL_REPLY_HEADER_BYTES].try_into().unwrap();
        assert_eq!(
            parse_pull_reply_header(&header).unwrap(),
            PullReplyHeader::Error { message_len: 3 }
        );
        assert_eq!(&error[PULL_REPLY_HEADER_BYTES..], b"bad");

        let mut too_large = [0u8; PULL_REPLY_HEADER_BYTES];
        too_large[..4].copy_from_slice(&PULL_ERROR);
        too_large[4..8].copy_from_slice(&(MAX_PULL_ERROR_BYTES as u32 + 1).to_le_bytes());
        assert!(parse_pull_reply_header(&too_large).is_err());
        let long = "x".repeat(MAX_PULL_ERROR_BYTES + 10);
        let reply = pull_error_reply(&long);
        assert_eq!(reply.len(), PULL_REPLY_HEADER_BYTES + MAX_PULL_ERROR_BYTES);
        let header: [u8; PULL_REPLY_HEADER_BYTES] =
            reply[..PULL_REPLY_HEADER_BYTES].try_into().unwrap();
        assert_eq!(
            parse_pull_reply_header(&header).unwrap(),
            PullReplyHeader::Error {
                message_len: MAX_PULL_ERROR_BYTES as u32
            }
        );
    }
}
