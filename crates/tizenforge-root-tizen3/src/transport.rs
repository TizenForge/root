//! Shell transport over SDB `appcmd` and the appcmd output parser.

use crate::{MAX_SHELL_COMMAND, Tizen3, scaled_delay, sleep};
use std::time::Duration;

const SHELL_RETRIES: usize = 3;
const EXITCODE_PREFIX: &str = "appcmd_exitcode:";

/// A shell transport that sends one command and gives the raw appcmd service text.
pub trait Transport {
    /// Runs `command` through the appcmd service and gives the raw response text.
    fn appcmd(&self, command: &str, timeout: Duration) -> Result<String, String>;
}

/// The result of one owner shell command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellOutput {
    /// The appcmd exit code, or `None` when the tail is absent.
    pub code: Option<i32>,
    /// The output text with the leading appcmd segments removed.
    pub output: String,
}

impl ShellOutput {
    /// Returns true when the exit code is zero.
    pub fn success(&self) -> bool {
        self.code == Some(0)
    }
}

/// Parses the raw appcmd service response.
///
/// The response ends with `appcmd_exitcode:N`. A leading `OKAY` is removed. The
/// leading `The app with ID:` segment and NUL separators are removed, and `\r`
/// characters are dropped.
pub fn parse_appcmd_output(raw: &str) -> Result<ShellOutput, String> {
    if let Some(rest) = raw.strip_prefix("FAIL:") {
        return Err(format!("SDB service failed: {}", rest.trim()));
    }
    let body = raw.strip_prefix("OKAY").unwrap_or(raw);
    let (body, code) = split_exitcode(body);
    let mut segments: Vec<&str> = body.split('\0').collect();
    if segments.len() > 1 && segments[0].starts_with("The app with ID:") {
        segments.remove(0);
    }
    let mut output = String::with_capacity(body.len());
    for segment in segments {
        for ch in segment.chars() {
            if ch != '\r' {
                output.push(ch);
            }
        }
    }
    Ok(ShellOutput { code, output })
}

fn split_exitcode(body: &str) -> (&str, Option<i32>) {
    let Some(index) = body.rfind(EXITCODE_PREFIX) else {
        return (body, None);
    };
    let suffix = &body[index + EXITCODE_PREFIX.len()..];
    let trimmed = suffix.trim_matches(|ch: char| ch.is_whitespace() || ch == '\0');
    if is_i32_text(trimmed)
        && let Ok(code) = trimmed.parse::<i32>()
    {
        return (&body[..index], Some(code));
    }
    (body, None)
}

fn is_i32_text(text: &str) -> bool {
    let digits = text.strip_prefix('-').unwrap_or(text);
    !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit())
}

pub(crate) fn validate_shell_command(command: &str) -> Result<(), String> {
    if command.is_empty() {
        return Err("shell command is empty".to_string());
    }
    if command.contains('\0') {
        return Err("shell command contains NUL".to_string());
    }
    if command.len() > MAX_SHELL_COMMAND {
        return Err(format!(
            "shell command is {} bytes, the limit is {MAX_SHELL_COMMAND}",
            command.len()
        ));
    }
    Ok(())
}

impl Tizen3 {
    /// Runs an owner shell command with the default timeout.
    pub fn shell(&self, command: &str) -> Result<ShellOutput, String> {
        self.shell_timeout(command, self.config.command_timeout)
    }

    /// Alias of [`Tizen3::shell`].
    pub fn sh(&self, command: &str) -> Result<ShellOutput, String> {
        self.shell(command)
    }

    /// Runs an owner shell command with `timeout`.
    ///
    /// A non-zero exit code with no output is retried up to three times, because
    /// the appcmd service can return exit -1 while it tears down the previous app
    /// slot.
    pub fn shell_timeout(&self, command: &str, timeout: Duration) -> Result<ShellOutput, String> {
        validate_shell_command(command)?;
        let mut attempt = 0usize;
        loop {
            let raw = self.transport.appcmd(command, timeout)?;
            let result = parse_appcmd_output(&raw)?;
            if result.success() || !result.output.trim().is_empty() || attempt >= SHELL_RETRIES {
                return Ok(result);
            }
            attempt += 1;
            sleep(scaled_delay(self.config.retry_delay, attempt));
        }
    }

    pub(crate) fn shell_checked(&self, command: &str) -> Result<String, String> {
        self.shell_checked_timeout(command, self.config.command_timeout)
    }

    pub(crate) fn shell_checked_timeout(
        &self,
        command: &str,
        timeout: Duration,
    ) -> Result<String, String> {
        let result = self.shell_timeout(command, timeout)?;
        if result.success() {
            Ok(result.output)
        } else {
            Err(format!(
                "shell command failed (exit {:?}): {}\n{}",
                result.code,
                command,
                result.output.trim()
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Config;
    use std::cell::RefCell;
    use std::rc::Rc;

    #[test]
    fn appcmd_output_with_nul_and_exit_code_is_parsed() {
        let raw = "OKAYThe app with ID: x\0hello\r\nworld\0\0appcmd_exitcode:7\n";
        let parsed = parse_appcmd_output(raw).unwrap();
        assert_eq!(parsed.code, Some(7));
        assert_eq!(parsed.output, "hello\nworld");
    }

    #[test]
    fn the_app_id_segment_is_stripped_only_when_present() {
        let raw = "The app with ID: x\0out\0appcmd_exitcode:0\n";
        let parsed = parse_appcmd_output(raw).unwrap();
        assert_eq!(parsed.code, Some(0));
        assert_eq!(parsed.output, "out");
        let raw = "out\0more\0appcmd_exitcode:-1\n";
        let parsed = parse_appcmd_output(raw).unwrap();
        assert_eq!(parsed.code, Some(-1));
        assert_eq!(parsed.output, "outmore");
    }

    #[test]
    fn a_missing_exit_code_is_none_and_fail_is_an_error() {
        let parsed = parse_appcmd_output("only output").unwrap();
        assert_eq!(parsed.code, None);
        assert_eq!(parsed.output, "only output");
        let parsed = parse_appcmd_output("appcmd_exitcode:bad\n").unwrap();
        assert_eq!(parsed.code, None);
        let error = parse_appcmd_output("FAIL:no service").unwrap_err();
        assert!(error.contains("FAIL") || error.contains("no service"));
        assert!(error.contains("no service"));
    }

    #[test]
    fn empty_output_uses_the_segment_join() {
        let parsed = parse_appcmd_output("The app with ID: x\0\0\0appcmd_exitcode:0\n").unwrap();
        assert_eq!(parsed.code, Some(0));
        assert_eq!(parsed.output, "");
    }

    struct Scripted {
        replies: Rc<RefCell<Vec<Result<String, String>>>>,
        calls: Rc<RefCell<Vec<String>>>,
    }

    impl Transport for Scripted {
        fn appcmd(&self, command: &str, _timeout: Duration) -> Result<String, String> {
            self.calls.borrow_mut().push(command.to_string());
            self.replies.borrow_mut().remove(0)
        }
    }

    fn client(replies: Vec<Result<String, String>>) -> (Tizen3, Rc<RefCell<Vec<String>>>) {
        let calls = Rc::new(RefCell::new(Vec::new()));
        let transport = Scripted {
            replies: Rc::new(RefCell::new(replies)),
            calls: Rc::clone(&calls),
        };
        let config = Config {
            retry_delay: Duration::ZERO,
            ..Config::default()
        };
        (Tizen3::with_transport(transport, config), calls)
    }

    #[test]
    fn an_empty_nonzero_response_is_retried_three_times() {
        let empty_failure = "The app with ID: x\0\0appcmd_exitcode:-1\n".to_string();
        let (client, calls) = client(vec![
            Ok(empty_failure.clone()),
            Ok(empty_failure.clone()),
            Ok(empty_failure.clone()),
            Ok("The app with ID: x\0ok\0appcmd_exitcode:0\n".to_string()),
        ]);
        let result = client.shell("id").unwrap();
        assert_eq!(result.output, "ok");
        assert_eq!(result.code, Some(0));
        assert_eq!(calls.borrow().len(), 4);
    }

    #[test]
    fn the_retry_stops_after_three_retries() {
        let empty_failure = "The app with ID: x\0\0appcmd_exitcode:-1\n".to_string();
        let (client, calls) = client(vec![
            Ok(empty_failure.clone()),
            Ok(empty_failure.clone()),
            Ok(empty_failure.clone()),
            Ok(empty_failure),
        ]);
        let result = client.shell("id").unwrap();
        assert_eq!(result.code, Some(-1));
        assert_eq!(calls.borrow().len(), 4);
    }

    #[test]
    fn non_empty_failure_is_not_retried() {
        let (client, calls) = client(vec![Ok(
            "The app with ID: x\0oops\0appcmd_exitcode:1\n".to_string()
        )]);
        let result = client.shell("id").unwrap();
        assert_eq!(result.code, Some(1));
        assert_eq!(result.output, "oops");
        assert_eq!(calls.borrow().len(), 1);
    }

    #[test]
    fn shell_commands_are_capped() {
        let (client, calls) = client(vec![]);
        let long = "x".repeat(MAX_SHELL_COMMAND + 1);
        let error = client.shell(&long).unwrap_err();
        assert!(error.contains("limit"), "{error}");
        assert!(calls.borrow().is_empty());
        let with_nul = client.shell("a\0b").unwrap_err();
        assert!(with_nul.contains("NUL"), "{with_nul}");
    }
}
