//! Bootstrap methods and the boot hook of TizenForge Root.

use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};
use tizenforge_root_core::bootstrap::{Runtime, archive_host_deps, archive_host_runtime_config};
use tizenforge_root_core::service;

/// A string in the hook that tells the hook of this tool apart from the vendor script and other hooks.
pub const HOOK_MARKER: &str = "TIZENFORGE-ROOT-HOOK";
/// The default directory that the hook fills with the service payload.
pub const ROOT_DIR: &str = "/opt/etc/tizenforge-root";
/// The default hook path.
pub const HOOK_PATH: &str = "/opt/etc/parseinfo.sh";
/// The backup file name in the app data folder.
pub const BACKUP_NAME: &str = "tizenforge-parseinfo.sh.vendor";
/// The request file of the hidden install app.
pub const INSTALL_REQUEST: &str = "root-install.request";
/// The status file of the hidden install app.
pub const INSTALL_STATUS: &str = "root-install.status";

/// The paths that the hook and the bootstrap use.
#[derive(Debug, Clone)]
pub struct Paths {
    /// The installed package folder, for example `/opt/usr/apps/io.github.tizenforge.root`.
    pub package_root: PathBuf,
    /// The data folder of the package.
    pub data_dir: PathBuf,
    /// The vendor script and its replacement.
    pub hook_path: PathBuf,
    /// The directory that the hook fills with the service payload.
    pub root_dir: PathBuf,
    /// The saved vendor script.
    pub backup_path: PathBuf,
    /// The root service socket.
    pub socket_path: PathBuf,
}

impl Paths {
    /// The standard paths of the TV for `package_id`.
    pub fn tv(package_id: &str, data_dir: impl Into<PathBuf>) -> Paths {
        let data_dir = data_dir.into();
        Paths {
            package_root: PathBuf::from(format!("/opt/usr/apps/{package_id}")),
            backup_path: data_dir.join(BACKUP_NAME),
            data_dir,
            hook_path: PathBuf::from(HOOK_PATH),
            root_dir: PathBuf::from(ROOT_DIR),
            socket_path: PathBuf::from(service::DEFAULT_SOCKET),
        }
    }

    /// Uses a separate root folder for tests.
    pub fn in_root(root: impl AsRef<Path>, package_root: PathBuf, data_dir: PathBuf) -> Paths {
        let root = root.as_ref();
        Paths {
            package_root,
            backup_path: data_dir.join(BACKUP_NAME),
            data_dir,
            hook_path: root.join("etc/parseinfo.sh"),
            root_dir: root.join("etc/tizenforge-root"),
            socket_path: root.join("run/tizenforge-root.sock"),
        }
    }
}

fn shell_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

fn base64_encode(data: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        out.push(TABLE[(b[0] >> 2) as usize] as char);
        out.push(TABLE[(((b[0] & 3) << 4) | (b[1] >> 4)) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[(((b[1] & 15) << 2) | (b[2] >> 6)) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(b[2] & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

/// The supervisor that the boot hook starts as root.
pub fn render_supervisor(paths: &Paths) -> String {
    let dir = shell_quote(&paths.root_dir.to_string_lossy());
    let package = shell_quote(&paths.package_root.to_string_lossy());
    let socket = shell_quote(&paths.socket_path.to_string_lossy());
    let deps6 = String::from_utf8_lossy(&archive_host_deps(Runtime::Net6)).into_owned();
    let deps31 = String::from_utf8_lossy(&archive_host_deps(Runtime::Net31)).into_owned();
    let cfg6 = String::from_utf8_lossy(archive_host_runtime_config(Runtime::Net6)).into_owned();
    let cfg31 = String::from_utf8_lossy(archive_host_runtime_config(Runtime::Net31)).into_owned();
    format!(
        r#"DIR={dir}
PACKAGE={package}
SOCKET={socket}
/bin/mkdir -p "$DIR/res/app" "$DIR/data" 2>/dev/null || exit 0
/bin/cp -f "$PACKAGE/bin/TizenForge.Loader.dll" "$DIR/TizenForge.Loader.dll" 2>/dev/null || exit 0
/bin/cp -f "$PACKAGE/bin/libtfloader.so" "$DIR/libtfloader.so" 2>/dev/null || exit 0
/bin/cp -f "$PACKAGE/res/app/libtizenforge_root_service.so" "$DIR/res/app/libtizenforge_root_service.so" 2>/dev/null || exit 0
/bin/chmod 0755 "$DIR" "$DIR/res" "$DIR/res/app" 2>/dev/null
/bin/chmod 0644 "$DIR/TizenForge.Loader.dll" "$DIR/libtfloader.so" "$DIR/res/app/libtizenforge_root_service.so" 2>/dev/null
cat > "$DIR/deps-net6.json" <<'TF_NET6_DEPS'
{deps6}
TF_NET6_DEPS
cat > "$DIR/deps-net31.json" <<'TF_NET31_DEPS'
{deps31}
TF_NET31_DEPS
cat > "$DIR/runtimeconfig-net6.json" <<'TF_NET6_CONFIG'
{cfg6}
TF_NET6_CONFIG
cat > "$DIR/runtimeconfig-net31.json" <<'TF_NET31_CONFIG'
{cfg31}
TF_NET31_CONFIG
if [ -x /usr/share/dotnet.tizen/netcoreapp/corerun ]; then R=net6
elif /usr/bin/dotnet --list-runtimes 2>/dev/null | grep -Eq 'Microsoft[.]NETCore[.]App ([6-9]|[1-9][0-9])[.]'; then R=net6
elif ls /usr/share/dotnet/shared/Microsoft.NETCore.App 2>/dev/null | grep -Eq '^([6-9]|[1-9][0-9])[.]'; then R=net6
else R=net31; fi
/bin/cp -f "$DIR/deps-$R.json" "$DIR/TizenForge.Loader.deps.json"
/bin/cp -f "$DIR/runtimeconfig-$R.json" "$DIR/TizenForge.Loader.runtimeconfig.json"
/bin/chmod 0644 "$DIR/TizenForge.Loader.deps.json" "$DIR/TizenForge.Loader.runtimeconfig.json" 2>/dev/null
if [ -x /usr/share/dotnet.tizen/netcoreapp/corerun ]; then
  HOST=/usr/share/dotnet.tizen/netcoreapp/corerun
  MODE=direct
elif [ -x /usr/bin/dotnet ]; then
  HOST=/usr/bin/dotnet
  MODE=direct
elif [ -x /usr/bin/dotnet-inhouse ]; then
  HOST=/usr/bin/dotnet-inhouse
  MODE=inhouse
  CLR=
  for base in /usr/share/dotnet/shared/Microsoft.NETCore.App /usr/share/dotnet.tizen/netcoreapp; do
    for entry in "$base"/*; do
      [ -f "$entry/libcoreclr.so" ] && CLR=$entry
    done
  done
else
  echo "no .NET host" >> "$DIR/service.log"
  exit 1
fi
while true; do
  cd "$DIR" || exit 0
  if [ "$MODE" = inhouse ] && [ -n "$CLR" ]; then
    "$HOST" --clr-path "$CLR" TizenForge.Loader.dll --library libtizenforge_root_service.so --base-dir "$DIR" --data-dir "$DIR/data" -- "$SOCKET" >> "$DIR/service.log" 2>&1
  else
    "$HOST" TizenForge.Loader.dll --library libtizenforge_root_service.so --base-dir "$DIR" --data-dir "$DIR/data" -- "$SOCKET" >> "$DIR/service.log" 2>&1
  fi
  /bin/sleep 2
done
"#
    )
}

/// The AWK script that replaces the vendor `parseinfo.sh`.
///
/// It repeats the vendor `target_version` write, then runs the supervisor from a command string.
/// The command string avoids the UEP check that refuses an unsigned script file in `/opt`.
pub fn render_hook(paths: &Paths) -> String {
    let supervisor = render_supervisor(paths);
    let encoded = base64_encode(supervisor.as_bytes());
    format!(
        "#!/usr/bin/awk -f\n# {HOOK_MARKER}\nBEGIN {{\n  repo = \"\"; model = \"\";\n  while ((getline l < \"/etc/prd_info.ini\") > 0) {{\n    if (l ~ /^Build=/) {{ split(l, a, \"=\"); v = a[2]; sub(/;.*/, \"\", v); repo = v }}\n    if (l ~ /^Model=/) {{ split(l, a, \"=\"); v = a[2]; sub(/;.*/, \"\", v); model = v }}\n  }}\n  close(\"/etc/prd_info.ini\");\n  if (repo != \"\" && model != \"\") {{\n    printf \"__%s__%s\\n\", repo, model > \"/proc/target_version\";\n    close(\"/proc/target_version\");\n  }}\n  system(\"/bin/bash -c \\\"$(printf '%s' '{encoded}' | /usr/bin/base64 -d)\\\"\");\n  exit 0\n}}\n"
    )
}

/// Returns true when the hook file contains our marker.
pub fn hook_present(paths: &Paths) -> bool {
    fs::read_to_string(&paths.hook_path).is_ok_and(|text| text.contains(HOOK_MARKER))
}

/// Returns true when the hook file is exactly the hook for these paths.
pub fn hook_current(paths: &Paths) -> bool {
    fs::read_to_string(&paths.hook_path).is_ok_and(|text| text == render_hook(paths))
}

fn write_private(path: &Path, data: &[u8], mode: u32) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let pending = path.with_file_name(format!(
        ".{}.pending",
        path.file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("file")
    ));
    let _ = fs::remove_file(&pending);
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .open(&pending)?;
    file.write_all(data)?;
    file.sync_all()?;
    fs::set_permissions(&pending, fs::Permissions::from_mode(mode))?;
    fs::rename(pending, path)
}

/// Saves the vendor `parseinfo.sh` in the data folder. Keeps an existing backup.
pub fn backup_original(paths: &Paths) -> Result<(), String> {
    if paths.backup_path.is_file() || hook_present(paths) {
        return Ok(());
    }
    let data = fs::read(&paths.hook_path)
        .map_err(|e| format!("cannot read {}: {e}", paths.hook_path.display()))?;
    write_private(&paths.backup_path, &data, 0o644)
        .map_err(|e| format!("cannot save the original hook: {e}"))
}

/// Writes the hook as root and keeps the vendor backup.
pub fn install_hook_root(paths: &Paths) -> Result<(), String> {
    backup_original(paths)?;
    let hook = render_hook(paths);
    write_private(&paths.hook_path, hook.as_bytes(), 0o777)
        .map_err(|e| format!("cannot write the hook: {e}"))
}

/// Restores the vendor hook from the backup.
pub fn restore_hook_root(paths: &Paths) -> Result<(), String> {
    let data = fs::read(&paths.backup_path).map_err(|e| format!("cannot read the backup: {e}"))?;
    write_private(&paths.hook_path, &data, 0o777)
        .map_err(|e| format!("cannot restore the hook: {e}"))
}

/// The shell command that restores the vendor hook through the root service.
pub fn restore_command(paths: &Paths) -> String {
    let backup = shell_quote(&paths.backup_path.to_string_lossy());
    let hook = shell_quote(&paths.hook_path.to_string_lossy());
    let pending = shell_quote(&format!("{}.tf.tmp", paths.hook_path.display()));
    format!(
        "/bin/cp -f {backup} {pending} && /bin/chmod 0777 {pending} && /bin/mv -f {pending} {hook} && /bin/sync"
    )
}

/// The result of the SDB sync race.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RaceReport {
    /// The number of SDB push attempts.
    pub attempts: u64,
    /// The number of directory toggle cycles.
    pub cycles: u64,
}

/// Tries the SDB sync race to write the hook as owner.
pub fn try_sdb_race(paths: &Paths) -> Result<RaceReport, String> {
    let hook = render_hook(paths);
    if hook_current(paths) {
        return Ok(RaceReport::default());
    }
    backup_original(paths)?;
    let base = "/home/owner/share/tmp/sdk_tools";
    let race = PathBuf::from(format!("{base}/race"));
    let real = PathBuf::from(format!("{base}/race_real"));
    cleanup_race(&race, &real);
    fs::create_dir_all(base).map_err(|e| format!("cannot create the staging folder: {e}"))?;
    fs::create_dir(&race).map_err(|e| format!("cannot create the race folder: {e}"))?;
    let stop = Arc::new(AtomicBool::new(false));
    let cycles = Arc::new(AtomicUsize::new(0));
    let toggler = {
        let stop = Arc::clone(&stop);
        let cycles = Arc::clone(&cycles);
        let race = race.clone();
        let real = real.clone();
        thread::spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                if fs::rename(&race, &real).is_ok() {
                    if std::os::unix::fs::symlink("/opt/etc", &race).is_ok() {
                        thread::sleep(Duration::from_millis(2));
                        let _ = fs::remove_file(&race);
                    }
                    let _ = fs::rename(&real, &race);
                }
                thread::sleep(Duration::from_millis(2));
                cycles.fetch_add(1, Ordering::Relaxed);
            }
        })
    };
    let result = (|| -> Result<RaceReport, String> {
        let loopback =
            tizenforge_root_loopback::connect_restoring(&|message| eprintln!("root: {message}"))?;
        let remote = format!("{base}/race/parseinfo.sh");
        let deadline = Instant::now() + Duration::from_secs(15);
        let mut attempts = 0u64;
        let mut success = false;
        while Instant::now() < deadline {
            attempts += 1;
            let _ = loopback.sdb().sync_push(hook.as_bytes(), &remote, 0o777);
            if hook_current(paths) {
                success = true;
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        let close = loopback.close();
        if let Err(error) = close {
            eprintln!("root: cannot restore the vconf key: {error}");
        }
        if success {
            Ok(RaceReport {
                attempts,
                cycles: cycles.load(Ordering::Relaxed) as u64,
            })
        } else {
            Err(format!(
                "the SDB sync race did not write the hook after {attempts} pushes"
            ))
        }
    })();
    stop.store(true, Ordering::Relaxed);
    let _ = toggler.join();
    cleanup_race(&race, &real);
    result
}

fn cleanup_race(race: &Path, real: &Path) {
    if let Ok(metadata) = fs::symlink_metadata(race) {
        if metadata.file_type().is_symlink() || metadata.is_file() {
            let _ = fs::remove_file(race);
        } else if metadata.is_dir() {
            let _ = fs::remove_dir_all(race);
        }
    }
    if let Ok(metadata) = fs::symlink_metadata(real)
        && metadata.is_dir()
    {
        let _ = fs::remove_dir_all(real);
    }
}

/// Writes the request of the hidden install app with a fresh number.
pub fn write_install_request(data_dir: &Path, id: u64) -> Result<(), String> {
    write_private(
        &data_dir.join(INSTALL_REQUEST),
        format!("{id}\n").as_bytes(),
        0o644,
    )
    .map_err(|e| format!("cannot write the install request: {e}"))
}

/// Reads the number of the install request.
pub fn read_install_request(data_dir: &Path) -> Option<u64> {
    fs::read_to_string(data_dir.join(INSTALL_REQUEST))
        .ok()?
        .trim()
        .parse()
        .ok()
}

/// The result of the hidden install app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallStatus {
    /// The request number.
    pub done: u64,
    /// True when the hook is installed.
    pub ok: bool,
    /// The error text on failure.
    pub error: String,
}

/// Writes the result of the hidden install app.
pub fn write_install_status(data_dir: &Path, status: &InstallStatus) -> Result<(), String> {
    let text = format!(
        "done {}\nresult {}\nerror {}\n",
        status.done,
        if status.ok { "ok" } else { "failed" },
        status.error.replace('\n', " ")
    );
    write_private(&data_dir.join(INSTALL_STATUS), text.as_bytes(), 0o644)
        .map_err(|e| format!("cannot write the install status: {e}"))
}

/// Reads the result of the hidden install app.
pub fn read_install_status(data_dir: &Path) -> Option<InstallStatus> {
    let text = fs::read_to_string(data_dir.join(INSTALL_STATUS)).ok()?;
    let mut status = InstallStatus {
        done: 0,
        ok: false,
        error: String::new(),
    };
    for line in text.lines() {
        let Some((key, value)) = line.split_once(' ') else {
            continue;
        };
        match key {
            "done" => status.done = value.parse().ok()?,
            "result" => status.ok = value == "ok",
            "error" => status.error = value.to_string(),
            _ => {}
        }
    }
    Some(status)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Temp(PathBuf);
    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn test_paths() -> (Temp, Paths) {
        let base = std::env::temp_dir().join(format!(
            "tizenforge-root-bootstrap-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let package = base.join("package");
        let data = base.join("data");
        fs::create_dir_all(package.join("bin")).unwrap();
        fs::create_dir_all(package.join("res/app")).unwrap();
        fs::create_dir_all(&data).unwrap();
        let etc = base.join("etc");
        fs::create_dir_all(&etc).unwrap();
        fs::write(etc.join("parseinfo.sh"), b"#!/bin/bash\necho vendor\n").unwrap();
        let paths = Paths::in_root(&base, package, data);
        (Temp(base), paths)
    }

    #[test]
    fn the_hook_keeps_target_version_and_has_a_decoded_supervisor() {
        let (temp, paths) = test_paths();
        let hook = render_hook(&paths);
        assert!(hook.starts_with("#!/usr/bin/awk -f\n"));
        assert!(hook.contains(HOOK_MARKER));
        assert!(hook.contains("/proc/target_version"));
        assert!(hook.contains("/usr/bin/base64 -d"));
        assert_eq!(base64_encode(b"hello"), "aGVsbG8=");
        assert_eq!(base64_encode(b"f"), "Zg==");
        let supervisor = render_supervisor(&paths);
        assert!(supervisor.contains("libtizenforge_root_service.so"));
        assert!(supervisor.contains("TizenForge.Loader.dll"));
        assert!(supervisor.contains("--library libtizenforge_root_service.so"));
        assert!(supervisor.contains("/bin/cp -f"));
        assert!(supervisor.contains("/usr/share/dotnet.tizen/netcoreapp/corerun"));
        assert!(supervisor.contains("/usr/bin/dotnet-inhouse"));
        assert!(supervisor.contains("/usr/bin/dotnet"));
        drop(temp);
    }

    #[test]
    fn the_root_installer_backs_up_and_restores_the_vendor_script() {
        let (temp, paths) = test_paths();
        install_hook_root(&paths).unwrap();
        assert!(hook_present(&paths));
        assert!(hook_current(&paths));
        let backup = fs::read_to_string(&paths.backup_path).unwrap();
        assert_eq!(backup, "#!/bin/bash\necho vendor\n");
        restore_hook_root(&paths).unwrap();
        assert_eq!(
            fs::read_to_string(&paths.hook_path).unwrap(),
            "#!/bin/bash\necho vendor\n"
        );
        assert!(!hook_present(&paths));
        drop(temp);
    }

    #[test]
    fn install_status_round_trips() {
        let (temp, paths) = test_paths();
        assert_eq!(read_install_status(&paths.data_dir), None);
        write_install_request(&paths.data_dir, 7).unwrap();
        assert_eq!(read_install_request(&paths.data_dir), Some(7));
        let status = InstallStatus {
            done: 7,
            ok: true,
            error: "none".into(),
        };
        write_install_status(&paths.data_dir, &status).unwrap();
        assert_eq!(read_install_status(&paths.data_dir), Some(status));
        drop(temp);
    }
}
