//! Root job runner, device status and the owner shell probe.

use crate::encode::base36;
use crate::{
    JOB_CMD_PATH, JOB_DONE_PREFIX, JOB_END_MARKER, JOB_NEW_PATH, JOB_OUT_PATH, JOB_RC_PREFIX,
    ROOT_SERVICE_SOCKET, ROOT_SERVICE_STATUS, ROOTD_PID_PATH, ROOTINJECT_LOG_NAME, Tizen3,
    first_u64, parse_pid, shell_quote, sleep,
};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const PROBE_COMMAND: &str = r#"id; printf "smack: "; tr "\0" " " < /proc/self/attr/current; echo; printf "uptime: "; cut -d. -f1 /proc/uptime"#;

/// The result of a root job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobOutput {
    /// The job output before the completion marker.
    pub output: String,
    /// The exit code from the `__rc=` line.
    pub code: i32,
}

/// The owner shell identity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Probe {
    /// The first output line, for example `id`.
    pub identity: String,
    /// The Smack label of the owner shell.
    pub smack: String,
    /// The uptime in seconds.
    pub uptime: Option<u64>,
    /// The raw probe output.
    pub output: String,
}

/// The parsed TFR1 root service status file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RootServiceStatus {
    /// The status format version.
    pub version: Option<u32>,
    /// The service user id.
    pub uid: Option<u32>,
    /// The service process id.
    pub pid: Option<u32>,
    /// The service start time in Unix seconds.
    pub started: Option<u64>,
    /// The last service heartbeat in Unix seconds.
    pub heartbeat: Option<u64>,
    /// Whether the root service socket exists.
    pub socket: bool,
    /// The raw status text.
    pub text: String,
}

impl RootServiceStatus {
    /// Parses the status text.
    pub fn parse(text: &str, socket: bool) -> RootServiceStatus {
        let mut status = RootServiceStatus {
            version: None,
            uid: None,
            pid: None,
            started: None,
            heartbeat: None,
            socket,
            text: text.to_string(),
        };
        for line in text.lines() {
            let Some((key, value)) = line.trim().split_once(' ') else {
                continue;
            };
            let value = value.trim();
            match key {
                "version" => status.version = value.parse().ok(),
                "uid" => status.uid = value.parse().ok(),
                "pid" => status.pid = value.parse().ok(),
                "started" => status.started = value.parse().ok(),
                "heartbeat" => status.heartbeat = value.parse().ok(),
                _ => {}
            }
        }
        status
    }

    /// Returns true when the heartbeat is not older than `max_age` seconds.
    pub fn fresh(&self, now: u64, max_age: u64) -> bool {
        self.heartbeat.is_some_and(|heartbeat| {
            heartbeat <= now.saturating_add(2) && now.saturating_sub(heartbeat) <= max_age
        })
    }
}

/// The state of the Tizen 3 root chain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    /// The owner shell identity.
    pub identity: String,
    /// The live rootd pid.
    pub rootd_pid: Option<u32>,
    /// The systemd `--user` unit state.
    pub unit_state: String,
    /// The live watchdog pid.
    pub watchdog_pid: Option<u32>,
    /// The files in `$BASE/hooks`.
    pub hooks: Vec<String>,
    /// The rootd heartbeat Unix time.
    pub rootd_heartbeat: Option<u64>,
    /// The TFR1 root service status, when present.
    pub root_service: Option<RootServiceStatus>,
    /// The last lines of `$BASE/rootinject.log`.
    pub rootinject_log_tail: String,
    /// Non-fatal status warnings.
    pub warnings: Vec<String>,
}

pub(crate) fn build_job_script(script: &str, nonce: &str) -> String {
    let mut text = script.replace("\r\n", "\n");
    if !text.ends_with('\n') {
        text.push('\n');
    }
    text.push_str(&format!(
        "echo \"{JOB_DONE_PREFIX}{nonce}__\"\n{JOB_END_MARKER}\n"
    ));
    text
}

pub(crate) fn parse_job_completion(text: &str, nonce: &str) -> Option<JobOutput> {
    let marker = format!("{JOB_DONE_PREFIX}{nonce}__");
    let index = text.find(&marker)?;
    let after = &text[index + marker.len()..];
    let code = after.lines().find_map(|line| {
        line.trim()
            .strip_prefix(JOB_RC_PREFIX)
            .and_then(|value| value.trim().parse::<i32>().ok())
    })?;
    Some(JobOutput {
        output: text[..index].to_string(),
        code,
    })
}

fn job_nonce() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis())
        .unwrap_or(0);
    let counter = COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("j{}{}", base36(millis), base36(counter as u128))
}

impl Tizen3 {
    /// Probes the owner shell identity, Smack label and uptime.
    pub fn probe(&self) -> Result<Probe, String> {
        let result = self.shell(PROBE_COMMAND)?;
        if !result.success() {
            return Err(format!(
                "probe failed (exit {:?}): {}",
                result.code,
                result.output.trim()
            ));
        }
        let mut identity = String::new();
        let mut smack = String::new();
        let mut uptime = None;
        for line in result.output.lines() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            if let Some(rest) = line.strip_prefix("smack:") {
                smack = rest.trim().to_string();
            } else if let Some(rest) = line.strip_prefix("uptime:") {
                uptime = rest.trim().parse::<u64>().ok();
            } else if identity.is_empty() {
                identity = line.to_string();
            }
        }
        if identity.is_empty() {
            return Err(format!("probe gave no identity: {}", result.output.trim()));
        }
        Ok(Probe {
            identity,
            smack,
            uptime,
            output: result.output,
        })
    }

    /// Runs a root job with the default timeout.
    pub fn job(&self, script: &str) -> Result<JobOutput, String> {
        self.job_timeout(script, self.config.job_timeout)
    }

    /// Runs a root job with `timeout`.
    ///
    /// The script is uploaded to `/tmp/root.cmd.new`, renamed to `/tmp/root.cmd`,
    /// and read back from `/tmp/root.out` until the unique completion marker and
    /// the `__rc=` line arrive.
    pub fn job_timeout(&self, script: &str, timeout: Duration) -> Result<JobOutput, String> {
        let nonce = job_nonce();
        let text = build_job_script(script, &nonce);
        let before = self.shell(&format!("stat -c %s {JOB_OUT_PATH} 2>/dev/null || echo 0"))?;
        let offset = first_u64(&before.output).unwrap_or(0);
        self.push(text.as_bytes(), JOB_NEW_PATH, None)?;
        let moved = self.shell(&format!(
            "mv -f {} {}",
            shell_quote(JOB_NEW_PATH),
            shell_quote(JOB_CMD_PATH)
        ))?;
        if !moved.success() {
            return Err(format!(
                "cannot publish {JOB_CMD_PATH}: {}",
                moved.output.trim()
            ));
        }
        let deadline = Instant::now() + timeout;
        loop {
            let tail = self.shell(&format!(
                "tail -c +{} {JOB_OUT_PATH} 2>/dev/null",
                offset + 1
            ))?;
            if let Some(done) = parse_job_completion(&tail.output, &nonce) {
                return Ok(done);
            }
            let now = Instant::now();
            if now >= deadline {
                return Err(format!(
                    "job timed out after {} ms; output: {}",
                    timeout.as_millis(),
                    tail.output.trim()
                ));
            }
            sleep(
                self.config
                    .job_poll_delay
                    .min(deadline.saturating_duration_since(now)),
            );
        }
    }

    /// Gives the live rootd pid, when present.
    pub fn rootd_pid(&self) -> Result<Option<u32>, String> {
        let result = self.shell(&format!(
            "p=$(cat {ROOTD_PID_PATH} 2>/dev/null); [ -n \"$p\" ] && [ -d /proc/$p ] && echo \"$p\" || true"
        ))?;
        Ok(parse_pid(&result.output))
    }

    /// Waits for a live rootd pid until `timeout`.
    pub fn wait_rootd(&self, timeout: Duration) -> Result<u32, String> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(pid) = self.rootd_pid()? {
                return Ok(pid);
            }
            let now = Instant::now();
            if now >= deadline {
                return Err(format!(
                    "rootd did not come up within {} ms",
                    timeout.as_millis()
                ));
            }
            sleep(
                self.config
                    .poll_delay
                    .min(deadline.saturating_duration_since(now)),
            );
        }
    }

    /// Gives the rootd heartbeat Unix time from `$BASE/rootd.beat`.
    pub fn rootd_heartbeat(&self) -> Result<Option<u64>, String> {
        let result = self.shell(&format!(
            "cat {} 2>/dev/null || true",
            shell_quote(&self.config.heartbeat_path())
        ))?;
        Ok(first_u64(&result.output))
    }

    /// Gives the systemd `--user` unit state.
    pub fn unit_state(&self) -> Result<String, String> {
        let result = self.shell(&format!(
            "systemctl --user is-active {} 2>/dev/null",
            self.config.unit_name
        ))?;
        let state = result.output.trim();
        Ok(if state.is_empty() {
            "unknown".to_string()
        } else {
            state.to_string()
        })
    }

    pub(crate) fn stop_strays(&self) -> Result<(), String> {
        let command = r#"for p in $(ls -l /proc/[0-9]*/fd/0 2>/dev/null | awk '/rootinject\.sh/{split($9,a,"/"); print a[3]}'); do kill "$p" 2>/dev/null; done; true"#;
        let _ = self.shell(command)?;
        Ok(())
    }

    /// Reads the current chain state.
    pub fn status(&self) -> Result<Status, String> {
        let id = self.shell("id")?;
        let identity = id.output.trim().to_string();
        let rootd_pid = self.rootd_pid()?;
        let unit_state = self.unit_state()?;
        let watchdog = self.shell(&format!(
            "p=$(cat {} 2>/dev/null); [ -n \"$p\" ] && [ -d /proc/$p ] && echo \"$p\" || true",
            shell_quote(&format!("{}/rootinject.pid", self.config.base))
        ))?;
        let watchdog_pid = parse_pid(&watchdog.output);
        let hooks = self.list(&self.config.hooks_dir())?;
        let rootd_heartbeat = self.rootd_heartbeat()?;
        let log = self.shell(&format!(
            "tail -3 {} 2>/dev/null || true",
            shell_quote(&format!("{}/{ROOTINJECT_LOG_NAME}", self.config.base))
        ));
        let rootinject_log_tail = log
            .map(|result| result.output.trim_end().to_string())
            .unwrap_or_default();
        let mut warnings = Vec::new();
        let root_service = self.read_root_service_status(rootd_pid.is_some(), &mut warnings)?;
        Ok(Status {
            identity,
            rootd_pid,
            unit_state,
            watchdog_pid,
            hooks,
            rootd_heartbeat,
            root_service,
            rootinject_log_tail,
            warnings,
        })
    }

    fn read_root_service_status(
        &self,
        via_root: bool,
        warnings: &mut Vec<String>,
    ) -> Result<Option<RootServiceStatus>, String> {
        let script = format!(
            "if [ -S {} ]; then echo socket=yes; else echo socket=no; fi\ncat {} 2>/dev/null || true",
            shell_quote(ROOT_SERVICE_SOCKET),
            shell_quote(ROOT_SERVICE_STATUS)
        );
        let text = if via_root {
            match self.job_timeout(&script, Duration::from_secs(8)) {
                Ok(output) => output.output,
                Err(error) => {
                    warnings.push(format!(
                        "root service status through a root job failed: {error}"
                    ));
                    self.shell(&script)?.output
                }
            }
        } else {
            self.shell(&script)?.output
        };
        let mut socket = false;
        let mut rest = String::new();
        for line in text.lines() {
            match line.trim() {
                "socket=yes" => socket = true,
                "socket=no" => {}
                _ => {
                    rest.push_str(line);
                    rest.push('\n');
                }
            }
        }
        if !socket && rest.trim().is_empty() {
            return Ok(None);
        }
        Ok(Some(RootServiceStatus::parse(&rest, socket)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_job_script_is_framed_with_the_marker_and_end() {
        let text = build_job_script("echo hi", "jabc");
        assert!(text.ends_with("echo \"__done_jabc__\"\n#END\n"), "{text:?}");
        assert!(text.starts_with("echo hi\n"));
        let revised = build_job_script("echo hi\r\necho two", "j1");
        assert!(!revised.contains('\r'));
        assert!(revised.contains("echo hi\necho two\n"));
    }

    #[test]
    fn job_completion_parses_output_and_rc() {
        let text = "hello\nworld\n__done_jabc__\n__rc=7\n";
        let done = parse_job_completion(text, "jabc").unwrap();
        assert_eq!(done.output, "hello\nworld\n");
        assert_eq!(done.code, 7);
        assert!(parse_job_completion("hello\n__done_jabc__\n", "jabc").is_none());
        assert!(parse_job_completion("hello\n", "jabc").is_none());
        let negative = parse_job_completion("__done_j1__\n__rc=-1\nextra\n", "j1").unwrap();
        assert_eq!(negative.code, -1);
        assert!(negative.output.is_empty());
    }

    #[test]
    fn root_service_status_parses_and_checks_the_heartbeat() {
        let status = RootServiceStatus::parse(
            "version 1\nuid 0\npid 123\nstarted 100\nheartbeat 105\n",
            true,
        );
        assert_eq!(status.version, Some(1));
        assert_eq!(status.uid, Some(0));
        assert_eq!(status.pid, Some(123));
        assert_eq!(status.started, Some(100));
        assert_eq!(status.heartbeat, Some(105));
        assert!(status.socket);
        assert!(status.fresh(120, 15));
        assert!(!status.fresh(121, 15));
        assert!(!status.fresh(102, 15));
    }
}
