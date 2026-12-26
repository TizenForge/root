//! Installation and teardown of the persistent Tizen 3 root chain.

use crate::scripts::Scripts;
use crate::transfer::PushOutcome;
use crate::{
    Config, ROOT_SERVICE_SOCKET, ROOT_SERVICE_STATUS, ROOTINJECT_LOG_NAME, Tizen3, shell_quote,
    sleep,
};
use std::path::Path;
use std::time::{Duration, Instant};
use tizenforge_root_reconcile::{DEFAULT_SOCKET as RECONCILE_SOCKET, DONE_MARKER, EXPECTED_MARKER};

/// The asset files that the boot hook needs.
pub const REQUIRED_ASSET_FILES: &[&str] = &["tfhost", "libtizenforge_root_service.so"];

/// One asset file to install in the asset folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssetFile {
    /// The file name inside the asset folder.
    pub name: String,
    /// The file bytes.
    pub data: Vec<u8>,
    /// The file mode bits.
    pub mode: u32,
}

impl AssetFile {
    /// Gives an asset file with mode `0755`.
    pub fn new(name: impl Into<String>, data: impl Into<Vec<u8>>) -> AssetFile {
        AssetFile {
            name: name.into(),
            data: data.into(),
            mode: 0o755,
        }
    }

    /// Sets the file mode.
    pub fn with_mode(mut self, mode: u32) -> AssetFile {
        self.mode = mode;
        self
    }

    /// Reads a local file into an asset file.
    pub fn from_file(
        path: impl AsRef<Path>,
        name: impl Into<String>,
        mode: u32,
    ) -> Result<AssetFile, String> {
        let path = path.as_ref();
        let data = std::fs::read(path)
            .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
        Ok(AssetFile {
            name: name.into(),
            data,
            mode,
        })
    }
}

/// The result of `install_root_chain`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallReport {
    /// The live rootd pid.
    pub rootd_pid: u32,
    /// The systemd `--user` unit state.
    pub unit_state: String,
    /// The files in `$BASE/hooks`.
    pub hooks: Vec<String>,
    /// The total asset bytes uploaded.
    pub assets_written: u64,
    /// The asset files skipped as unchanged.
    pub assets_unchanged: usize,
    /// Whether the TFR1 root service became ready, when a wait was requested.
    pub service_ready: Option<bool>,
    /// Non-fatal warnings.
    pub warnings: Vec<String>,
}

/// The result of `teardown`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TeardownReport {
    /// The rootd pid that was live before the teardown.
    pub rootd_pid: Option<u32>,
    /// Non-fatal warnings.
    pub warnings: Vec<String>,
}

const OLD_ROOTD_JOB_TEMPLATE: &str = r##"STATUS=@STATUS@
sp=$(awk '/^pid /{print $2; exit}' "$STATUS" 2>/dev/null)
if [ -n "$sp" ]; then kill -9 "$sp" 2>/dev/null; fi
if [ -d @ASSET_DIR@ ]; then
  for asset in @ASSET_DIR@/*; do
    [ -f "$asset" ] || continue
    i=0
    while [ $i -lt 4 ]; do
      umount "$asset" 2>/dev/null || break
      i=$((i+1))
    done
  done
fi
i=0
while [ $i -lt 8 ]; do
  umount @ASSET_DIR@ 2>/dev/null || break
  i=$((i+1))
done
kill -9 @PID@ 2>/dev/null
sleep 1
rm -f /tmp/rootd.pid
echo killed
"##;

const TEARDOWN_JOB_TEMPLATE: &str = r##"STATUS=@STATUS@
sp=$(awk '/^pid /{print $2; exit}' "$STATUS" 2>/dev/null)
if [ -n "$sp" ]; then kill -9 "$sp" 2>/dev/null; fi
if [ -d @ASSET_DIR@ ]; then
  for asset in @ASSET_DIR@/*; do
    [ -f "$asset" ] || continue
    i=0
    while [ $i -lt 4 ]; do
      umount "$asset" 2>/dev/null || break
      i=$((i+1))
    done
  done
fi
i=0
while [ $i -lt 8 ]; do
  umount @ASSET_DIR@ 2>/dev/null || break
  i=$((i+1))
done
rm -f @SOCKET@ @RECONCILE_SOCKET@ @EXPECTED@ @DONE@
rm -f @STATUS@
rm -f @HOOK@ @ROOTD@ @ROOTINJECT@ @WATCHDOG_PID@ @LOG@ @HEARTBEAT@
rm -rf @ASSET_DIR@
kill -9 @PID@ 2>/dev/null
sleep 1
rm -f /tmp/rootd.pid
echo tidied
"##;

const WAIT_SERVICE_TEMPLATE: &str = r##"i=0
while [ $i -lt @SECONDS@ ]; do
  sp=$(awk '/^pid /{print $2; exit}' @STATUS@ 2>/dev/null)
  if [ -S @SOCKET@ ] && [ -n "$sp" ] && [ -d /proc/$sp ]; then
    echo ready
    exit 0
  fi
  sleep 1
  i=$((i+1))
done
echo timeout
exit 1
"##;

fn validate_assets(files: &[AssetFile]) -> Result<(), String> {
    let mut names = std::collections::BTreeSet::new();
    for file in files {
        let name = file.name.as_str();
        if name.is_empty()
            || name == "."
            || name == ".."
            || name.contains('/')
            || name.contains('\0')
            || !name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
        {
            return Err(format!("invalid asset file name: {name:?}"));
        }
        if !names.insert(name) {
            return Err(format!("duplicate asset file: {name}"));
        }
    }
    for required in REQUIRED_ASSET_FILES {
        if !names.contains(required) {
            return Err(format!("the assets are missing {required}"));
        }
    }
    if let Some(file) = files.iter().find(|file| file.name == "tfhost")
        && file.mode & 0o111 == 0
    {
        return Err("the assets tfhost must be executable".to_string());
    }
    Ok(())
}

fn old_rootd_job(pid: u32, asset_dir: &str) -> String {
    OLD_ROOTD_JOB_TEMPLATE
        .replace("@STATUS@", &shell_quote(ROOT_SERVICE_STATUS))
        .replace("@ASSET_DIR@", &shell_quote(asset_dir))
        .replace("@PID@", &pid.to_string())
}

fn teardown_job(config: &Config, pid: u32) -> String {
    TEARDOWN_JOB_TEMPLATE
        .replace("@STATUS@", &shell_quote(ROOT_SERVICE_STATUS))
        .replace("@ASSET_DIR@", &shell_quote(&config.asset_dir))
        .replace("@SOCKET@", &shell_quote(ROOT_SERVICE_SOCKET))
        .replace("@RECONCILE_SOCKET@", &shell_quote(RECONCILE_SOCKET))
        .replace("@EXPECTED@", &shell_quote(EXPECTED_MARKER))
        .replace("@DONE@", &shell_quote(DONE_MARKER))
        .replace("@HOOK@", &shell_quote(&config.hook_path()))
        .replace("@ROOTD@", &shell_quote(&config.rootd_path()))
        .replace("@ROOTINJECT@", &shell_quote(&config.rootinject_path()))
        .replace(
            "@WATCHDOG_PID@",
            &shell_quote(&format!("{}/rootinject.pid", config.base)),
        )
        .replace(
            "@LOG@",
            &shell_quote(&format!("{}/{}", config.base, ROOTINJECT_LOG_NAME)),
        )
        .replace("@HEARTBEAT@", &shell_quote(&config.heartbeat_path()))
        .replace("@PID@", &pid.to_string())
}

fn wait_service_script(timeout: Duration) -> String {
    let seconds = timeout.as_secs().max(1);
    WAIT_SERVICE_TEMPLATE
        .replace("@SECONDS@", &seconds.to_string())
        .replace("@STATUS@", &shell_quote(ROOT_SERVICE_STATUS))
        .replace("@SOCKET@", &shell_quote(ROOT_SERVICE_SOCKET))
}

impl Tizen3 {
    /// Waits until the TFR1 root service socket and process are present.
    ///
    /// The check runs as a root job through rootd. It returns `Ok(false)` when
    /// the timeout expires.
    pub fn wait_root_service(&self, timeout: Duration) -> Result<bool, String> {
        let script = wait_service_script(timeout);
        let job = self.job_timeout(&script, timeout.saturating_add(Duration::from_secs(10)))?;
        Ok(job.code == 0 && job.output.contains("ready"))
    }

    /// Installs the watchdog, `rootd`, the boot hook and the TFR1 assets.
    ///
    /// The assets must contain [`REQUIRED_ASSET_FILES`]. Existing root-owned
    /// chain scripts are replaced through a root job when rootd is live.
    pub fn install_root_chain(&self, asset_files: &[AssetFile]) -> Result<InstallReport, String> {
        validate_assets(asset_files)?;
        let probe = self.probe()?;
        let identity_ok = probe
            .identity
            .split_whitespace()
            .any(|part| part.starts_with("uid=") && part.contains('('));
        if !identity_ok {
            return Err(format!(
                "the SDB owner shell is unavailable (got: {})",
                probe.identity
            ));
        }
        let mut warnings = Vec::new();
        let scripts = Scripts::from_config(&self.config);
        let hooks_dir = self.config.hooks_dir();
        self.shell_checked(&format!("mkdir -p {}", shell_quote(&hooks_dir)))?;
        self.install_script(&self.config.rootd_path(), scripts.rootd_sh.as_bytes())?;
        self.install_script(
            &self.config.rootinject_path(),
            scripts.rootinject_sh.as_bytes(),
        )?;

        let unit_path = self.config.unit_path();
        let unit_link = self.config.unit_link_path();
        let wants_dir = format!("{}/default.target.wants", self.config.unit_dir);
        self.shell_checked(&format!("mkdir -p {}", shell_quote(&wants_dir)))?;
        self.push(
            scripts.rootinject_service.as_bytes(),
            &unit_path,
            Some(0o644),
        )?;
        self.shell_checked(&format!(
            "ln -sf {} {}",
            shell_quote(&format!("../{}", self.config.unit_name)),
            shell_quote(&unit_link)
        ))?;

        self.shell(&format!(
            "systemctl --user stop {} 2>/dev/null",
            self.config.unit_name
        ))?;
        self.stop_strays()?;
        sleep(self.config.step_delay);

        if let Some(pid) = self.rootd_pid()? {
            let script = old_rootd_job(pid, &self.config.asset_dir);
            let output = self.job_timeout(&script, Duration::from_secs(20))?;
            if !output.output.contains("killed") {
                warnings.push("the old rootd did not confirm the kill".to_string());
            }
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                if self.rootd_pid()?.is_none() {
                    break;
                }
                if Instant::now() >= deadline {
                    return Err(format!("the old rootd pid {pid} is still alive"));
                }
                sleep(self.config.poll_delay);
            }
        }

        self.shell_checked(&format!("mkdir -p {}", shell_quote(&self.config.asset_dir)))?;
        let mut assets_written = 0u64;
        let mut assets_unchanged = 0usize;
        for file in asset_files {
            let path = format!("{}/{}", self.config.asset_dir, file.name);
            match self.push_if_changed(&file.data, &path, Some(file.mode))? {
                PushOutcome::Written(size) => assets_written += size,
                PushOutcome::Unchanged => assets_unchanged += 1,
            }
        }

        let hook_path = self.config.hook_path();
        self.push(scripts.hook.as_bytes(), &hook_path, Some(0o755))?;

        let heartbeat = self.config.heartbeat_path();
        self.shell_checked(&format!(
            "[ -s {0} ] || {{ echo 0 > {0}; chsmack -a User {0} 2>/dev/null; }}",
            shell_quote(&heartbeat)
        ))?;

        self.shell("systemctl --user daemon-reload 2>/dev/null")?;
        let started = self.shell(&format!("systemctl --user start {}", self.config.unit_name))?;
        if !started.success() {
            return Err(format!(
                "systemctl --user start failed: {}",
                started.output.trim()
            ));
        }

        let rootd_pid = self.wait_rootd(self.config.rootd_timeout)?;
        let unit_state = self.unit_state()?;
        let hooks = self.list(&hooks_dir).unwrap_or_default();
        let service_ready =
            self.config
                .service_timeout
                .map(|timeout| match self.wait_root_service(timeout) {
                    Ok(ready) => ready,
                    Err(error) => {
                        warnings.push(format!("cannot verify the root service: {error}"));
                        false
                    }
                });
        if service_ready == Some(false) {
            warnings.push("the TFR1 root service did not become ready".to_string());
        }
        Ok(InstallReport {
            rootd_pid,
            unit_state,
            hooks,
            assets_written,
            assets_unchanged,
            service_ready,
            warnings,
        })
    }

    /// Stops the watchdog, rootd and the root service and removes the chain files.
    ///
    /// Only the TizenForge hook `$BASE/hooks/<hook_name>` is removed. Other hooks
    /// in `$BASE/hooks` stay in place.
    pub fn teardown(&self) -> Result<TeardownReport, String> {
        let mut warnings = Vec::new();
        self.shell(&format!(
            "systemctl --user disable --now {} 2>/dev/null",
            self.config.unit_name
        ))?;
        self.stop_strays()?;
        let rootd_pid = self.rootd_pid()?;
        if let Some(pid) = rootd_pid {
            let script = teardown_job(&self.config, pid);
            let output = self.job_timeout(&script, Duration::from_secs(30))?;
            if !output.output.contains("tidied") {
                warnings.push("the root teardown job did not confirm the cleanup".to_string());
            }
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                if self.rootd_pid()?.is_none() {
                    break;
                }
                if Instant::now() >= deadline {
                    warnings.push(format!("rootd pid {pid} is still alive"));
                    break;
                }
                sleep(self.config.poll_delay);
            }
        }
        let targets = [
            self.config.hook_path(),
            self.config.unit_path(),
            self.config.unit_link_path(),
            format!("{}/rootinject.pid", self.config.base),
            self.config.rootd_path(),
            self.config.rootinject_path(),
            self.config.heartbeat_path(),
            format!("{}/{}", self.config.base, ROOTINJECT_LOG_NAME),
            ROOT_SERVICE_STATUS.to_string(),
        ];
        let list = targets
            .iter()
            .map(|path| shell_quote(path))
            .collect::<Vec<_>>()
            .join(" ");
        let cleanup = format!(
            "umount {} 2>/dev/null || true; rm -f {list}; rm -rf {}; systemctl --user daemon-reload 2>/dev/null || true",
            shell_quote(&self.config.asset_dir),
            shell_quote(&self.config.asset_dir)
        );
        let cleaned = self.shell(&cleanup)?;
        if !cleaned.success() {
            warnings.push(format!(
                "some chain files could not be removed: {}",
                cleaned.output.trim()
            ));
        }
        self.shell(&format!(
            "rm -f {} {} 2>/dev/null || true",
            shell_quote(ROOT_SERVICE_SOCKET),
            shell_quote(RECONCILE_SOCKET)
        ))?;
        Ok(TeardownReport {
            rootd_pid,
            warnings,
        })
    }

    fn install_script(&self, path: &str, content: &[u8]) -> Result<(), String> {
        let new_path = format!("{path}.new");
        self.push(content, &new_path, None)?;
        self.shell(&format!(
            "chmod 755 {} && mv -f {} {}",
            shell_quote(&new_path),
            shell_quote(&new_path),
            shell_quote(path)
        ))?;
        let expected = crate::encode::md5_hex(content);
        let actual = self.remote_md5(path)?;
        if actual
            .as_deref()
            .is_some_and(|digest| digest.eq_ignore_ascii_case(&expected))
        {
            return Ok(());
        }
        if self.rootd_pid()?.is_none() {
            return Err(format!(
                "cannot replace {path}: the file is root-owned and rootd is down"
            ));
        }
        let script = format!(
            "chmod 755 {new}\nmv -f {new} {dest}\nmd5sum {dest}\necho swapped",
            new = shell_quote(&new_path),
            dest = shell_quote(path)
        );
        let output = self.job_timeout(&script, Duration::from_secs(20))?;
        if !output.output.contains("swapped") {
            return Err(format!(
                "the root swap of {path} failed: {}",
                output.output.trim()
            ));
        }
        Ok(())
    }

    fn remote_md5(&self, path: &str) -> Result<Option<String>, String> {
        let result = self.shell(&format!("md5sum {} 2>/dev/null || true", shell_quote(path)))?;
        Ok(crate::transfer::first_hex32(&result.output).map(str::to_string))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scripts::tizenforge_hook;

    #[test]
    fn required_asset_files_are_checked() {
        let host = AssetFile::new("tfhost", b"host".to_vec());
        let library = AssetFile::new("libtizenforge_root_service.so", b"lib".to_vec());
        assert!(validate_assets(&[host.clone(), library.clone()]).is_ok());
        assert!(validate_assets(std::slice::from_ref(&library)).is_err());
        assert!(validate_assets(std::slice::from_ref(&host)).is_err());
        let duplicate = validate_assets(&[host.clone(), library.clone(), host.clone()]);
        assert!(duplicate.unwrap_err().contains("duplicate"));
        let bad_name = AssetFile::new("../escape", b"x".to_vec());
        assert!(validate_assets(&[bad_name, host.clone(), library.clone()]).is_err());
        let not_executable = AssetFile::new("tfhost", b"host".to_vec()).with_mode(0o644);
        assert!(validate_assets(&[not_executable, library]).is_err());
    }

    #[test]
    fn teardown_job_removes_only_the_named_hook_and_unmounts() {
        let config = Config {
            base: "/opt/usr/home/owner".to_string(),
            asset_dir: "/opt/usr/home/owner/tizenforge-root".to_string(),
            ..Config::default()
        };
        let script = teardown_job(&config, 4242);
        assert!(script.contains("umount '/opt/usr/home/owner/tizenforge-root'"));
        assert!(script.contains("for asset in '/opt/usr/home/owner/tizenforge-root'/*; do"));
        assert!(script.contains("umount \"$asset\""));
        assert!(script.contains("rm -f '/opt/usr/home/owner/hooks/50-tizenforge.sh'"));
        assert!(script.contains("rm -rf '/opt/usr/home/owner/tizenforge-root'"));
        assert!(script.contains("kill -9 4242"));
        assert!(script.contains(&format!("rm -f '{ROOT_SERVICE_STATUS}'")));
        assert!(script.contains("echo tidied"));
        assert!(!script.contains("hooks/*"));
        assert!(!script.contains("rm -rf '/opt/usr/home/owner/hooks'"));
    }

    #[test]
    fn the_wait_service_script_checks_the_socket_and_status() {
        let script = wait_service_script(Duration::from_secs(5));
        assert!(script.contains("-lt 5"));
        assert!(script.contains(ROOT_SERVICE_SOCKET));
        assert!(script.contains(ROOT_SERVICE_STATUS));
        assert!(script.contains("echo ready"));
        assert!(script.contains("echo timeout"));
    }

    #[test]
    fn the_hook_keeps_the_service_markers() {
        let hook = tizenforge_hook("/opt/usr/home/owner", "/opt/usr/home/owner/tizenforge-root");
        assert!(hook.contains(EXPECTED_MARKER));
        assert!(hook.contains(DONE_MARKER));
    }
}
