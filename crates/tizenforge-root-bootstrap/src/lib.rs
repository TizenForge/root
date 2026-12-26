//! Bootstrap methods and the boot hook of TizenForge Root.

use sha2::{Digest, Sha256};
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
use tizenforge_root_core::vendor::base64_encode;
use tizenforge_sdb::Sdb;

/// A string in the hook that tells the hook of this tool apart from the vendor script and other hooks.
pub const HOOK_MARKER: &str = "TIZENFORGE-ROOT-HOOK";
/// A string in the shared dispatcher `/opt/etc/parseinfo.sh`.
pub const DISPATCHER_MARKER: &str = "ROOT-HOOK-DISPATCHER-v1";
/// The default directory with one boot hook file per tool.
pub const HOOK_DIR: &str = "/opt/etc/root-hooks.d";
/// The TizenForge hook file in `HOOK_DIR`.
pub const TIZENFORGE_HOOK_NAME: &str = "50-tizenforge.sh";
/// The Vetro update-lock and quick-boot hook file in `HOOK_DIR`.
pub const VETRO_UPDATE_HOOK_NAME: &str = "40-vetro.sh";
/// The Vetro Root Companion hook file in `HOOK_DIR`.
pub const VETRO_PERSIST_HOOK_NAME: &str = "41-vetro-persist.sh";
/// The marker of the old Vetro update-lock hook.
pub const VETRO_UPDATE_MARKER: &str = "VETRO_UPDATE_LOCK_HOOK";
/// The marker of the old Vetro Root Companion hook.
pub const VETRO_PERSIST_MARKER: &str = "VETRO_PERSIST_ROOT_HOOK";
/// The canonical vendor backup, written by root.
pub const VENDOR_BACKUP_PATH: &str = "/opt/etc/parseinfo.sh.vendor";
/// The log of the hook files that the dispatcher starts.
pub const HOOKS_LOG: &str = "/tmp/root-hooks.log";
/// The known vendor script hash shared with the Vetro hook writers.
pub const KNOWN_VENDOR_SHA: &str =
    "c6369e7dec69408e176daa252d436acf6f8e265f560504d8bd831c8023c71d61";
/// The hash of the minimal vendor fallback hook in `tizenforge-root-core`.
pub const TF_FALLBACK_SHA: &str =
    "ac84f1b2ecfa5ddefa20b364fd4c6c4407ab202df7cf11db17ebcd43c04c4b8d";
/// The marker that the boot hook writes before it starts the root service.
pub const RECONCILE_EXPECTED: &str = "/run/tizenforge-reconcile.expected";
/// The done marker that the root service writes after the boot reconcile pass.
pub const RECONCILE_DONE: &str = "/run/tizenforge-reconcile.done";
/// The default directory that the hook fills with the service assets.
pub const ROOT_DIR: &str = "/opt/etc/tizenforge-root";
/// The default hook path.
pub const HOOK_PATH: &str = "/opt/etc/parseinfo.sh";
/// The default package ID of TizenForge Root.
pub const PACKAGE_ID: &str = "io.github.tizenforge.root";
/// The default data folder of TizenForge Root.
pub const DATA_DIR: &str = "/home/owner/apps_rw/io.github.tizenforge.root/data";
/// The legacy backup file name in the app data folder.
pub const BACKUP_NAME: &str = "tizenforge-parseinfo.sh.vendor";
/// The saved old TizenForge hook during migration.
pub const PREVIOUS_NAME: &str = "tizenforge-parseinfo.sh.previous";
/// The install marker file name in the app data folder.
pub const MARKER_NAME: &str = "tizenforge-hook.installed";

/// The paths that the hook and the bootstrap use.
#[derive(Debug, Clone)]
pub struct Paths {
    /// The installed package folder, for example `/opt/usr/apps/io.github.tizenforge.root`.
    pub package_root: PathBuf,
    /// The data folder of the package.
    pub data_dir: PathBuf,
    /// The vendor script and its replacement.
    pub hook_path: PathBuf,
    /// The directory with one hook file per tool.
    pub hook_dir: PathBuf,
    /// The canonical vendor backup of the shared hook.
    pub vendor_backup_path: PathBuf,
    /// The log of the started hook files.
    pub hooks_log: PathBuf,
    /// The directory that the hook fills with the service assets.
    pub root_dir: PathBuf,
    /// The legacy vendor backup in the app data folder.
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
            hook_dir: PathBuf::from(HOOK_DIR),
            vendor_backup_path: PathBuf::from(VENDOR_BACKUP_PATH),
            hooks_log: PathBuf::from(HOOKS_LOG),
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
            hook_dir: root.join("etc/root-hooks.d"),
            vendor_backup_path: root.join("etc/parseinfo.sh.vendor"),
            hooks_log: root.join("tmp/root-hooks.log"),
            root_dir: root.join("etc/tizenforge-root"),
            socket_path: root.join("run/tizenforge-root.sock"),
        }
    }

    /// The paths of the installed TizenForge Root package.
    pub fn default_tv() -> Paths {
        Paths::tv(PACKAGE_ID, DATA_DIR)
    }

    /// The TizenForge hook file in `hook_dir`.
    pub fn tizenforge_hook_path(&self) -> PathBuf {
        self.hook_dir.join(TIZENFORGE_HOOK_NAME)
    }

    /// The saved old TizenForge hook in the app data folder.
    pub fn previous_hook_path(&self) -> PathBuf {
        self.data_dir.join(PREVIOUS_NAME)
    }

    /// The legacy vendor backups that earlier TizenForge and Vetro versions made.
    pub fn legacy_vendor_backups(&self) -> Vec<PathBuf> {
        let etc = self.hook_path.parent().unwrap_or(Path::new("/opt/etc"));
        vec![
            self.backup_path.clone(),
            etc.join("parseinfo.sh.vetro-orig"),
            etc.join("parseinfo.sh.physmap-orig"),
        ]
    }

    /// Returns true when the installed package has the files that the boot hook needs.
    pub fn service_files_present(&self) -> bool {
        self.package_root
            .join("bin/TizenForge.Loader.dll")
            .is_file()
            && self.package_root.join("bin/tfdotnet").is_file()
            && self
                .package_root
                .join("res/app/libtizenforge_root_service.so")
                .is_file()
    }
}

fn shell_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

/// The supervisor that the boot hook starts as root.
pub fn render_supervisor(paths: &Paths) -> String {
    let dir = shell_quote(&paths.root_dir.to_string_lossy());
    let package = shell_quote(&paths.package_root.to_string_lossy());
    let socket = shell_quote(&paths.socket_path.to_string_lossy());
    let run_dir = shell_quote(
        &paths
            .socket_path
            .parent()
            .unwrap_or_else(|| Path::new("/run"))
            .to_string_lossy(),
    );
    let view_dir = paths
        .socket_path
        .parent()
        .unwrap_or_else(|| Path::new("/run"))
        .join("tizenforge-root-view");
    let view = shell_quote(&view_dir.to_string_lossy());
    let deps6 = String::from_utf8_lossy(&archive_host_deps(Runtime::Net6)).into_owned();
    let deps31 = String::from_utf8_lossy(&archive_host_deps(Runtime::Net31)).into_owned();
    let cfg6 = String::from_utf8_lossy(archive_host_runtime_config(Runtime::Net6)).into_owned();
    let cfg31 = String::from_utf8_lossy(archive_host_runtime_config(Runtime::Net31)).into_owned();
    format!(
        r#"# TIZENFORGE_ROOT_SUPERVISOR
DIR={dir}
PACKAGE={package}
SOCKET={socket}
RUNDIR={run_dir}
VIEW={view}
RUNTIME="$DIR/runtime"
DATA="$DIR/data"
FILES="tfdotnet libtfloader.so TizenForge.Loader.dll TizenForge.Loader.deps.json TizenForge.Loader.runtimeconfig.json res/app/libtizenforge_root_service.so"
LOCK="$RUNDIR/tizenforge-root-supervisor.lock"
if ! /bin/mkdir "$LOCK" 2>/dev/null; then
  old=$(cat "$LOCK/pid" 2>/dev/null)
  if [ -n "$old" ] && kill -0 "$old" 2>/dev/null; then
    case "$(tr '\0' ' ' < "/proc/$old/cmdline" 2>/dev/null)" in
      *TIZENFORGE_ROOT_SUPERVISOR*) exit 0 ;;
    esac
  fi
  /bin/mv "$LOCK" "$LOCK.stale.$$" 2>/dev/null
  if ! /bin/mkdir "$LOCK" 2>/dev/null; then
    echo "supervisor lock is held" >> "$DIR/service.log"
    exit 1
  fi
  /bin/rm -rf "$LOCK.stale.$$" 2>/dev/null
fi
echo $$ > "$LOCK/pid" 2>/dev/null
trap '/bin/rm -rf "$LOCK" 2>/dev/null' EXIT
for f in $FILES; do
  while /bin/umount "$VIEW/$f" 2>/dev/null; do :; done
  while /bin/umount "$RUNTIME/$f" 2>/dev/null; do :; done
done
/bin/umount "$VIEW" 2>/dev/null
/bin/umount "$RUNTIME" 2>/dev/null
/bin/mkdir -p "$RUNTIME/res/app" "$DATA" "$VIEW/res/app" 2>/dev/null || exit 0
/bin/cp -f "$PACKAGE/bin/TizenForge.Loader.dll" "$RUNTIME/TizenForge.Loader.dll" 2>/dev/null || exit 0
/bin/cp -f "$PACKAGE/bin/libtfloader.so" "$RUNTIME/libtfloader.so" 2>/dev/null || exit 0
/bin/cp -f "$PACKAGE/res/app/libtizenforge_root_service.so" "$RUNTIME/res/app/libtizenforge_root_service.so" 2>/dev/null || exit 0
/bin/cp -f "$PACKAGE/bin/tfdotnet" "$RUNTIME/tfdotnet" 2>/dev/null || exit 0
cat > "$RUNTIME/deps-net6.json" <<'TF_NET6_DEPS'
{deps6}
TF_NET6_DEPS
cat > "$RUNTIME/deps-net31.json" <<'TF_NET31_DEPS'
{deps31}
TF_NET31_DEPS
cat > "$RUNTIME/runtimeconfig-net6.json" <<'TF_NET6_CONFIG'
{cfg6}
TF_NET6_CONFIG
cat > "$RUNTIME/runtimeconfig-net31.json" <<'TF_NET31_CONFIG'
{cfg31}
TF_NET31_CONFIG
if [ -x /usr/share/dotnet.tizen/netcoreapp/corerun ]; then R=net6
elif /usr/bin/dotnet --list-runtimes 2>/dev/null | grep -Eq 'Microsoft[.]NETCore[.]App ([6-9]|[1-9][0-9])[.]'; then R=net6
elif ls /usr/share/dotnet/shared/Microsoft.NETCore.App 2>/dev/null | grep -Eq '^([6-9]|[1-9][0-9])[.]'; then R=net6
else R=net31; fi
/bin/cp -f "$RUNTIME/deps-$R.json" "$RUNTIME/TizenForge.Loader.deps.json" 2>/dev/null || exit 1
/bin/cp -f "$RUNTIME/runtimeconfig-$R.json" "$RUNTIME/TizenForge.Loader.runtimeconfig.json" 2>/dev/null || exit 1
/bin/chmod 0755 "$RUNTIME" "$RUNTIME/res" "$RUNTIME/res/app" "$VIEW" "$VIEW/res" "$VIEW/res/app" 2>/dev/null
/bin/chmod 0755 "$RUNTIME/tfdotnet" 2>/dev/null
/bin/chmod 0644 "$RUNTIME/TizenForge.Loader.dll" "$RUNTIME/libtfloader.so" "$RUNTIME/TizenForge.Loader.deps.json" "$RUNTIME/TizenForge.Loader.runtimeconfig.json" "$RUNTIME/res/app/libtizenforge_root_service.so" 2>/dev/null
for d in "$RUNTIME" "$RUNTIME/res" "$RUNTIME/res/app" "$VIEW" "$VIEW/res" "$VIEW/res/app"; do
  /bin/chsmack -a _ "$d" 2>/dev/null || /usr/bin/chsmack -a _ "$d" 2>/dev/null
done
for f in $FILES; do
  /bin/chsmack -a _ "$RUNTIME/$f" 2>/dev/null || /usr/bin/chsmack -a _ "$RUNTIME/$f" 2>/dev/null
done
for f in $FILES; do
  /bin/mount --bind "$RUNTIME/$f" "$RUNTIME/$f" 2>> "$DIR/service.log" || exit 1
done
for f in $FILES; do
  /bin/mount -o remount,ro,bind "$RUNTIME/$f" "$RUNTIME/$f" 2>> "$DIR/service.log" || exit 1
done
for f in $FILES; do
  /bin/touch "$VIEW/$f" 2>/dev/null || exit 1
  /bin/mount --bind "$RUNTIME/$f" "$VIEW/$f" 2>> "$DIR/service.log" || exit 1
done
for f in $FILES; do
  /bin/mount -o remount,ro,bind "$VIEW/$f" "$VIEW/$f" 2>> "$DIR/service.log" || exit 1
done
for f in $FILES; do
  /bin/mount --bind "$VIEW/$f" "$VIEW/$f" 2>> "$DIR/service.log" || exit 1
done
works() {{ "$1" >/dev/null 2>&1; [ $? -eq 2 ]; }}
works_loader() {{ [ -n "$LD" ] && [ -x "$LD" ] && [ -f "$1" ] && "$LD" "$1" >/dev/null 2>&1; [ $? -eq 2 ]; }}
LD=
if [ -x /lib/ld-linux.so.3 ]; then LD=/lib/ld-linux.so.3
elif [ -x /lib/ld-linux-armhf.so.3 ]; then LD=/lib/ld-linux-armhf.so.3
fi
CLR=
for base in /usr/share/dotnet/shared/Microsoft.NETCore.App /usr/share/dotnet.tizen/netcoreapp /usr/share/dotnet.tizen; do
  for entry in "$base"/*; do
    [ -f "$entry/libcoreclr.so" ] && CLR=$entry
  done
done
if works "$VIEW/tfdotnet"; then HOST="$VIEW/tfdotnet"; MODE=direct
elif works_loader "$VIEW/tfdotnet"; then HOST="$VIEW/tfdotnet"; MODE=loaderhost
elif works "$RUNTIME/tfdotnet"; then HOST="$RUNTIME/tfdotnet"; MODE=direct
elif works_loader "$RUNTIME/tfdotnet"; then HOST="$RUNTIME/tfdotnet"; MODE=loaderhost
elif [ -x /usr/share/dotnet.tizen/netcoreapp/corerun ]; then HOST=/usr/share/dotnet.tizen/netcoreapp/corerun; MODE=direct
elif [ -x /usr/bin/dotnet-inhouse ] && [ -n "$CLR" ]; then HOST=/usr/bin/dotnet-inhouse; MODE=inhouse
elif [ -x /lib/ld-linux.so.3 ] && [ -x /usr/bin/dotnet ] && [ -n "$CLR" ]; then HOST=/lib/ld-linux.so.3; MODE=loader
elif [ -x /lib/ld-linux-armhf.so.3 ] && [ -x /usr/bin/dotnet ] && [ -n "$CLR" ]; then HOST=/lib/ld-linux-armhf.so.3; MODE=loader
elif [ -x /usr/bin/dotnet ]; then HOST=/usr/bin/dotnet; MODE=direct
else echo "no .NET host" >> "$DIR/service.log"; exit 1
fi
echo "host=$HOST mode=$MODE" >> "$DIR/service.log"
/bin/rm -f /run/tizenforge-reconcile.done 2>/dev/null
printf 'expected\n' > /run/tizenforge-reconcile.expected 2>/dev/null
while true; do
  cd "$VIEW" || exit 0
  if [ "$MODE" = inhouse ]; then
    "$HOST" --clr-path "$CLR" TizenForge.Loader.dll --library libtizenforge_root_service.so --base-dir "$VIEW" --data-dir "$DATA" -- "$SOCKET" >> "$DIR/service.log" 2>&1
  elif [ "$MODE" = loader ]; then
    "$HOST" /usr/bin/dotnet --clr-path "$CLR" TizenForge.Loader.dll --library libtizenforge_root_service.so --base-dir "$VIEW" --data-dir "$DATA" -- "$SOCKET" >> "$DIR/service.log" 2>&1
  elif [ "$MODE" = loaderhost ]; then
    "$LD" "$HOST" TizenForge.Loader.dll --library libtizenforge_root_service.so --base-dir "$VIEW" --data-dir "$DATA" -- "$SOCKET" >> "$DIR/service.log" 2>&1
  else
    "$HOST" TizenForge.Loader.dll --library libtizenforge_root_service.so --base-dir "$VIEW" --data-dir "$DATA" -- "$SOCKET" >> "$DIR/service.log" 2>&1
  fi
  /bin/sleep 2
done
"#
    )
}

/// Text that tells the tool hooks from a vendor script.
pub fn is_tool_hook(text: &str) -> bool {
    text.contains(HOOK_MARKER)
        || text.contains(VETRO_UPDATE_MARKER)
        || text.contains(VETRO_PERSIST_MARKER)
        || text.contains(DISPATCHER_MARKER)
}

fn is_dispatcher(text: &str) -> bool {
    text.contains(DISPATCHER_MARKER)
}

fn sha256_hex(data: &[u8]) -> String {
    Sha256::digest(data)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn line_count(text: &str) -> usize {
    let text = text.trim_end_matches(['\n', '\r']);
    if text.is_empty() {
        0
    } else {
        text.bytes().filter(|&byte| byte == b'\n').count() + 1
    }
}

/// True for the known vendor `parseinfo.sh` and the small vendor scripts that write `/proc/target_version`.
pub fn is_vendor_content(data: &[u8]) -> bool {
    let text = String::from_utf8_lossy(data);
    if text.trim().is_empty() || is_tool_hook(&text) {
        return false;
    }
    let sha = sha256_hex(data);
    if sha == KNOWN_VENDOR_SHA || sha == TF_FALLBACK_SHA {
        return true;
    }
    data.len() <= 4096
        && text.starts_with("#!/bin/bash")
        && text.contains("/proc/target_version")
        && line_count(&text) <= 8
}

fn awk_string(text: &str) -> String {
    text.replace('\\', "\\\\").replace('"', "\\\"")
}

fn supervisor_system(encoded: &str) -> String {
    format!("  system(\"/bin/bash -c \\\"$(printf '%s' '{encoded}' | /usr/bin/base64 -d)\\\"\");\n")
}

/// The shared AWK dispatcher that replaces the vendor `parseinfo.sh`.
///
/// It repeats the vendor `target_version` write and starts each hook file in `hook_dir` in the background, in name
/// order. A hook file whose first line contains `awk` runs with `/usr/bin/awk -f`; any other hook file runs with
/// `/bin/sh <` so the interpreter reads it from stdin and UEP does not check an unsigned script path.
pub fn render_dispatcher(paths: &Paths) -> String {
    let dir = shell_quote(&paths.hook_dir.to_string_lossy());
    let log = shell_quote(&paths.hooks_log.to_string_lossy());
    let script = format!(
        "H={dir}; L={log}; for h in \"$H\"/*.sh; do [ -f \"$h\" ] || continue; IFS= read -r f < \"$h\"; case \"$f\" in *awk*) /usr/bin/awk -f \"$h\" >> \"$L\" 2>&1 & ;; *) /bin/sh < \"$h\" >> \"$L\" 2>&1 & ;; esac; done"
    );
    format!(
        "#!/usr/bin/awk -f\n# {DISPATCHER_MARKER}\nBEGIN {{\n  repo = \"\"; model = \"\";\n  while ((getline l < \"/etc/prd_info.ini\") > 0) {{\n    if (l ~ /^Build=/) {{ split(l, a, \"=\"); v = a[2]; sub(/;.*/, \"\", v); repo = v }}\n    if (l ~ /^Model=/) {{ split(l, a, \"=\"); v = a[2]; sub(/;.*/, \"\", v); model = v }}\n  }}\n  close(\"/etc/prd_info.ini\");\n  if (repo != \"\" && model != \"\") {{\n    printf \"__%s__%s\\n\", repo, model > \"/proc/target_version\";\n    close(\"/proc/target_version\");\n  }}\n  system(\"{}\");\n  exit 0\n}}\n",
        awk_string(&script)
    )
}

/// The AWK hook file of TizenForge in `hook_dir`.
///
/// The supervisor comes from the command string, which avoids the UEP check that refuses an unsigned script file in
/// `/opt`. The shared dispatcher repeats the vendor `target_version` write.
pub fn render_hook(paths: &Paths) -> String {
    let encoded = base64_encode(render_supervisor(paths).as_bytes());
    format!(
        "#!/usr/bin/awk -f\n# {HOOK_MARKER}\nBEGIN {{\n{}  exit 0\n}}\n",
        supervisor_system(&encoded)
    )
}

/// The old single-file hook, used when the owner cannot write the hook directory.
pub fn render_single_hook(paths: &Paths) -> String {
    let encoded = base64_encode(render_supervisor(paths).as_bytes());
    format!(
        "#!/usr/bin/awk -f\n# {HOOK_MARKER}\nBEGIN {{\n  repo = \"\"; model = \"\";\n  while ((getline l < \"/etc/prd_info.ini\") > 0) {{\n    if (l ~ /^Build=/) {{ split(l, a, \"=\"); v = a[2]; sub(/;.*/, \"\", v); repo = v }}\n    if (l ~ /^Model=/) {{ split(l, a, \"=\"); v = a[2]; sub(/;.*/, \"\", v); model = v }}\n  }}\n  close(\"/etc/prd_info.ini\");\n  if (repo != \"\" && model != \"\") {{\n    printf \"__%s__%s\\n\", repo, model > \"/proc/target_version\";\n    close(\"/proc/target_version\");\n  }}\n{}  exit 0\n}}\n",
        supervisor_system(&encoded)
    )
}

/// Returns true when the boot hook for TizenForge is in place in either layout.
pub fn hook_present(paths: &Paths) -> bool {
    let Ok(text) = fs::read_to_string(&paths.hook_path) else {
        return false;
    };
    if text.contains(HOOK_MARKER) {
        return true;
    }
    if is_dispatcher(&text)
        && let Ok(hook) = fs::read_to_string(paths.tizenforge_hook_path())
    {
        return hook.contains(HOOK_MARKER);
    }
    false
}

/// Returns true when the boot hook has the current content in either layout.
pub fn hook_current(paths: &Paths) -> bool {
    let Ok(text) = fs::read_to_string(&paths.hook_path) else {
        return false;
    };
    if text == render_single_hook(paths) {
        return true;
    }
    text == render_dispatcher(paths)
        && fs::read_to_string(paths.tizenforge_hook_path())
            .is_ok_and(|hook| hook == render_hook(paths))
}

/// Returns the path of the hook install marker.
pub fn marker_path(paths: &Paths) -> PathBuf {
    paths.data_dir.join(MARKER_NAME)
}

fn mark_hook_installed(paths: &Paths) {
    if let Err(error) = write_private(&marker_path(paths), b"installed\n", 0o644) {
        eprintln!("root: cannot write the hook marker: {error}");
    }
}

/// Removes the install marker after a successful restore.
pub fn clear_hook_marker(paths: &Paths) {
    let _ = fs::remove_file(marker_path(paths));
}

/// Returns true when the hook is current or an install is recorded in the app data folder.
pub fn hook_installed(paths: &Paths) -> bool {
    hook_current(paths) || marker_path(paths).is_file()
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

fn write_if_changed(path: &Path, data: &[u8], mode: u32) -> Result<bool, String> {
    if fs::read(path).is_ok_and(|current| current == data) {
        return Ok(false);
    }
    write_private(path, data, mode).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    Ok(true)
}

fn ensure_hook_dir(paths: &Paths) -> Result<(), String> {
    let created = !paths.hook_dir.exists();
    fs::create_dir_all(&paths.hook_dir)
        .map_err(|e| format!("cannot create {}: {e}", paths.hook_dir.display()))?;
    if created {
        fs::set_permissions(&paths.hook_dir, fs::Permissions::from_mode(0o755))
            .map_err(|e| format!("cannot set the mode of {}: {e}", paths.hook_dir.display()))?;
    }
    Ok(())
}

fn save_backup_to(path: &Path, data: &[u8]) -> Result<(), String> {
    write_if_changed(path, data, 0o644).map(|_| ())
}

/// Saves the vendor script to the canonical backup and to the legacy app data backup when each is missing.
fn save_vendor_copy(paths: &Paths, data: &[u8]) -> Result<(), String> {
    if !paths.vendor_backup_path.is_file() {
        save_backup_to(&paths.vendor_backup_path, data)?;
    }
    if !paths.backup_path.is_file() {
        save_backup_to(&paths.backup_path, data)?;
    }
    Ok(())
}

/// Saves the canonical vendor backup from the current hook or from a legacy backup. Keeps an existing backup.
fn save_canonical_vendor(paths: &Paths) -> Result<(), String> {
    if let Ok(data) = fs::read(&paths.hook_path)
        && is_vendor_content(&data)
    {
        return save_vendor_copy(paths, &data);
    }
    for candidate in paths.legacy_vendor_backups() {
        if let Ok(data) = fs::read(&candidate)
            && is_vendor_content(&data)
        {
            save_vendor_copy(paths, &data)?;
            break;
        }
    }
    Ok(())
}

fn hook_files(paths: &Paths) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(&paths.hook_dir) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "sh") && path.is_file())
        .collect();
    files.sort();
    files
}

/// Saves the vendor `parseinfo.sh` in the canonical backup and in the legacy app data folder.
pub fn backup_original(paths: &Paths) -> Result<(), String> {
    save_canonical_vendor(paths)
}

/// Writes the shared dispatcher and the TizenForge hook file as root. Migrates old hooks and backups.
pub fn install_hook_root(paths: &Paths) -> Result<(), String> {
    let current = match fs::read(&paths.hook_path) {
        Ok(data) => Some(data),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => {
            return Err(format!(
                "cannot read {}: {error}",
                paths.hook_path.display()
            ));
        }
    };
    if let Some(data) = &current {
        let text = String::from_utf8_lossy(data);
        if !is_tool_hook(&text) && !is_vendor_content(data) {
            return Err(format!(
                "unknown parseinfo.sh at {}; no change",
                paths.hook_path.display()
            ));
        }
    }
    save_canonical_vendor(paths)?;
    ensure_hook_dir(paths)?;
    if let Some(data) = &current {
        let text = String::from_utf8_lossy(data);
        if !is_dispatcher(&text) {
            if text.contains(HOOK_MARKER) {
                if let Some(parent) = paths.previous_hook_path().parent() {
                    fs::create_dir_all(parent)
                        .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
                }
                write_if_changed(&paths.previous_hook_path(), data, 0o644)?;
            }
            if text.contains(VETRO_UPDATE_MARKER) {
                let target = paths.hook_dir.join(VETRO_UPDATE_HOOK_NAME);
                if !target.exists() {
                    write_if_changed(&target, data, 0o644)?;
                }
            }
            if text.contains(VETRO_PERSIST_MARKER) {
                let target = paths.hook_dir.join(VETRO_PERSIST_HOOK_NAME);
                if !target.exists() {
                    write_if_changed(&target, data, 0o644)?;
                }
            }
        }
    }
    write_if_changed(
        paths.tizenforge_hook_path().as_path(),
        render_hook(paths).as_bytes(),
        0o644,
    )?;
    write_if_changed(&paths.hook_path, render_dispatcher(paths).as_bytes(), 0o777)?;
    Ok(())
}

/// Writes the hook as root when the installed package has the service files. Returns `false` otherwise.
pub fn install_hook_if_present(paths: &Paths) -> Result<bool, String> {
    if !paths.service_files_present() {
        return Ok(false);
    }
    install_hook_root(paths)?;
    mark_hook_installed(paths);
    Ok(true)
}

/// The shell command that saves the vendor hook and writes the shared dispatcher and TizenForge hook file as root.
///
/// It exits with 3 when the TizenForge Root package does not have the service files.
pub fn install_script(paths: &Paths) -> String {
    let package = shell_quote(&paths.package_root.to_string_lossy());
    let hook = shell_quote(&paths.hook_path.to_string_lossy());
    let dir = shell_quote(&paths.hook_dir.to_string_lossy());
    let vendor_backup = shell_quote(&paths.vendor_backup_path.to_string_lossy());
    let app_backup = shell_quote(&paths.backup_path.to_string_lossy());
    let tf_hook = shell_quote(&paths.tizenforge_hook_path().to_string_lossy());
    let vetro_update = shell_quote(
        &paths
            .hook_dir
            .join(VETRO_UPDATE_HOOK_NAME)
            .to_string_lossy(),
    );
    let vetro_persist = shell_quote(
        &paths
            .hook_dir
            .join(VETRO_PERSIST_HOOK_NAME)
            .to_string_lossy(),
    );
    let data_dir = shell_quote(&paths.data_dir.to_string_lossy());
    let previous = shell_quote(&paths.previous_hook_path().to_string_lossy());
    let marker = shell_quote(&format!("{}.tmp", marker_path(paths).display()));
    let marker_final = shell_quote(&marker_path(paths).to_string_lossy());
    let legacy: Vec<String> = paths
        .legacy_vendor_backups()
        .iter()
        .map(|path| shell_quote(&path.to_string_lossy()))
        .collect();
    let legacy_list = legacy.join(" ");
    let encoded_hook = base64_encode(render_hook(paths).as_bytes());
    let encoded_dispatcher = base64_encode(render_dispatcher(paths).as_bytes());
    let tool_pattern =
        format!("{HOOK_MARKER}|{VETRO_UPDATE_MARKER}|{VETRO_PERSIST_MARKER}|{DISPATCHER_MARKER}");
    format!(
        "if [ ! -f {package}/bin/TizenForge.Loader.dll ] || [ ! -f {package}/bin/tfdotnet ] || [ ! -f {package}/res/app/libtizenforge_root_service.so ]; then exit 3; fi\n\
         is_vendor() {{\n\
           [ -s \"$1\" ] || return 1\n\
           ! grep -Eq '{tool_pattern}' \"$1\" 2>/dev/null || return 1\n\
           S=$(sha256sum \"$1\" 2>/dev/null | cut -d' ' -f1)\n\
           if [ \"$S\" = '{KNOWN_VENDOR_SHA}' ] || [ \"$S\" = '{TF_FALLBACK_SHA}' ]; then return 0; fi\n\
           [ \"$(wc -c < \"$1\" 2>/dev/null)\" -le 4096 ] || return 1\n\
           [ \"$(head -1 \"$1\")\" = '#!/bin/bash' ] || return 1\n\
           grep -q /proc/target_version \"$1\" || return 1\n\
           [ \"$(wc -l < \"$1\" 2>/dev/null)\" -le 8 ]\n\
         }}\n\
         if [ -f {hook} ] && ! grep -Eq '{tool_pattern}' {hook} 2>/dev/null && ! is_vendor {hook}; then\n\
           echo 'unknown parseinfo.sh; no change' >&2\n\
           exit 4\n\
         fi\n\
         /bin/mkdir -p {data_dir} || exit 1\n\
         /bin/mkdir -p {dir} && /bin/chmod 0755 {dir} || exit 1\n\
         CUR={dir}/.tf-current.tmp; /bin/rm -f \"$CUR\"\n\
         [ -f {hook} ] && /bin/cp -f {hook} \"$CUR\" 2>/dev/null\n\
         if [ ! -f {vendor_backup} ]; then\n\
           if [ -f \"$CUR\" ] && is_vendor \"$CUR\"; then\n\
             /bin/cp -f \"$CUR\" {vendor_backup}.tmp && /bin/chmod 0644 {vendor_backup}.tmp && /bin/mv -f {vendor_backup}.tmp {vendor_backup} || exit 1\n\
             if [ ! -f {app_backup} ]; then /bin/cp -f {vendor_backup} {app_backup}.tmp && /bin/chmod 0644 {app_backup}.tmp && /bin/mv -f {app_backup}.tmp {app_backup} || exit 1; fi\n\
           else\n\
             for C in {legacy_list}; do\n\
               if [ ! -f {vendor_backup} ] && [ -f \"$C\" ] && is_vendor \"$C\"; then\n\
                 /bin/cp -f \"$C\" {vendor_backup}.tmp && /bin/chmod 0644 {vendor_backup}.tmp && /bin/mv -f {vendor_backup}.tmp {vendor_backup} || exit 1\n\
                 if [ ! -f {app_backup} ]; then /bin/cp -f {vendor_backup} {app_backup}.tmp && /bin/chmod 0644 {app_backup}.tmp && /bin/mv -f {app_backup}.tmp {app_backup} || exit 1; fi\n\
               fi\n\
             done\n\
           fi\n\
         fi\n\
         if [ -f \"$CUR\" ] && ! grep -q '{DISPATCHER_MARKER}' \"$CUR\"; then\n\
           if grep -q '{HOOK_MARKER}' \"$CUR\"; then\n\
             if [ ! -f {previous} ] || ! cmp -s \"$CUR\" {previous}; then /bin/cp -f \"$CUR\" {previous}.tmp && /bin/chmod 0644 {previous}.tmp && /bin/mv -f {previous}.tmp {previous} || exit 1; fi\n\
           fi\n\
           if grep -q '{VETRO_UPDATE_MARKER}' \"$CUR\" && [ ! -f {vetro_update} ]; then\n\
             /bin/cp -f \"$CUR\" {vetro_update}.tmp && /bin/chmod 0644 {vetro_update}.tmp && /bin/mv -f {vetro_update}.tmp {vetro_update} || exit 1\n\
           fi\n\
           if grep -q '{VETRO_PERSIST_MARKER}' \"$CUR\" && [ ! -f {vetro_persist} ]; then\n\
             /bin/cp -f \"$CUR\" {vetro_persist}.tmp && /bin/chmod 0644 {vetro_persist}.tmp && /bin/mv -f {vetro_persist}.tmp {vetro_persist} || exit 1\n\
           fi\n\
         fi\n\
         /bin/rm -f \"$CUR\"\n\
         printf '%s' '{encoded_hook}' | /usr/bin/base64 -d > {tf_hook}.tmp || exit 1\n\
         /bin/chmod 0644 {tf_hook}.tmp\n\
         if [ -f {tf_hook} ] && cmp -s {tf_hook} {tf_hook}.tmp; then /bin/rm -f {tf_hook}.tmp; else /bin/mv -f {tf_hook}.tmp {tf_hook} || exit 1; fi\n\
         printf '%s' '{encoded_dispatcher}' | /usr/bin/base64 -d > {hook}.tmp || exit 1\n\
         /bin/chmod 0777 {hook}.tmp\n\
         if [ -f {hook} ] && cmp -s {hook} {hook}.tmp; then /bin/rm -f {hook}.tmp; else /bin/mv -f {hook}.tmp {hook} || exit 1; fi\n\
         printf 'installed\\n' > {marker} && /bin/chmod 0644 {marker} && /bin/mv -f {marker} {marker_final} || exit 1\n\
         /bin/sync\n"
    )
}

/// Removes the TizenForge hook file. Restores the vendor hook when no hook file remains.
pub fn restore_hook_root(paths: &Paths) -> Result<(), String> {
    match fs::remove_file(paths.tizenforge_hook_path()) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(format!(
                "cannot remove {}: {error}",
                paths.tizenforge_hook_path().display()
            ));
        }
    }
    if !hook_files(paths).is_empty() {
        if !fs::read_to_string(&paths.hook_path).is_ok_and(|text| is_dispatcher(&text)) {
            write_private(&paths.hook_path, render_dispatcher(paths).as_bytes(), 0o777)
                .map_err(|e| format!("cannot write the dispatcher: {e}"))?;
        }
        return Ok(());
    }
    let data = fs::read(&paths.vendor_backup_path)
        .or_else(|_| fs::read(&paths.backup_path))
        .unwrap_or_else(|_| tizenforge_root_core::vendor::HOOK.as_bytes().to_vec());
    write_private(&paths.hook_path, &data, 0o777)
        .map_err(|e| format!("cannot restore the hook: {e}"))?;
    let _ = fs::remove_dir(&paths.hook_dir);
    Ok(())
}

/// The shell command that removes the TizenForge hook file and restores the vendor hook when no hook remains.
pub fn restore_command(paths: &Paths) -> String {
    let vendor_backup = shell_quote(&paths.vendor_backup_path.to_string_lossy());
    let app_backup = shell_quote(&paths.backup_path.to_string_lossy());
    let hook = shell_quote(&paths.hook_path.to_string_lossy());
    let dir = shell_quote(&paths.hook_dir.to_string_lossy());
    let tf_hook = shell_quote(&paths.tizenforge_hook_path().to_string_lossy());
    let pending = shell_quote(&format!("{}.tf.tmp", paths.hook_path.display()));
    let encoded_fallback = tizenforge_root_core::vendor::encoded_hook();
    let encoded_dispatcher = base64_encode(render_dispatcher(paths).as_bytes());
    format!(
        "/bin/rm -f {tf_hook}\n\
         if ls {dir}/*.sh >/dev/null 2>&1; then\n\
           if ! grep -q '{DISPATCHER_MARKER}' {hook} 2>/dev/null; then printf '%s' '{encoded_dispatcher}' | /usr/bin/base64 -d > {pending} && /bin/chmod 0777 {pending} && /bin/mv -f {pending} {hook}; fi\n\
           /bin/sync; exit 0\n\
         fi\n\
         /bin/rmdir {dir} 2>/dev/null\n\
         if [ -f {vendor_backup} ]; then /bin/cp -f {vendor_backup} {pending}; elif [ -f {app_backup} ]; then /bin/cp -f {app_backup} {pending}; else printf '%s' '{encoded_fallback}' | /usr/bin/base64 -d > {pending}; fi || exit 1\n\
         /bin/chmod 0777 {pending} && /bin/mv -f {pending} {hook} && /bin/sync\n"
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

fn is_permission_error(error: &io::Error) -> bool {
    matches!(error.kind(), io::ErrorKind::PermissionDenied)
        || matches!(error.raw_os_error(), Some(code) if code == libc::EPERM)
}

fn race_hook(hook: &str, sdb: &Sdb, check: &mut dyn FnMut() -> bool) -> Result<RaceReport, String> {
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
    let result = {
        let remote = format!("{base}/race/parseinfo.sh");
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut attempts = 0u64;
        let mut success = false;
        while Instant::now() < deadline {
            attempts += 1;
            let _ = sdb.sync_push(hook.as_bytes(), &remote, 0o777);
            if check() {
                success = true;
                break;
            }
            thread::sleep(Duration::from_millis(5));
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
    };
    stop.store(true, Ordering::Relaxed);
    let _ = toggler.join();
    cleanup_race(&race, &real);
    result
}

fn save_backup(paths: &Paths, vendor: &[u8]) -> Result<(), String> {
    if !is_vendor_content(vendor) {
        return Ok(());
    }
    if !paths.backup_path.is_file() {
        save_backup_to(&paths.backup_path, vendor)?;
    }
    if !paths.vendor_backup_path.is_file() {
        let _ = save_backup_to(&paths.vendor_backup_path, vendor);
    }
    Ok(())
}

fn hook_dir_usable(paths: &Paths) -> bool {
    if !paths.hook_dir.is_dir() {
        return false;
    }
    let probe = paths.hook_dir.join(format!(
        ".tizenforge-probe-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    match fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
    {
        Ok(_) => {
            let _ = fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

fn migrate_hooks_owner(paths: &Paths, current: &str) -> Result<(), String> {
    if is_dispatcher(current) {
        return Ok(());
    }
    if current.contains(HOOK_MARKER) {
        if let Some(parent) = paths.previous_hook_path().parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
        }
        write_if_changed(&paths.previous_hook_path(), current.as_bytes(), 0o644)?;
    }
    if current.contains(VETRO_UPDATE_MARKER) {
        let target = paths.hook_dir.join(VETRO_UPDATE_HOOK_NAME);
        if !target.exists() {
            write_if_changed(&target, current.as_bytes(), 0o644)?;
        }
    }
    if current.contains(VETRO_PERSIST_MARKER) {
        let target = paths.hook_dir.join(VETRO_PERSIST_HOOK_NAME);
        if !target.exists() {
            write_if_changed(&target, current.as_bytes(), 0o644)?;
        }
    }
    Ok(())
}

/// Tries the SDB sync race to write the hook as owner.
///
/// If the hook directory is usable from the owner context, it writes the shared dispatcher and the TizenForge hook
/// file. Otherwise it keeps the single-file AWK hook. A different tool's single-file hook is never overwritten.
/// On the initial `sdb-sync-race` root path the owner has no read permission on `parseinfo.sh`, only the write
/// primitive, so `current` is `None` and the single-file hook is the only layout that needs no new directory.
pub fn try_sdb_race(paths: &Paths) -> Result<RaceReport, String> {
    let current = match fs::read_to_string(&paths.hook_path) {
        Ok(text) => Some(text),
        Err(error) if !is_permission_error(&error) => {
            return Err(format!(
                "cannot read {}: {error}",
                paths.hook_path.display()
            ));
        }
        Err(_) => None,
    };
    if let Some(text) = &current
        && !is_tool_hook(text)
        && !is_vendor_content(text.as_bytes())
    {
        return Err(format!(
            "unknown parseinfo.sh at {}; no change",
            paths.hook_path.display()
        ));
    }
    let dir_usable = hook_dir_usable(paths);
    if !dir_usable
        && let Some(text) = &current
        && (text.contains(VETRO_UPDATE_MARKER)
            || text.contains(VETRO_PERSIST_MARKER)
            || is_dispatcher(text))
    {
        return Err(
            "another root tool owns the shared boot hook; run a root-capable update to migrate it"
                .into(),
        );
    }
    let loopback =
        tizenforge_sdb_loopback::connect_restoring(&|message| eprintln!("root: {message}"))?;
    let result = (|| -> Result<RaceReport, String> {
        let hook_path = paths.hook_path.to_string_lossy().into_owned();
        if dir_usable {
            if let Some(text) = &current {
                migrate_hooks_owner(paths, text)?;
                save_backup(paths, text.as_bytes())?;
            }
            let hook = render_hook(paths);
            write_if_changed(
                paths.tizenforge_hook_path().as_path(),
                hook.as_bytes(),
                0o644,
            )?;
            let dispatcher = render_dispatcher(paths);
            if current.as_deref() == Some(dispatcher.as_str()) {
                return Ok(RaceReport::default());
            }
            let mut verify = || match fs::read_to_string(&paths.hook_path) {
                Ok(text) => text == dispatcher,
                Err(_) => matches!(
                    loopback.sdb().sync_stat(&hook_path),
                    Ok(Some(stat)) if stat.size as usize == dispatcher.len()
                ),
            };
            return race_hook(&dispatcher, loopback.sdb(), &mut verify);
        }
        let hook = render_single_hook(paths);
        if let Some(text) = &current {
            if text == &hook {
                return Ok(RaceReport::default());
            }
            save_backup(paths, text.as_bytes())?;
        }
        let mut verify = || match fs::read_to_string(&paths.hook_path) {
            Ok(text) => text == hook,
            Err(_) => matches!(
                loopback.sdb().sync_stat(&hook_path),
                Ok(Some(stat)) if stat.size as usize == hook.len()
            ),
        };
        race_hook(&hook, loopback.sdb(), &mut verify)
    })();
    if let Err(error) = loopback.close() {
        eprintln!("root: cannot restore the vconf key: {error}");
    }
    if result.is_ok() {
        mark_hook_installed(paths);
    }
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

/// Removes a result file of the marker handshake.
fn remove_if_present(path: &Path) {
    let _ = fs::remove_file(path);
}

/// Removes old result files that do not belong to `token`.
pub fn clean_bootstrap_results(token: &str) {
    let directory = Path::new(tizenforge_root_core::marker::STAGING_DIR);
    let Ok(entries) = fs::read_dir(directory) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        let Some(rest) = name.strip_prefix(tizenforge_root_core::marker::RESULT_PREFIX) else {
            continue;
        };
        if !rest.starts_with(token) {
            let _ = fs::remove_file(entry.path());
        }
    }
}

/// Reads and consumes the marker of the host CLI. Returns `None` when no valid request is present.
pub fn take_bootstrap_request() -> Option<tizenforge_root_core::marker::Request> {
    let path = PathBuf::from(tizenforge_root_core::marker::request_path());
    let text = fs::read_to_string(&path).ok()?;
    remove_if_present(&path);
    tizenforge_root_core::marker::parse_request(&text)
}

/// Writes the result of the marker handshake for `token`.
pub fn write_bootstrap_result(token: &str, ok: bool) {
    let path = PathBuf::from(tizenforge_root_core::marker::result_path(token, ok));
    let data: &[u8] = if ok { b"ok\n" } else { b"failed\n" };
    if let Err(error) = write_private(&path, data, 0o644) {
        eprintln!("root bootstrap: cannot write the result: {error}");
    }
}

/// Reads the marker, runs `install`, calls `after`, and writes the result.
pub fn run_bootstrap_with(
    paths: &Paths,
    install: impl FnOnce(&Paths) -> Result<RaceReport, String>,
    after: impl FnOnce(&tizenforge_root_core::marker::Request) -> Result<(), String>,
) -> Result<RaceReport, String> {
    let Some(request) = take_bootstrap_request() else {
        return Err("no bootstrap request is present".into());
    };
    clean_bootstrap_results(&request.token);
    let result = install(paths).and_then(|report| {
        after(&request)?;
        Ok(report)
    });
    write_bootstrap_result(&request.token, result.is_ok());
    result
}

/// Reads the marker, runs the SDB sync race, calls `after`, and writes the result.
pub fn run_bootstrap(
    paths: &Paths,
    after: impl FnOnce(&tizenforge_root_core::marker::Request) -> Result<(), String>,
) -> Result<RaceReport, String> {
    run_bootstrap_with(paths, try_sdb_race, after)
}

#[cfg(test)]
mod tests {
    use super::*;

    const VENDOR: &str = "#!/bin/bash\necho '__REPO__' > /proc/target_version\n";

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
        fs::create_dir_all(base.join("tmp")).unwrap();
        fs::write(etc.join("parseinfo.sh"), VENDOR.as_bytes()).unwrap();
        let paths = Paths::in_root(&base, package, data);
        (Temp(base), paths)
    }

    fn add_package_files(paths: &Paths) {
        fs::write(
            paths.package_root.join("bin/TizenForge.Loader.dll"),
            b"loader",
        )
        .unwrap();
        fs::write(paths.package_root.join("bin/tfdotnet"), b"host").unwrap();
        fs::write(
            paths
                .package_root
                .join("res/app/libtizenforge_root_service.so"),
            b"service",
        )
        .unwrap();
    }

    #[test]
    fn the_hook_keeps_target_version_and_has_a_decoded_supervisor() {
        let (temp, paths) = test_paths();
        let hook = render_hook(&paths);
        assert!(hook.starts_with("#!/usr/bin/awk -f\n"));
        assert!(hook.contains(HOOK_MARKER));
        assert!(hook.contains("/usr/bin/base64 -d"));
        assert!(!hook.contains("/proc/target_version"));
        let single = render_single_hook(&paths);
        assert!(single.contains("/proc/target_version"));
        let dispatcher = render_dispatcher(&paths);
        assert!(dispatcher.starts_with("#!/usr/bin/awk -f\n"));
        assert!(dispatcher.contains(DISPATCHER_MARKER));
        assert!(dispatcher.contains("/proc/target_version"));
        assert!(dispatcher.contains("root-hooks.d"));
        assert!(dispatcher.contains("/usr/bin/awk -f"));
        assert!(dispatcher.contains("/bin/sh <"));
        assert_eq!(base64_encode(b"hello"), "aGVsbG8=");
        assert_eq!(base64_encode(b"f"), "Zg==");
        let supervisor = render_supervisor(&paths);
        assert!(supervisor.contains("libtizenforge_root_service.so"));
        assert!(supervisor.contains("TizenForge.Loader.dll"));
        assert!(supervisor.contains("--library libtizenforge_root_service.so"));
        assert!(supervisor.contains("/bin/cp -f"));
        assert!(supervisor.contains("$PACKAGE/bin/tfdotnet"));
        assert!(supervisor.contains("tizenforge-root-view"));
        assert!(supervisor.contains("RUNTIME=\"$DIR/runtime\""));
        assert!(supervisor.contains("FILES=\"tfdotnet libtfloader.so TizenForge.Loader.dll TizenForge.Loader.deps.json TizenForge.Loader.runtimeconfig.json res/app/libtizenforge_root_service.so\""));
        assert!(supervisor.contains("/bin/chsmack -a _ \"$RUNTIME/$f\""));
        assert!(supervisor.contains("while /bin/umount \"$VIEW/$f\" 2>/dev/null; do :; done"));
        assert!(supervisor.contains("while /bin/umount \"$RUNTIME/$f\" 2>/dev/null; do :; done"));
        assert!(supervisor.contains("/bin/mount --bind \"$RUNTIME/$f\" \"$RUNTIME/$f\""));
        assert!(
            supervisor.contains("/bin/mount -o remount,ro,bind \"$RUNTIME/$f\" \"$RUNTIME/$f\"")
        );
        assert!(supervisor.contains("/bin/mount --bind \"$RUNTIME/$f\" \"$VIEW/$f\""));
        assert!(supervisor.contains("/bin/mount -o remount,ro,bind \"$VIEW/$f\" \"$VIEW/$f\""));
        assert!(supervisor.contains("/bin/mount --bind \"$VIEW/$f\" \"$VIEW/$f\""));
        assert!(!supervisor.contains("/bin/mount --bind \"$RUNTIME\" \"$VIEW\""));
        assert!(supervisor.contains("TizenForge.Loader.deps.json"));
        assert!(supervisor.contains("TizenForge.Loader.runtimeconfig.json"));
        assert!(supervisor.contains("works() { \"$1\" >/dev/null 2>&1; [ $? -eq 2 ]; }"));
        assert!(
            supervisor
                .contains("works_loader() { [ -n \"$LD\" ] && [ -x \"$LD\" ] && [ -f \"$1\" ]")
        );
        assert!(supervisor.contains("if works \"$VIEW/tfdotnet\""));
        assert!(supervisor.contains("elif works_loader \"$VIEW/tfdotnet\""));
        assert!(supervisor.contains("elif works \"$RUNTIME/tfdotnet\""));
        assert!(supervisor.contains("elif works_loader \"$RUNTIME/tfdotnet\""));
        assert!(supervisor.contains("HOST=\"$VIEW/tfdotnet\"; MODE=loaderhost"));
        assert!(supervisor.contains("\"$LD\" \"$HOST\" TizenForge.Loader.dll"));
        assert!(supervisor.contains("LOCK=\"$RUNDIR/tizenforge-root-supervisor.lock\""));
        assert!(supervisor.contains("TIZENFORGE_ROOT_SUPERVISOR"));
        assert!(supervisor.contains("trap '/bin/rm -rf \"$LOCK\" 2>/dev/null' EXIT"));
        assert!(supervisor.contains("/usr/share/dotnet.tizen/netcoreapp/corerun"));
        assert!(supervisor.contains("/usr/bin/dotnet-inhouse"));
        assert!(supervisor.contains("/usr/bin/dotnet"));
        assert!(supervisor.contains("\"$HOST\" TizenForge.Loader.dll"));
        assert!(supervisor.contains("--base-dir \"$VIEW\""));
        assert!(supervisor.contains("--data-dir \"$DATA\""));
        drop(temp);
    }

    #[test]
    fn the_supervisor_script_is_valid_bash() {
        if !Path::new("/bin/bash").is_file() {
            return;
        }
        let (temp, paths) = test_paths();
        let status = std::process::Command::new("/bin/bash")
            .arg("-n")
            .arg("-c")
            .arg(render_supervisor(&paths))
            .status()
            .unwrap();
        assert!(status.success());
        drop(temp);
    }

    #[test]
    fn outside_a_tv_the_hook_does_not_claim_a_missing_ini() {
        assert!(!render_dispatcher(&Paths::default_tv()).contains("Parse"));
    }

    #[test]
    fn the_dispatcher_bytes_match_the_vetro_writer() {
        let expected = r#"#!/usr/bin/awk -f
# ROOT-HOOK-DISPATCHER-v1
BEGIN {
  repo = ""; model = "";
  while ((getline l < "/etc/prd_info.ini") > 0) {
    if (l ~ /^Build=/) { split(l, a, "="); v = a[2]; sub(/;.*/, "", v); repo = v }
    if (l ~ /^Model=/) { split(l, a, "="); v = a[2]; sub(/;.*/, "", v); model = v }
  }
  close("/etc/prd_info.ini");
  if (repo != "" && model != "") {
    printf "__%s__%s\n", repo, model > "/proc/target_version";
    close("/proc/target_version");
  }
  system("H='/opt/etc/root-hooks.d'; L='/tmp/root-hooks.log'; for h in \"$H\"/*.sh; do [ -f \"$h\" ] || continue; IFS= read -r f < \"$h\"; case \"$f\" in *awk*) /usr/bin/awk -f \"$h\" >> \"$L\" 2>&1 & ;; *) /bin/sh < \"$h\" >> \"$L\" 2>&1 & ;; esac; done");
  exit 0
}
"#;
        assert_eq!(render_dispatcher(&Paths::default_tv()), expected);
    }

    #[test]
    fn the_root_hook_writes_the_dispatcher_and_hook_file_and_restores_the_vendor_script() {
        let (temp, paths) = test_paths();
        install_hook_root(&paths).unwrap();
        assert!(hook_present(&paths));
        assert!(hook_current(&paths));
        assert!(is_dispatcher(
            &fs::read_to_string(&paths.hook_path).unwrap()
        ));
        assert_eq!(
            fs::read_to_string(paths.tizenforge_hook_path()).unwrap(),
            render_hook(&paths)
        );
        assert_eq!(
            fs::read_to_string(&paths.vendor_backup_path).unwrap(),
            VENDOR
        );
        assert_eq!(fs::read_to_string(&paths.backup_path).unwrap(), VENDOR);
        restore_hook_root(&paths).unwrap();
        assert_eq!(fs::read_to_string(&paths.hook_path).unwrap(), VENDOR);
        assert!(!paths.tizenforge_hook_path().exists());
        assert!(!hook_present(&paths));
        drop(temp);
    }

    #[test]
    fn repeated_root_installs_are_idempotent_and_keep_other_hooks() {
        let (temp, paths) = test_paths();
        ensure_hook_dir(&paths).unwrap();
        let vetro = format!("#!/usr/bin/awk -f\n# {VETRO_UPDATE_MARKER}\nBEGIN {{ print 1 }}\n");
        fs::write(paths.hook_dir.join(VETRO_UPDATE_HOOK_NAME), &vetro).unwrap();
        install_hook_root(&paths).unwrap();
        let hook_before = fs::read(&paths.hook_path).unwrap();
        let tf_before = fs::read(paths.tizenforge_hook_path()).unwrap();
        install_hook_root(&paths).unwrap();
        assert_eq!(fs::read(&paths.hook_path).unwrap(), hook_before);
        assert_eq!(fs::read(paths.tizenforge_hook_path()).unwrap(), tf_before);
        assert_eq!(
            fs::read_to_string(paths.hook_dir.join(VETRO_UPDATE_HOOK_NAME)).unwrap(),
            vetro
        );
        restore_hook_root(&paths).unwrap();
        assert_eq!(
            fs::read_to_string(paths.hook_dir.join(VETRO_UPDATE_HOOK_NAME)).unwrap(),
            vetro
        );
        assert!(is_dispatcher(
            &fs::read_to_string(&paths.hook_path).unwrap()
        ));
        assert!(!paths.tizenforge_hook_path().exists());
        drop(temp);
    }

    #[test]
    fn the_root_install_migrates_an_old_tizenforge_hook() {
        let (temp, paths) = test_paths();
        let old_hook = format!("#!/usr/bin/awk -f\n# {HOOK_MARKER}\nold hook\n");
        fs::write(&paths.hook_path, &old_hook).unwrap();
        fs::write(&paths.backup_path, VENDOR.as_bytes()).unwrap();
        install_hook_root(&paths).unwrap();
        assert_eq!(
            fs::read_to_string(paths.previous_hook_path()).unwrap(),
            old_hook
        );
        assert_eq!(
            fs::read_to_string(&paths.vendor_backup_path).unwrap(),
            VENDOR
        );
        assert!(is_dispatcher(
            &fs::read_to_string(&paths.hook_path).unwrap()
        ));
        assert_eq!(
            fs::read_to_string(paths.tizenforge_hook_path()).unwrap(),
            render_hook(&paths)
        );
        drop(temp);
    }

    #[test]
    fn the_root_install_migrates_a_vetro_update_hook_and_keeps_it_running() {
        let (temp, paths) = test_paths();
        let vetro = format!("#!/usr/bin/awk -f\n# {VETRO_UPDATE_MARKER} v1\nBEGIN {{ print 2 }}\n");
        fs::write(&paths.hook_path, &vetro).unwrap();
        fs::write(
            paths.hook_path.with_file_name("parseinfo.sh.vetro-orig"),
            VENDOR.as_bytes(),
        )
        .unwrap();
        install_hook_root(&paths).unwrap();
        assert_eq!(
            fs::read_to_string(paths.hook_dir.join(VETRO_UPDATE_HOOK_NAME)).unwrap(),
            vetro
        );
        assert_eq!(
            fs::read_to_string(&paths.vendor_backup_path).unwrap(),
            VENDOR
        );
        assert!(is_dispatcher(
            &fs::read_to_string(&paths.hook_path).unwrap()
        ));
        assert!(paths.tizenforge_hook_path().is_file());
        restore_hook_root(&paths).unwrap();
        assert_eq!(
            fs::read_to_string(paths.hook_dir.join(VETRO_UPDATE_HOOK_NAME)).unwrap(),
            vetro
        );
        assert!(is_dispatcher(
            &fs::read_to_string(&paths.hook_path).unwrap()
        ));
        drop(temp);
    }

    #[test]
    fn the_root_install_migrates_a_vetro_persist_hook() {
        let (temp, paths) = test_paths();
        let vetro = format!("#!/usr/bin/awk -f\n# {VETRO_PERSIST_MARKER}\nBEGIN {{ print 3 }}\n");
        fs::write(&paths.hook_path, &vetro).unwrap();
        fs::write(
            paths.hook_path.with_file_name("parseinfo.sh.physmap-orig"),
            VENDOR.as_bytes(),
        )
        .unwrap();
        install_hook_root(&paths).unwrap();
        assert_eq!(
            fs::read_to_string(paths.hook_dir.join(VETRO_PERSIST_HOOK_NAME)).unwrap(),
            vetro
        );
        assert_eq!(
            fs::read_to_string(&paths.vendor_backup_path).unwrap(),
            VENDOR
        );
        drop(temp);
    }

    #[test]
    fn the_root_install_script_saves_the_vendor_hook_and_marks_installed() {
        if !Path::new("/usr/bin/base64").is_file() || !Path::new("/bin/sh").is_file() {
            return;
        }
        let (temp, paths) = test_paths();
        add_package_files(&paths);
        let status = std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg(install_script(&paths))
            .status()
            .unwrap();
        assert!(status.success());
        assert!(hook_present(&paths) && hook_current(&paths));
        assert!(is_dispatcher(
            &fs::read_to_string(&paths.hook_path).unwrap()
        ));
        assert_eq!(
            fs::read_to_string(&paths.vendor_backup_path).unwrap(),
            VENDOR
        );
        assert_eq!(fs::read_to_string(&paths.backup_path).unwrap(), VENDOR);
        assert!(hook_installed(&paths));
        drop(temp);
    }

    #[test]
    fn the_root_install_script_migrates_a_vetro_hook() {
        if !Path::new("/usr/bin/base64").is_file() || !Path::new("/bin/sh").is_file() {
            return;
        }
        let (temp, paths) = test_paths();
        add_package_files(&paths);
        let vetro = format!("#!/usr/bin/awk -f\n# {VETRO_UPDATE_MARKER} v1\nBEGIN {{ print 2 }}\n");
        fs::write(&paths.hook_path, &vetro).unwrap();
        fs::write(
            paths.hook_path.with_file_name("parseinfo.sh.vetro-orig"),
            VENDOR.as_bytes(),
        )
        .unwrap();
        let status = std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg(install_script(&paths))
            .status()
            .unwrap();
        assert!(status.success());
        assert_eq!(
            fs::read_to_string(paths.hook_dir.join(VETRO_UPDATE_HOOK_NAME)).unwrap(),
            vetro
        );
        assert_eq!(
            fs::read_to_string(&paths.vendor_backup_path).unwrap(),
            VENDOR
        );
        assert!(hook_current(&paths));
        drop(temp);
    }

    #[test]
    fn the_restore_command_keeps_the_dispatcher_when_other_hooks_remain() {
        if !Path::new("/usr/bin/base64").is_file() || !Path::new("/bin/sh").is_file() {
            return;
        }
        let (temp, paths) = test_paths();
        install_hook_root(&paths).unwrap();
        let other = paths.hook_dir.join(VETRO_UPDATE_HOOK_NAME);
        fs::write(&other, b"#!/bin/sh\necho other\n").unwrap();
        let status = std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg(restore_command(&paths))
            .status()
            .unwrap();
        assert!(status.success());
        assert!(is_dispatcher(
            &fs::read_to_string(&paths.hook_path).unwrap()
        ));
        assert!(!paths.tizenforge_hook_path().exists());
        assert!(other.is_file());
        drop(temp);
    }

    #[test]
    fn the_restore_command_restores_the_vendor_hook_when_the_last_hook_goes() {
        if !Path::new("/usr/bin/base64").is_file() || !Path::new("/bin/sh").is_file() {
            return;
        }
        let (temp, paths) = test_paths();
        install_hook_root(&paths).unwrap();
        let status = std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg(restore_command(&paths))
            .status()
            .unwrap();
        assert!(status.success());
        assert_eq!(fs::read_to_string(&paths.hook_path).unwrap(), VENDOR);
        assert!(!paths.tizenforge_hook_path().exists());
        drop(temp);
    }

    #[test]
    fn the_restore_uses_the_fallback_awk_hook_without_a_backup() {
        let (temp, paths) = test_paths();
        install_hook_root(&paths).unwrap();
        fs::remove_file(&paths.vendor_backup_path).unwrap();
        fs::remove_file(&paths.backup_path).unwrap();
        restore_hook_root(&paths).unwrap();
        assert_eq!(
            fs::read_to_string(&paths.hook_path).unwrap(),
            tizenforge_root_core::vendor::HOOK
        );
        assert!(!paths.tizenforge_hook_path().exists());
        drop(temp);
    }

    #[test]
    fn the_dispatcher_starts_hook_files_in_name_order_with_their_interpreter() {
        if !Path::new("/usr/bin/awk").is_file() || !Path::new("/bin/sh").is_file() {
            return;
        }
        let (temp, paths) = test_paths();
        ensure_hook_dir(&paths).unwrap();
        let marker = temp.0.join("started");
        let sh_hook = paths.hook_dir.join("10-sh.sh");
        fs::write(
            &sh_hook,
            format!("#!/bin/sh\necho sh >> {}\n", marker.display()),
        )
        .unwrap();
        let awk_hook = paths.hook_dir.join("20-awk.sh");
        fs::write(
            &awk_hook,
            format!(
                "#!/usr/bin/awk -f\nBEGIN {{ system(\"echo awk >> {}\") }}\n",
                marker.display()
            ),
        )
        .unwrap();
        let dispatcher = render_dispatcher(&paths);
        fs::write(&paths.hook_path, dispatcher).unwrap();
        let status = std::process::Command::new("/usr/bin/awk")
            .arg("-f")
            .arg(&paths.hook_path)
            .status();
        let Ok(status) = status else {
            drop(temp);
            return;
        };
        assert!(status.success());
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            if let Ok(text) = fs::read_to_string(&marker)
                && text.contains("sh")
                && text.contains("awk")
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let text = fs::read_to_string(&marker).unwrap();
        assert!(text.contains("sh"), "{text}");
        assert!(text.contains("awk"), "{text}");
        drop(temp);
    }

    #[test]
    fn the_root_install_skips_when_the_package_is_missing() {
        let (temp, paths) = test_paths();
        assert!(!install_hook_if_present(&paths).unwrap());
        assert_eq!(fs::read_to_string(&paths.hook_path).unwrap(), VENDOR);
        drop(temp);
    }

    #[test]
    fn the_install_marker_records_a_hook_without_reading_it() {
        let (temp, paths) = test_paths();
        assert!(!hook_installed(&paths));
        mark_hook_installed(&paths);
        assert!(hook_installed(&paths));
        clear_hook_marker(&paths);
        assert!(!hook_installed(&paths));
        drop(temp);
    }

    #[test]
    fn the_backup_keeps_the_first_vendor_script() {
        let (temp, paths) = test_paths();
        save_backup(&paths, VENDOR.as_bytes()).unwrap();
        save_backup(&paths, b"#!/bin/bash\necho other > /proc/target_version\n").unwrap();
        assert_eq!(fs::read_to_string(&paths.backup_path).unwrap(), VENDOR);
        assert_eq!(
            fs::read_to_string(&paths.vendor_backup_path).unwrap(),
            VENDOR
        );
        fs::remove_file(&paths.backup_path).unwrap();
        fs::remove_file(&paths.vendor_backup_path).unwrap();
        save_backup(&paths, format!("# {HOOK_MARKER}\n").as_bytes()).unwrap();
        assert!(!paths.backup_path.exists());
        assert!(!paths.vendor_backup_path.exists());
        save_backup(&paths, format!("# {VETRO_UPDATE_MARKER}\n").as_bytes()).unwrap();
        assert!(!paths.backup_path.exists());
        drop(temp);
    }

    #[test]
    fn hook_status_recognizes_the_single_file_fallback() {
        let (temp, paths) = test_paths();
        fs::write(&paths.hook_path, render_single_hook(&paths)).unwrap();
        assert!(hook_current(&paths));
        assert!(hook_installed(&paths));
        assert!(hook_present(&paths));
        drop(temp);
    }

    #[test]
    fn an_unknown_parseinfo_is_refused_without_side_effects() {
        if !Path::new("/usr/bin/base64").is_file() || !Path::new("/bin/sh").is_file() {
            return;
        }
        let (temp, paths) = test_paths();
        add_package_files(&paths);
        let unknown = "#!/bin/bash\necho custom\n";
        fs::write(&paths.hook_path, unknown).unwrap();
        let error = install_hook_root(&paths).unwrap_err();
        assert!(error.contains("unknown parseinfo.sh"), "{error}");
        assert_eq!(fs::read_to_string(&paths.hook_path).unwrap(), unknown);
        assert!(!paths.hook_dir.exists());
        let status = std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg(install_script(&paths))
            .status()
            .unwrap();
        assert!(!status.success());
        assert_eq!(fs::read_to_string(&paths.hook_path).unwrap(), unknown);
        assert!(!paths.hook_dir.exists());
        drop(temp);
    }

    #[test]
    fn the_fallback_vendor_hook_is_accepted_as_vendor() {
        let (temp, paths) = test_paths();
        fs::write(&paths.hook_path, tizenforge_root_core::vendor::HOOK).unwrap();
        install_hook_root(&paths).unwrap();
        assert_eq!(
            fs::read_to_string(&paths.vendor_backup_path).unwrap(),
            tizenforge_root_core::vendor::HOOK
        );
        assert!(hook_current(&paths));
        drop(temp);
    }
}
