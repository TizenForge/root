//! Host-side Tizen 3 root bootstrap chain.
//!
//! This crate runs on the PC. It speaks to the unprivileged SDB `appcmd` owner shell
//! (`appcmd:runapp:x; <command>`), transfers files in base64 chunks, runs scripts as
//! root through the `rootd` job runner, and installs or removes the persistent
//! systemd `--user` unit and the TizenForge boot hook.
//!
//! # Chain
//!
//! - `/home/owner/.config/systemd/user/rootinject.service` starts
//!   `sh < /opt/usr/home/owner/rootinject.sh` as the owner user in the Smack `User`
//!   label. The watchdog injects `rootd.sh` through the `jpmsd` D-Bus method
//!   `ExecuteUserShell` and checks the `rootd.beat` heartbeat.
//! - `/opt/usr/home/owner/rootd.sh` runs jobs from `/tmp/root.cmd` (last line `#END`)
//!   and runs the boot hooks in `/opt/usr/home/owner/hooks/*.sh` through stdin as
//!   uid 0.
//! - `/opt/usr/home/owner/hooks/50-tizenforge.sh` writes
//!   `/run/tizenforge-reconcile.expected`, removes a stale
//!   `/run/tizenforge-reconcile.done`, bind-mounts the payload folder read-only on
//!   itself for UEP, and runs the TFR1 root service in a restart loop.
//!
//! # Expected payload files
//!
//! The payload folder defaults to `/opt/usr/home/owner/tizenforge-root` and must
//! contain these files:
//!
//! - `tfhost`: the native Tizen 3 host executable, mode `0755`.
//! - `libtizenforge_root_service.so`: the TFR1 root service library.
//! - Optional `run-tfhost`: a wrapper that receives the same arguments as `tfhost`.
//!   The hook uses it, or `$TIZENFORGE_TFHOST`, when the host is a shared-object-only
//!   build. Extra shared libraries that the payload needs go into the same folder.
//!
//! The hook calls:
//!
//! ```text
//! $PAYLOAD/tfhost --library $PAYLOAD/libtizenforge_root_service.so --base-dir $PAYLOAD \
//!     --data-dir $BASE/tizenforge-root-data -- /run/tizenforge-root.sock
//! ```
//!
//! The root service keeps its own `/run/tizenforge-root.sock` socket and
//! `/opt/usr/home/owner/share/tizenforge-root.status` status file. The service
//! runs the boot reconcile pass and writes `/run/tizenforge-reconcile.done`, so the
//! hook does not call the reconcile socket.
//!
//! # License
//!
//! The Tizen 3 root chain and the `appcmd` behaviour adapt `tizen3-root`
//! (<https://github.com/HFedorovskyi/tizen3-root>), under the MIT License,
//! Copyright (c) 2026 HFedorovskyi. See `LICENSE-tizen3-root`.

mod chain;
mod encode;
mod job;
mod scripts;
#[cfg(test)]
mod test_support;
#[cfg(test)]
mod tests;
mod transfer;
mod transport;

use std::time::Duration;

pub use chain::{InstallReport, PayloadFile, REQUIRED_PAYLOAD_FILES, TeardownReport};
pub use encode::{base64_decode, base64_encode};
pub use job::{JobOutput, Probe, RootServiceStatus, Status};
pub use scripts::{Scripts, rootd_script, rootinject_script, rootinject_unit, tizenforge_hook};
pub use transfer::{PushOutcome, RemoteStat};
pub use transport::{ShellOutput, Transport, parse_appcmd_output};

/// The default owner home folder on Tizen 3.
pub const DEFAULT_BASE: &str = "/opt/usr/home/owner";
/// The default systemd `--user` unit folder.
pub const DEFAULT_UNIT_DIR: &str = "/home/owner/.config/systemd/user";
/// The default systemd `--user` unit name.
pub const DEFAULT_UNIT_NAME: &str = "rootinject.service";
/// The default TizenForge boot hook name in `$BASE/hooks`.
pub const DEFAULT_HOOK_NAME: &str = "50-tizenforge.sh";
/// The default payload folder.
pub const DEFAULT_PAYLOAD_DIR: &str = "/opt/usr/home/owner/tizenforge-root";
/// The TFR1 root service socket.
pub const ROOT_SERVICE_SOCKET: &str = "/run/tizenforge-root.sock";
/// The TFR1 root service status file.
pub const ROOT_SERVICE_STATUS: &str = "/opt/usr/home/owner/share/tizenforge-root.status";
/// The default SDB host.
pub const DEFAULT_HOST: &str = "127.0.0.1";
/// The default SDB port.
pub const DEFAULT_PORT: u16 = 26101;
/// The SDB `appcmd` service prefix.
pub const APPCMD_PREFIX: &str = "appcmd:runapp:x; ";
/// The maximum shell command length in bytes.
pub const MAX_SHELL_COMMAND: usize = 4096;
/// The base64 characters per push chunk.
pub const PUSH_CHUNK_CHARS: usize = 3500;
/// The number of chunks between transfer pauses.
pub const PUSH_PAUSE_EVERY: usize = 25;
/// The last line of a job file.
pub const JOB_END_MARKER: &str = "#END";
/// The job completion marker prefix.
pub const JOB_DONE_PREFIX: &str = "__done_";
/// The job exit code line prefix in `/tmp/root.out`.
pub const JOB_RC_PREFIX: &str = "__rc=";
/// The job script path.
pub const JOB_CMD_PATH: &str = "/tmp/root.cmd";
/// The upload path that is renamed to [`JOB_CMD_PATH`].
pub const JOB_NEW_PATH: &str = "/tmp/root.cmd.new";
/// The job file path while rootd runs it.
pub const JOB_RUN_PATH: &str = "/tmp/root.job";
/// The job output path.
pub const JOB_OUT_PATH: &str = "/tmp/root.out";
/// The rootd pid file.
pub const ROOTD_PID_PATH: &str = "/tmp/rootd.pid";
/// The rootd heartbeat file name in `$BASE`.
pub const ROOTD_HEARTBEAT_NAME: &str = "rootd.beat";
/// The watchdog pid file name in `$BASE`.
pub const ROOTINJECT_PID_NAME: &str = "rootinject.pid";
/// The watchdog log file name in `$BASE`.
pub const ROOTINJECT_LOG_NAME: &str = "rootinject.log";
/// The root service data folder name in `$BASE`.
pub const ROOT_SERVICE_DATA_NAME: &str = "tizenforge-root-data";

/// The options of a Tizen 3 connection and the generated chain.
#[derive(Debug, Clone)]
pub struct Config {
    /// The TV SDB host.
    pub host: String,
    /// The TV SDB port.
    pub port: u16,
    /// The owner base folder, `/opt/usr/home/owner`.
    pub base: String,
    /// The systemd `--user` unit folder.
    pub unit_dir: String,
    /// The watchdog unit name.
    pub unit_name: String,
    /// The TizenForge boot hook name in `$BASE/hooks`.
    pub hook_name: String,
    /// The payload folder with `tfhost` and `libtizenforge_root_service.so`.
    pub payload_dir: String,
    /// The timeout of one appcmd shell command.
    pub command_timeout: Duration,
    /// The default timeout of a root job.
    pub job_timeout: Duration,
    /// The timeout while waiting for rootd.
    pub rootd_timeout: Duration,
    /// The timeout while waiting for the TFR1 root service. `None` skips the wait.
    pub service_timeout: Option<Duration>,
    /// The delay between rootd pid polls.
    pub poll_delay: Duration,
    /// The delay between root job output polls.
    pub job_poll_delay: Duration,
    /// The base retry delay of the appcmd shell and transfer retries.
    pub retry_delay: Duration,
    /// The pause after every [`PUSH_PAUSE_EVERY`] chunks.
    pub chunk_pause: Duration,
    /// A delay after service or process state changes.
    pub step_delay: Duration,
}

impl Default for Config {
    fn default() -> Config {
        Config {
            host: DEFAULT_HOST.to_string(),
            port: DEFAULT_PORT,
            base: DEFAULT_BASE.to_string(),
            unit_dir: DEFAULT_UNIT_DIR.to_string(),
            unit_name: DEFAULT_UNIT_NAME.to_string(),
            hook_name: DEFAULT_HOOK_NAME.to_string(),
            payload_dir: DEFAULT_PAYLOAD_DIR.to_string(),
            command_timeout: Duration::from_secs(25),
            job_timeout: Duration::from_secs(60),
            rootd_timeout: Duration::from_secs(40),
            service_timeout: Some(Duration::from_secs(20)),
            poll_delay: Duration::from_millis(500),
            job_poll_delay: Duration::from_millis(700),
            retry_delay: Duration::from_millis(250),
            chunk_pause: Duration::from_millis(60),
            step_delay: Duration::from_millis(500),
        }
    }
}

impl Config {
    /// Gives a configuration with the given SDB host and port.
    pub fn new(host: impl Into<String>, port: u16) -> Config {
        Config {
            host: host.into(),
            port,
            ..Config::default()
        }
    }

    /// Gives the unit file path.
    pub fn unit_path(&self) -> String {
        format!("{}/{}", self.unit_dir, self.unit_name)
    }

    /// Gives the enabled unit symlink path.
    pub fn unit_link_path(&self) -> String {
        format!("{}/default.target.wants/{}", self.unit_dir, self.unit_name)
    }

    /// Gives the boot hook path.
    pub fn hook_path(&self) -> String {
        format!("{}/hooks/{}", self.base, self.hook_name)
    }

    /// Gives the hooks folder.
    pub fn hooks_dir(&self) -> String {
        format!("{}/hooks", self.base)
    }

    /// Gives the rootd script path.
    pub fn rootd_path(&self) -> String {
        format!("{}/rootd.sh", self.base)
    }

    /// Gives the watchdog script path.
    pub fn rootinject_path(&self) -> String {
        format!("{}/rootinject.sh", self.base)
    }

    /// Gives the rootd heartbeat path.
    pub fn heartbeat_path(&self) -> String {
        format!("{}/{}", self.base, ROOTD_HEARTBEAT_NAME)
    }
}

/// A Tizen 3 connection and the root chain operations.
pub struct Tizen3 {
    pub(crate) config: Config,
    pub(crate) transport: Box<dyn Transport>,
}

impl Tizen3 {
    /// Uses a custom shell transport.
    pub fn with_transport(transport: impl Transport + 'static, config: Config) -> Tizen3 {
        Tizen3 {
            config,
            transport: Box::new(transport),
        }
    }

    /// Gives the configuration.
    pub fn config(&self) -> &Config {
        &self.config
    }

    /// Gives the shell transport.
    pub fn transport(&self) -> &dyn Transport {
        self.transport.as_ref()
    }
}

pub(crate) fn sleep(duration: Duration) {
    if !duration.is_zero() {
        std::thread::sleep(duration);
    }
}

pub(crate) fn scaled_delay(delay: Duration, factor: usize) -> Duration {
    delay.saturating_mul(u32::try_from(factor).unwrap_or(u32::MAX))
}

pub(crate) fn shell_quote(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('\'');
    for ch in value.chars() {
        if ch == '\'' {
            out.push_str("'\\''");
        } else {
            out.push(ch);
        }
    }
    out.push('\'');
    out
}

pub(crate) fn parse_pid(text: &str) -> Option<u32> {
    text.lines().find_map(|line| {
        let line = line.trim();
        line.parse::<u32>().ok().filter(|pid| *pid > 0)
    })
}

pub(crate) fn first_u64(text: &str) -> Option<u64> {
    let bytes = text.as_bytes();
    let mut start = None;
    for (index, byte) in bytes.iter().enumerate() {
        if byte.is_ascii_digit() {
            start.get_or_insert(index);
        } else if let Some(begin) = start.take()
            && let Ok(value) = text[begin..index].parse()
        {
            return Some(value);
        }
    }
    start.and_then(|begin| text[begin..].parse().ok())
}
