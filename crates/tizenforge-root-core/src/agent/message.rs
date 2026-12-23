use crate::agent::{
    MAX_FILE_BYTES, MAX_OUTPUT_BYTES, Result, auth_error, base64_decode, response_error,
};

/// The identity that the agent reports in its authenticated AUTH frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentIdentity {
    /// The process ID of the agent.
    pub pid: u32,
    /// The user ID. The protocol requires 0.
    pub uid: u32,
    /// The effective user ID. The protocol requires 0.
    pub euid: u32,
    /// The group ID. The protocol requires 0.
    pub gid: u32,
    /// The effective group ID. The protocol requires 0.
    pub egid: u32,
    /// The effective capability mask as hexadecimal text.
    pub cap_eff: String,
    /// The Smack label of the agent.
    pub smack: String,
}

/// The result of one root command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandOutput {
    /// The exit code. It is 124 on a timeout and 128 plus the signal number on a signal exit.
    pub exit_code: i32,
    /// True when the command timed out and the agent stopped its process group.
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

/// Parses an `AUTH` payload and requires a full root identity.
pub fn parse_identity(payload: &str) -> Result<AgentIdentity> {
    let fields: Vec<&str> = payload.split('\t').collect();
    if fields.len() != 8 || fields[0] != "AUTH" {
        return Err(auth_error("invalid root agent AUTH frame"));
    }
    let pid_text = fields[1];
    if pid_text.is_empty()
        || pid_text.starts_with('0')
        || !pid_text.bytes().all(|byte| byte.is_ascii_digit())
    {
        return Err(auth_error("invalid root agent AUTH pid"));
    }
    let pid: u32 = pid_text
        .parse()
        .map_err(|_| auth_error("invalid root agent AUTH pid"))?;
    if pid == 0 || !fields[2..6].iter().all(|field| *field == "0") {
        return Err(auth_error("root agent is not uid 0"));
    }
    let smack_bytes =
        base64_decode(fields[7]).ok_or_else(|| auth_error("invalid root agent AUTH smack"))?;
    Ok(AgentIdentity {
        pid,
        uid: 0,
        euid: 0,
        gid: 0,
        egid: 0,
        cap_eff: fields[6].to_string(),
        smack: String::from_utf8_lossy(&smack_bytes).into_owned(),
    })
}

/// True when `payload` is a `PONG` frame for `expected_sequence` and reports user ID 0.
pub fn valid_pong(payload: &str, expected_sequence: u64) -> bool {
    let fields: Vec<&str> = payload.split('\t').collect();
    let expected = expected_sequence.to_string();
    fields.len() == 6
        && fields[0] == "PONG"
        && fields[1] == expected
        && fields[2..6].iter().all(|field| *field == "0")
}

fn parse_digest(text: &str) -> Option<String> {
    if text.len() == 64
        && text
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        Some(text.to_string())
    } else {
        None
    }
}

/// Parses a `FILE` response for `expected_sequence` and gives the length and SHA-256 digest.
pub fn parse_file_header(payload: &str, expected_sequence: u64) -> Result<(usize, String)> {
    let fields: Vec<&str> = payload.split('\t').collect();
    if fields.len() != 4 || fields[0] != "FILE" {
        return Err(response_error("invalid root agent FILE response"));
    }
    let sequence =
        parse_u64(fields[1]).ok_or_else(|| response_error("invalid root agent FILE response"))?;
    if sequence != expected_sequence {
        return Err(response_error("invalid root agent FILE response"));
    }
    let length =
        parse_u64(fields[2]).ok_or_else(|| response_error("invalid root agent FILE response"))?;
    if length > MAX_FILE_BYTES as u64 {
        return Err(response_error("invalid root agent FILE response"));
    }
    let digest = parse_digest(fields[3])
        .ok_or_else(|| response_error("invalid root agent FILE response"))?;
    Ok((length as usize, digest))
}

/// Parses a `WROTE` response for `expected_sequence` and gives the length and SHA-256 digest.
pub fn parse_wrote(payload: &str, expected_sequence: u64) -> Result<(usize, String)> {
    let fields: Vec<&str> = payload.split('\t').collect();
    if fields.len() != 4 || fields[0] != "WROTE" {
        return Err(response_error("invalid root agent WROTE response"));
    }
    let sequence =
        parse_u64(fields[1]).ok_or_else(|| response_error("invalid root agent WROTE response"))?;
    if sequence != expected_sequence {
        return Err(response_error("invalid root agent WROTE response"));
    }
    let length =
        parse_u64(fields[2]).ok_or_else(|| response_error("invalid root agent WROTE response"))?;
    if length > MAX_FILE_BYTES as u64 {
        return Err(response_error("invalid root agent WROTE response"));
    }
    let digest = parse_digest(fields[3])
        .ok_or_else(|| response_error("invalid root agent WROTE response"))?;
    Ok((length as usize, digest))
}

/// Parses a `RESULT` response for `expected_sequence` and gives the command output.
pub fn parse_result(payload: &str, expected_sequence: u64) -> Result<CommandOutput> {
    let fields: Vec<&str> = payload.split('\t').collect();
    if fields.len() != 6 || fields[0] != "RESULT" {
        return Err(response_error("invalid root agent result"));
    }
    let sequence =
        parse_u64(fields[1]).ok_or_else(|| response_error("invalid root agent result"))?;
    if sequence != expected_sequence {
        return Err(response_error("invalid root agent result"));
    }
    let exit_code =
        parse_i32(fields[2]).ok_or_else(|| response_error("invalid root agent result"))?;
    let timed_out = match fields[3] {
        "0" => false,
        "1" => true,
        _ => return Err(response_error("invalid root agent result")),
    };
    let stdout =
        base64_decode(fields[4]).ok_or_else(|| response_error("invalid root agent result"))?;
    let stderr =
        base64_decode(fields[5]).ok_or_else(|| response_error("invalid root agent result"))?;
    if stdout.len() > MAX_OUTPUT_BYTES || stderr.len() > MAX_OUTPUT_BYTES {
        return Err(response_error("invalid root agent result"));
    }
    Ok(CommandOutput {
        exit_code,
        timed_out,
        stdout,
        stderr,
    })
}

fn parse_u64(text: &str) -> Option<u64> {
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

fn parse_i32(text: &str) -> Option<i32> {
    let digits = text.strip_prefix('-').unwrap_or(text);
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::sha256_hex;

    #[test]
    fn auth_requires_root_and_positive_pid() {
        let identity = parse_identity("AUTH\t42\t0\t0\t0\t0\t3fffffffff\tVXNlcg==").unwrap();
        assert_eq!(
            identity,
            AgentIdentity {
                pid: 42,
                uid: 0,
                euid: 0,
                gid: 0,
                egid: 0,
                cap_eff: "3fffffffff".into(),
                smack: "User".into()
            }
        );
        assert!(parse_identity("AUTH\t42\t1000\t0\t0\t0\t3fffffffff\tVXNlcg==").is_err());
        assert!(parse_identity("AUTH\t042\t0\t0\t0\t0\t3fffffffff\tVXNlcg==").is_err());
        assert!(parse_identity("AUTH\t0\t0\t0\t0\t0\t3fffffffff\tVXNlcg==").is_err());
        assert!(parse_identity("AUTH\t42\t0\t0\t0\t0\t3fffffffff").is_err());
    }

    #[test]
    fn pong_requires_root_and_the_sequence() {
        assert!(valid_pong("PONG\t9\t0\t0\t0\t0", 9));
        assert!(!valid_pong("PONG\t9\t0\t0\t0\t0", 8));
        assert!(!valid_pong("PONG\t9\t1000\t0\t0\t0", 9));
        assert!(!valid_pong("PONG\t9\t0\t0\t0", 9));
    }

    #[test]
    fn result_parsing_checks_every_field() {
        let result = parse_result("RESULT\t3\t0\t0\tb2s=\t", 3).unwrap();
        assert_eq!(result.exit_code, 0);
        assert!(!result.timed_out);
        assert_eq!(result.stdout, b"ok");
        assert!(result.stderr.is_empty());
        let result = parse_result("RESULT\t3\t-9\t1\t\tZXJy", 3).unwrap();
        assert_eq!(result.exit_code, -9);
        assert!(result.timed_out);
        assert_eq!(result.stderr, b"err");
        assert!(parse_result("RESULT\t4\t0\t0\t\t", 3).is_err());
        assert!(parse_result("RESULT\t3\tnope\t0\t\t", 3).is_err());
        assert!(parse_result("RESULT\t3\t0\t2\t\t", 3).is_err());
        assert!(parse_result("RESULT\t3\t0\t0\t***\t", 3).is_err());
    }

    #[test]
    fn file_frames_are_checked() {
        let digest = sha256_hex(b"data");
        assert_eq!(
            parse_file_header(&format!("FILE\t4\t5\t{digest}"), 4).unwrap(),
            (5, digest.clone())
        );
        assert!(parse_file_header(&format!("FILE\t4\t5\t{digest}"), 3).is_err());
        assert!(
            parse_file_header(&format!("FILE\t4\t{}\t{digest}", MAX_FILE_BYTES + 1), 4).is_err()
        );
        assert!(parse_file_header("FILE\t4\t5\tBAD", 4).is_err());
        assert!(parse_wrote(&format!("WROTE\t4\t5\t{digest}"), 4).is_ok());
        assert!(parse_wrote(&format!("WROTE\t4\t5\t{}", digest.to_uppercase()), 4).is_err());
    }
}
