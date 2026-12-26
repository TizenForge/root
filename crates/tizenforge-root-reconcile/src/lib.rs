//! Read-only vfs bind reconcile for TizenForge app code folders.
//!
//! UEP on Tizen 3 accepts unsigned code only from a read-only `vdfs` mount
//! (`SfdUepCheckRWVDFS`). This crate finds TizenForge wrapper packages, mounts
//! `bin` and `res/app` read-only, removes stale mounts and writes a boot done
//! marker. The same process also serves the reconcile socket of the root
//! service and the synchronous trigger used by installers.

use std::collections::HashSet;
use std::ffi::OsStr;
use std::fs;
use std::io::{self, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// The default package scan roots. Tizen 7 keeps the real package folders under
/// `/opt/usr/apps`; Tizen 3 can expose them through `apps_rw`.
pub const DEFAULT_SCAN_ROOTS: &[&str] = &["/opt/usr/apps", "/opt/usr/home/owner/apps_rw"];
/// A marker file in the package folder that marks a TizenForge app.
pub const MARKER_FILE: &str = "res/tizenforge-app";
/// The wrapper manifest metadata key. A wrapper has it in `tizen-manifest.xml`.
pub const METADATA_KEY: &str = "http://tizenforge.github.io/metadata/apk.package";
/// The code folders of a package, relative to the package root.
pub const CODE_FOLDERS: &[&str] = &["bin", "res/app"];
/// The marker that the boot hook writes before it starts the root service.
pub const EXPECTED_MARKER: &str = "/run/tizenforge-reconcile.expected";
/// The done marker that the reconcile pass writes.
pub const DONE_MARKER: &str = "/run/tizenforge-reconcile.done";
/// The default socket of the root service reconcile trigger.
pub const DEFAULT_SOCKET: &str = "/run/tizenforge-root-reconcile.sock";
/// The environment variable that overrides the socket path.
pub const SOCKET_ENV: &str = "TIZENFORGE_RECONCILE_SOCKET";
/// The environment variable that overrides the reconcile profile.
pub const PROFILE_ENV: &str = "TIZENFORGE_RECONCILE_PROFILE";
/// The environment variable that overrides the low-frequency scan interval.
pub const SCAN_SECONDS_ENV: &str = "TIZENFORGE_RECONCILE_SCAN_SECONDS";
/// The default low-frequency fallback scan interval in seconds. `0` disables it.
pub const DEFAULT_SCAN_SECONDS: u64 = 60;
/// The marker format version.
pub const MARKER_VERSION: u32 = 1;
/// The maximum mount stack depth that one target can have.
const MAX_MOUNT_STACK: usize = 16;

/// The mount namespace layout of the TV.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Profile {
    /// Tizen 3 has a shared mount namespace: bind, then remount read-only.
    Tizen3,
    /// Tizen 4+ launchpad uses slave mount namespaces: bind, remount read-only, then bind once more.
    Tizen4Plus,
}

impl Profile {
    /// Reads the profile from the environment or from `/etc/os-release`.
    pub fn detect() -> Profile {
        if let Ok(value) = std::env::var(PROFILE_ENV) {
            match value.trim().to_ascii_lowercase().as_str() {
                "tizen3" | "3" | "t3" => return Profile::Tizen3,
                "tizen4" | "tizen4plus" | "4" | "7" | "t4" | "t7" => return Profile::Tizen4Plus,
                _ => {}
            }
        }
        if let Ok(text) = fs::read_to_string("/etc/os-release")
            && let Some(version) = field(&text, "VERSION_ID")
            && let Some(major) = version
                .split('.')
                .next()
                .and_then(|part| part.parse::<u32>().ok())
            && major <= 3
        {
            return Profile::Tizen3;
        }
        Profile::Tizen4Plus
    }
}

fn field(text: &str, key: &str) -> Option<String> {
    for line in text.lines() {
        let line = line.trim();
        let Some(rest) = line.strip_prefix(key) else {
            continue;
        };
        let Some(rest) = rest.strip_prefix('=') else {
            continue;
        };
        return Some(rest.trim().trim_matches('"').to_string());
    }
    None
}

/// A mount from `/proc/self/mountinfo` or `/proc/mounts`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MountEntry {
    pub id: Option<u64>,
    pub target: PathBuf,
    pub fstype: String,
    pub options: String,
}

impl MountEntry {
    pub fn is_read_only(&self) -> bool {
        self.options.split(',').any(|option| option == "ro")
    }

    pub fn is_vdfs(&self) -> bool {
        self.fstype.starts_with("vdfs")
    }

    pub fn is_read_only_vdfs(&self) -> bool {
        self.is_read_only() && self.is_vdfs()
    }
}

/// Decodes the octal escapes of `/proc` mount paths.
fn decode_mount_path(text: &str) -> PathBuf {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'\\' && index + 3 < bytes.len() {
            let digits = &bytes[index + 1..index + 4];
            if digits.iter().all(|digit| (b'0'..=b'7').contains(digit)) {
                let value = (digits[0] - b'0') * 64 + (digits[1] - b'0') * 8 + (digits[2] - b'0');
                out.push(value);
                index += 4;
                continue;
            }
        }
        out.push(bytes[index]);
        index += 1;
    }
    PathBuf::from(OsStr::from_bytes(&out))
}

/// Parses the text of `/proc/self/mountinfo`.
pub fn parse_mountinfo(text: &str) -> Vec<MountEntry> {
    let mut mounts = Vec::new();
    for line in text.lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        let Some(separator) = fields.iter().position(|field| *field == "-") else {
            continue;
        };
        if separator < 6 || separator + 2 >= fields.len() {
            continue;
        }
        let Ok(id) = fields[0].parse::<u64>() else {
            continue;
        };
        let target = decode_mount_path(fields[4]);
        let options = fields[5].to_string();
        let fstype = fields[separator + 1].to_string();
        mounts.push(MountEntry {
            id: Some(id),
            target,
            fstype,
            options,
        });
    }
    mounts
}

/// Parses the text of `/proc/mounts`.
pub fn parse_mounts(text: &str) -> Vec<MountEntry> {
    let mut mounts = Vec::new();
    for line in text.lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() < 4 {
            continue;
        }
        mounts.push(MountEntry {
            id: None,
            target: decode_mount_path(fields[1]),
            fstype: fields[2].to_string(),
            options: fields[3].to_string(),
        });
    }
    mounts
}

/// Reads the live mount table of the process namespace.
pub fn read_mounts() -> io::Result<Vec<MountEntry>> {
    match fs::read_to_string("/proc/self/mountinfo") {
        Ok(text) => Ok(parse_mountinfo(&text)),
        Err(_) => Ok(parse_mounts(&fs::read_to_string("/proc/mounts")?)),
    }
}

/// The mount operations of a reconcile pass.
pub trait MountState {
    fn mounts(&mut self) -> Result<Vec<MountEntry>, String>;
    fn bind(&mut self, path: &Path) -> Result<(), String>;
    fn remount_read_only(&mut self, path: &Path) -> Result<(), String>;
    fn unmount(&mut self, path: &Path) -> Result<(), String>;
}

/// The real mount state of the TV. Uses `/proc/self/mountinfo` and the mount
/// and umount tools with argument lists, without a shell.
pub struct SystemMountState;

fn tool(name: &str) -> String {
    for directory in ["/bin", "/usr/bin", "/sbin", "/usr/sbin"] {
        let path = Path::new(directory).join(name);
        if path.is_file() {
            return path.to_string_lossy().into_owned();
        }
    }
    name.to_string()
}

fn run_tool(arguments: &[&OsStr], path_for_error: &Path) -> Result<(), String> {
    let program = tool(arguments[0].to_string_lossy().as_ref());
    let output = Command::new(&program)
        .args(&arguments[1..])
        .output()
        .map_err(|error| {
            format!(
                "cannot start {program} for {}: {error}",
                path_for_error.display()
            )
        })?;
    if output.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let message = if stderr.trim().is_empty() {
        stdout.trim()
    } else {
        stderr.trim()
    };
    Err(format!(
        "{program} {} failed: {message}",
        arguments[1..]
            .iter()
            .map(|a| a.to_string_lossy())
            .collect::<Vec<_>>()
            .join(" ")
    ))
}

impl MountState for SystemMountState {
    fn mounts(&mut self) -> Result<Vec<MountEntry>, String> {
        read_mounts().map_err(|error| format!("cannot read /proc/self/mountinfo: {error}"))
    }

    fn bind(&mut self, path: &Path) -> Result<(), String> {
        let mount = OsStr::new("mount");
        let bind = OsStr::new("--bind");
        run_tool(&[mount, bind, path.as_os_str(), path.as_os_str()], path)
    }

    fn remount_read_only(&mut self, path: &Path) -> Result<(), String> {
        let mount = OsStr::new("mount");
        let options = OsStr::new("-o");
        let remount = OsStr::new("remount,ro,bind");
        run_tool(&[mount, options, remount, path.as_os_str()], path)
    }

    fn unmount(&mut self, path: &Path) -> Result<(), String> {
        let umount = OsStr::new("umount");
        run_tool(&[umount, path.as_os_str()], path)
    }
}

/// One mount target and the result of its reconcile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReconcileReport {
    pub scanned: usize,
    pub marked: usize,
    pub mounted: usize,
    pub unmounted: usize,
    pub unchanged: usize,
    pub errors: Vec<String>,
}

impl ReconcileReport {
    pub fn ok(&self) -> bool {
        self.errors.is_empty()
    }
}

/// The options of one reconcile pass.
#[derive(Debug, Clone)]
pub struct Options {
    pub scan_roots: Vec<PathBuf>,
    pub profile: Profile,
    pub done_path: PathBuf,
}

impl Default for Options {
    fn default() -> Options {
        Options {
            scan_roots: DEFAULT_SCAN_ROOTS.iter().map(PathBuf::from).collect(),
            profile: Profile::detect(),
            done_path: PathBuf::from(DONE_MARKER),
        }
    }
}

impl Options {
    pub fn for_profile(profile: Profile) -> Options {
        Options {
            profile,
            ..Options::default()
        }
    }
}

fn is_code_folder_path(path: &Path) -> bool {
    let Some(name) = path.file_name() else {
        return false;
    };
    if name == "bin" {
        return true;
    }
    name == "app" && path.parent().and_then(Path::file_name) == Some(OsStr::new("res"))
}

fn canonical_or_self(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// The package folder has the TizenForge wrapper marker. The marker is either
/// the explicit `res/tizenforge-app` file or the wrapper metadata key.
fn has_marker(package: &Path) -> bool {
    if package.join(MARKER_FILE).is_file() {
        return true;
    }
    fs::read_to_string(package.join("tizen-manifest.xml"))
        .is_ok_and(|manifest| manifest.contains(METADATA_KEY))
}

struct Scan {
    scanned: usize,
    marked: usize,
    folders: Vec<PathBuf>,
}

fn scan(roots: &[PathBuf]) -> Scan {
    let mut seen_packages = HashSet::new();
    let mut seen_folders = HashSet::new();
    let mut folders = Vec::new();
    let mut scanned = 0;
    let mut marked = 0;
    for root in roots {
        let root = canonical_or_self(root);
        let Ok(entries) = fs::read_dir(&root) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(metadata) = fs::metadata(&path) else {
                continue;
            };
            if !metadata.is_dir() {
                continue;
            }
            let package = canonical_or_self(&path);
            if !seen_packages.insert(package.clone()) {
                continue;
            }
            scanned += 1;
            if !has_marker(&package) {
                continue;
            }
            marked += 1;
            for folder in CODE_FOLDERS {
                let candidate = package.join(folder);
                let Ok(metadata) = fs::metadata(&candidate) else {
                    continue;
                };
                if !metadata.is_dir() {
                    continue;
                }
                let real = canonical_or_self(&candidate);
                if !is_code_folder_path(&real) || !real.starts_with(&root) {
                    continue;
                }
                if seen_folders.insert(real.clone()) {
                    folders.push(real);
                }
            }
        }
    }
    folders.sort();
    Scan {
        scanned,
        marked,
        folders,
    }
}

fn mounts_for(mounts: &[MountEntry], target: &Path) -> Vec<MountEntry> {
    let target = canonical_or_self(target);
    mounts
        .iter()
        .filter(|entry| entry.target == target || canonical_or_self(&entry.target) == target)
        .cloned()
        .collect()
}

fn topmost(entries: &[MountEntry]) -> Option<&MountEntry> {
    entries
        .iter()
        .enumerate()
        .max_by_key(|(index, entry)| (entry.id.unwrap_or(*index as u64), *index))
        .map(|(_, entry)| entry)
}

fn unmount_stack(state: &mut dyn MountState, target: &Path, report: &mut ReconcileReport) -> bool {
    let mut removed_any = false;
    for _ in 0..MAX_MOUNT_STACK {
        let mounts = match state.mounts() {
            Ok(mounts) => mounts,
            Err(error) => {
                report.errors.push(error);
                return removed_any;
            }
        };
        if mounts_for(&mounts, target).is_empty() {
            return removed_any;
        }
        match state.unmount(target) {
            Ok(()) => {
                report.unmounted += 1;
                removed_any = true;
            }
            Err(error) => {
                report.errors.push(error);
                return removed_any;
            }
        }
    }
    report.errors.push(format!(
        "the mount stack of {} is deeper than {MAX_MOUNT_STACK}",
        target.display()
    ));
    removed_any
}

fn mount_read_only(
    state: &mut dyn MountState,
    target: &Path,
    profile: Profile,
    report: &mut ReconcileReport,
) -> bool {
    if let Err(error) = state.bind(target) {
        report.errors.push(error);
        return false;
    }
    if let Err(error) = state.remount_read_only(target) {
        report.errors.push(error);
        return false;
    }
    if profile == Profile::Tizen4Plus
        && let Err(error) = state.bind(target)
    {
        report.errors.push(error);
        return false;
    }
    let mounts = match state.mounts() {
        Ok(mounts) => mounts,
        Err(error) => {
            report.errors.push(error);
            return false;
        }
    };
    let entries = mounts_for(&mounts, target);
    match topmost(&entries) {
        Some(entry) if entry.is_read_only_vdfs() => {
            report.mounted += 1;
            true
        }
        Some(entry) => {
            report.errors.push(format!(
                "{} is mounted with fstype {} and options {} after the read-only bind",
                target.display(),
                entry.fstype,
                entry.options
            ));
            false
        }
        None => {
            report.errors.push(format!(
                "{} has no mount after the read-only bind",
                target.display()
            ));
            false
        }
    }
}

fn managed_target(entry: &MountEntry, roots: &[PathBuf]) -> bool {
    if !is_code_folder_path(&entry.target) {
        return false;
    }
    let target = canonical_or_self(&entry.target);
    roots.iter().any(|root| {
        let root = canonical_or_self(root);
        target.starts_with(&root) || entry.target.starts_with(&root)
    })
}

/// Runs one reconcile pass against the given mount state.
pub fn reconcile_with(options: &Options, state: &mut dyn MountState) -> ReconcileReport {
    let scan = scan(&options.scan_roots);
    let mut report = ReconcileReport {
        scanned: scan.scanned,
        marked: scan.marked,
        mounted: 0,
        unmounted: 0,
        unchanged: 0,
        errors: Vec::new(),
    };
    let desired: HashSet<PathBuf> = scan.folders.iter().cloned().collect();
    let initial = match state.mounts() {
        Ok(mounts) => mounts,
        Err(error) => {
            report.errors.push(error);
            return report;
        }
    };
    // Remove stale bind mounts first. A read-only mount can block a package update.
    let mut stale_targets = Vec::new();
    for entry in &initial {
        if managed_target(entry, &options.scan_roots) {
            let target = canonical_or_self(&entry.target);
            if !desired.contains(&target) && !stale_targets.contains(&target) {
                stale_targets.push(target);
            }
        }
    }
    for target in stale_targets {
        unmount_stack(state, &target, &mut report);
    }
    for target in &scan.folders {
        let mounts = match state.mounts() {
            Ok(mounts) => mounts,
            Err(error) => {
                report.errors.push(error);
                continue;
            }
        };
        let entries = mounts_for(&mounts, target);
        match topmost(&entries) {
            Some(entry) if entry.is_read_only_vdfs() => report.unchanged += 1,
            Some(_) => {
                unmount_stack(state, target, &mut report);
                mount_read_only(state, target, options.profile, &mut report);
            }
            None => {
                mount_read_only(state, target, options.profile, &mut report);
            }
        }
    }
    report
}

/// Runs one reconcile pass against the real mount table.
pub fn reconcile(options: &Options) -> ReconcileReport {
    let mut state = SystemMountState;
    reconcile_with(options, &mut state)
}

/// Removes the read-only code mounts of one package before the package manager changes it.
pub fn unmount_package_with(
    options: &Options,
    package_id: &str,
    state: &mut dyn MountState,
) -> ReconcileReport {
    let mut report = ReconcileReport {
        scanned: 0,
        marked: 0,
        mounted: 0,
        unmounted: 0,
        unchanged: 0,
        errors: Vec::new(),
    };
    if !valid_package_id(package_id) {
        report
            .errors
            .push(format!("{package_id} is not a valid package ID"));
        return report;
    }
    let initial = match state.mounts() {
        Ok(mounts) => mounts,
        Err(error) => {
            report.errors.push(error);
            return report;
        }
    };
    let mut targets = Vec::new();
    for root in &options.scan_roots {
        for folder in CODE_FOLDERS {
            let candidate = root.join(package_id).join(folder);
            let canonical = canonical_or_self(&candidate);
            for target in [candidate, canonical] {
                if !targets.contains(&target) && !mounts_for(&initial, &target).is_empty() {
                    targets.push(target);
                }
            }
        }
    }
    for target in targets {
        unmount_stack(state, &target, &mut report);
    }
    report
}

/// Removes the read-only code mounts of one package on the real mount table.
pub fn unmount_package(options: &Options, package_id: &str) -> ReconcileReport {
    let mut state = SystemMountState;
    unmount_package_with(options, package_id, &mut state)
}

/// The completed reconcile pass in the done marker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DoneStatus {
    pub version: u32,
    pub profile: String,
    pub scanned: usize,
    pub marked: usize,
    pub mounted: usize,
    pub unmounted: usize,
    pub unchanged: usize,
    pub errors: usize,
    pub timestamp: u64,
}

impl DoneStatus {
    pub fn encode(&self) -> String {
        format!(
            "version {}\nprofile {}\nscanned {}\nmarked {}\nmounted {}\nunmounted {}\nunchanged {}\nerrors {}\ntimestamp {}\n",
            self.version,
            self.profile,
            self.scanned,
            self.marked,
            self.mounted,
            self.unmounted,
            self.unchanged,
            self.errors,
            self.timestamp
        )
    }

    pub fn parse(text: &str) -> Option<DoneStatus> {
        let mut status = DoneStatus {
            version: 0,
            profile: String::new(),
            scanned: 0,
            marked: 0,
            mounted: 0,
            unmounted: 0,
            unchanged: 0,
            errors: 0,
            timestamp: 0,
        };
        for line in text.lines() {
            let (key, value) = line.split_once(' ')?;
            match key {
                "version" => status.version = value.parse().ok()?,
                "profile" => status.profile = value.to_string(),
                "scanned" => status.scanned = value.parse().ok()?,
                "marked" => status.marked = value.parse().ok()?,
                "mounted" => status.mounted = value.parse().ok()?,
                "unmounted" => status.unmounted = value.parse().ok()?,
                "unchanged" => status.unchanged = value.parse().ok()?,
                "errors" => status.errors = value.parse().ok()?,
                "timestamp" => status.timestamp = value.parse().ok()?,
                _ => {}
            }
        }
        (status.version == MARKER_VERSION).then_some(status)
    }
}

fn now_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

fn write_atomic(path: &Path, data: &[u8], mode: u32) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let name = path.file_name().and_then(OsStr::to_str).unwrap_or("marker");
    let pending = path.with_file_name(format!(".{name}.{}.tmp", std::process::id()));
    let _ = fs::remove_file(&pending);
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&pending)?;
    file.write_all(data)?;
    file.sync_all()?;
    drop(file);
    fs::set_permissions(&pending, fs::Permissions::from_mode(mode))?;
    fs::rename(&pending, path)
}

/// Writes the done marker after a reconcile pass.
pub fn write_done_marker(
    path: &Path,
    profile: Profile,
    report: &ReconcileReport,
) -> io::Result<()> {
    let status = DoneStatus {
        version: MARKER_VERSION,
        profile: match profile {
            Profile::Tizen3 => "tizen3".into(),
            Profile::Tizen4Plus => "tizen4plus".into(),
        },
        scanned: report.scanned,
        marked: report.marked,
        mounted: report.mounted,
        unmounted: report.unmounted,
        unchanged: report.unchanged,
        errors: report.errors.len(),
        timestamp: now_seconds(),
    };
    write_atomic(path, status.encode().as_bytes(), 0o644)
}

/// Runs a pass and writes the done marker.
pub fn reconcile_and_mark(options: &Options) -> ReconcileReport {
    let report = reconcile(options);
    if let Err(error) = write_done_marker(&options.done_path, options.profile, &report) {
        eprintln!(
            "reconcile: cannot write {}: {error}",
            options.done_path.display()
        );
    }
    report
}

/// Writes the expected marker before the root service starts. Startup waits for
/// the done marker only when this file exists.
pub fn mark_expected(path: &Path) -> io::Result<()> {
    write_atomic(
        path,
        format!("version {MARKER_VERSION}\n").as_bytes(),
        0o644,
    )
}

/// Reads the done marker.
pub fn read_done(path: &Path) -> Option<DoneStatus> {
    DoneStatus::parse(&fs::read_to_string(path).ok()?)
}

/// Waits for the done marker after the expected marker exists. Returns `Ok(None)`
/// when no pass is expected.
pub fn wait_for_done(
    done: &Path,
    expected: &Path,
    timeout: Duration,
) -> io::Result<Option<DoneStatus>> {
    if !expected.exists() {
        return Ok(None);
    }
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(status) = read_done(done) {
            return Ok(Some(status));
        }
        if Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!("no reconcile done marker at {}", done.display()),
            ));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// The commands of the reconcile trigger socket.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReconcileRequest {
    Run,
    Status,
    /// Removes the read-only code mounts of one package before its update or removal.
    Unmount(String),
}

impl ReconcileRequest {
    pub fn encode(&self) -> Vec<u8> {
        match self {
            ReconcileRequest::Run => b"RUN\n".to_vec(),
            ReconcileRequest::Status => b"STATUS\n".to_vec(),
            ReconcileRequest::Unmount(id) => format!("UNMOUNT {id}\n").into_bytes(),
        }
    }

    pub fn parse(line: &str) -> Option<ReconcileRequest> {
        let text = line.trim();
        match text {
            "RUN" => Some(ReconcileRequest::Run),
            "STATUS" => Some(ReconcileRequest::Status),
            _ => text
                .strip_prefix("UNMOUNT ")
                .filter(|id| valid_package_id(id))
                .map(|id| ReconcileRequest::Unmount(id.to_string())),
        }
    }
}

/// Checks that a package ID is safe as one path segment.
pub fn valid_package_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 200
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

/// The default reconcile trigger socket path.
pub fn socket_path() -> PathBuf {
    std::env::var_os(SOCKET_ENV)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(DEFAULT_SOCKET))
}

/// Sends one request to the reconcile trigger socket and reads the text reply.
pub fn request_socket(
    socket: &Path,
    request: ReconcileRequest,
    timeout: Duration,
) -> io::Result<String> {
    let mut stream = UnixStream::connect(socket)?;
    stream.set_read_timeout(Some(timeout))?;
    stream.set_write_timeout(Some(timeout))?;
    stream.write_all(&request.encode())?;
    stream.shutdown(std::net::Shutdown::Write)?;
    let mut reply = String::new();
    stream.read_to_string(&mut reply)?;
    Ok(reply)
}

/// The interval of the optional low-frequency fallback scan. Zero disables it.
pub fn scan_interval() -> Option<Duration> {
    let seconds = match std::env::var(SCAN_SECONDS_ENV) {
        Ok(value) => value.trim().parse::<u64>().unwrap_or(DEFAULT_SCAN_SECONDS),
        Err(_) => DEFAULT_SCAN_SECONDS,
    };
    (seconds > 0).then(|| Duration::from_secs(seconds))
}

/// The text reply for the status request.
pub fn status_text(done_path: &Path) -> String {
    match read_done(done_path) {
        Some(status) => status.encode(),
        None => "no reconcile pass yet\n".to_string(),
    }
}

/// The text reply for a completed run.
pub fn report_text(report: &ReconcileReport) -> String {
    let mut text = format!(
        "scanned {}\nmarked {}\nmounted {}\nunmounted {}\nunchanged {}\nerrors {}\n",
        report.scanned,
        report.marked,
        report.mounted,
        report.unmounted,
        report.unchanged,
        report.errors.len()
    );
    for error in &report.errors {
        text.push_str("error ");
        text.push_str(error);
        text.push('\n');
    }
    text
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

    fn temp() -> Temp {
        let base = std::env::temp_dir().join(format!(
            "tizenforge-reconcile-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&base).unwrap();
        Temp(base)
    }

    fn package(base: &Path, id: &str, marked: bool) {
        let root = base.join("apps").join(id);
        fs::create_dir_all(root.join("bin")).unwrap();
        fs::create_dir_all(root.join("res/app")).unwrap();
        fs::create_dir_all(root.join("data")).unwrap();
        if marked {
            fs::write(
                root.join("tizen-manifest.xml"),
                format!("<metadata key=\"{METADATA_KEY}\" value=\"x\"/>"),
            )
            .unwrap();
        }
    }

    #[derive(Default)]
    struct Fake {
        mounts: Vec<MountEntry>,
        next_id: u64,
        actions: Vec<String>,
    }

    impl Fake {
        fn entries(&self, target: &Path) -> Vec<MountEntry> {
            mounts_for(&self.mounts, target)
        }
    }

    impl MountState for Fake {
        fn mounts(&mut self) -> Result<Vec<MountEntry>, String> {
            Ok(self.mounts.clone())
        }

        fn bind(&mut self, path: &Path) -> Result<(), String> {
            self.next_id += 1;
            self.actions.push(format!("bind {}", path.display()));
            let read_only = self.entries(path).iter().any(MountEntry::is_read_only);
            let target = canonical_or_self(path);
            self.mounts.push(MountEntry {
                id: Some(self.next_id),
                target,
                fstype: "vdfs".into(),
                options: if read_only {
                    "ro,relatime".into()
                } else {
                    "rw,relatime".into()
                },
            });
            Ok(())
        }

        fn remount_read_only(&mut self, path: &Path) -> Result<(), String> {
            self.actions.push(format!("remount,ro {}", path.display()));
            let target = canonical_or_self(path);
            for entry in &mut self.mounts {
                if entry.target == target {
                    entry.options = "ro,relatime".into();
                }
            }
            Ok(())
        }

        fn unmount(&mut self, path: &Path) -> Result<(), String> {
            self.actions.push(format!("umount {}", path.display()));
            let target = canonical_or_self(path);
            let matches: Vec<usize> = self
                .mounts
                .iter()
                .enumerate()
                .filter(|(_, entry)| entry.target == target)
                .map(|(index, _)| index)
                .collect();
            let Some(index) = matches
                .iter()
                .copied()
                .max_by_key(|index| (self.mounts[*index].id, *index))
            else {
                return Err(format!("not mounted: {}", path.display()));
            };
            self.mounts.remove(index);
            Ok(())
        }
    }

    fn options(base: &Path, profile: Profile) -> Options {
        Options {
            scan_roots: vec![base.join("apps")],
            profile,
            done_path: base.join("done"),
        }
    }

    #[test]
    fn tizen3_mounts_with_two_steps_and_is_idempotent() {
        let temp = temp();
        package(&temp.0, "a", true);
        package(&temp.0, "b", false);
        let mut state = Fake::default();
        let options = options(&temp.0, Profile::Tizen3);
        let report = reconcile_with(&options, &mut state);
        assert!(report.ok(), "{:?}", report.errors);
        assert_eq!((report.scanned, report.marked), (2, 1));
        assert_eq!(report.mounted, 2);
        assert_eq!(
            state.actions,
            vec![
                format!("bind {}", temp.0.join("apps/a/bin").display()),
                format!("remount,ro {}", temp.0.join("apps/a/bin").display()),
                format!("bind {}", temp.0.join("apps/a/res/app").display()),
                format!("remount,ro {}", temp.0.join("apps/a/res/app").display()),
            ]
        );
        let again = reconcile_with(&options, &mut state);
        assert!(again.ok());
        assert_eq!(again.unchanged, 2);
        assert_eq!(again.mounted, 0);
    }

    #[test]
    fn tizen4plus_adds_the_third_bind() {
        let temp = temp();
        package(&temp.0, "a", true);
        let mut state = Fake::default();
        let options = options(&temp.0, Profile::Tizen4Plus);
        let report = reconcile_with(&options, &mut state);
        assert!(report.ok(), "{:?}", report.errors);
        assert_eq!(
            state
                .actions
                .iter()
                .filter(|action| action.starts_with("bind"))
                .count(),
            4
        );
        assert_eq!(
            state
                .actions
                .iter()
                .filter(|action| action.starts_with("remount"))
                .count(),
            2
        );
        for folder in ["bin", "res/app"] {
            let entries = state.entries(&temp.0.join("apps/a").join(folder));
            assert_eq!(entries.len(), 2);
            assert!(topmost(&entries).unwrap().is_read_only_vdfs());
        }
    }

    #[test]
    fn stale_and_unmarked_mounts_are_removed() {
        let temp = temp();
        package(&temp.0, "a", true);
        let mut state = Fake::default();
        let options = options(&temp.0, Profile::Tizen4Plus);
        let report = reconcile_with(&options, &mut state);
        assert!(report.ok());
        fs::remove_dir_all(temp.0.join("apps/a")).unwrap();
        state.actions.clear();
        let report = reconcile_with(&options, &mut state);
        assert!(report.ok(), "{:?}", report.errors);
        assert_eq!(report.mounted, 0);
        assert!(report.unmounted >= 2);
        assert!(state.mounts.is_empty(), "{:?}", state.mounts);
    }

    #[test]
    fn a_rw_bind_is_replaced_with_a_read_only_mount() {
        let temp = temp();
        package(&temp.0, "a", true);
        let mut state = Fake::default();
        let folder = canonical_or_self(&temp.0.join("apps/a/bin"));
        state.mounts.push(MountEntry {
            id: Some(1),
            target: folder.clone(),
            fstype: "vdfs".into(),
            options: "rw".into(),
        });
        let options = options(&temp.0, Profile::Tizen3);
        let report = reconcile_with(&options, &mut state);
        assert!(report.ok(), "{:?}", report.errors);
        assert!(
            state
                .entries(&folder)
                .iter()
                .all(|entry| entry.is_read_only_vdfs())
        );
    }

    #[test]
    fn the_done_marker_round_trips() {
        let temp = temp();
        let report = ReconcileReport {
            scanned: 3,
            marked: 2,
            mounted: 4,
            unmounted: 1,
            unchanged: 0,
            errors: vec!["x".into()],
        };
        let path = temp.0.join("done");
        write_done_marker(&path, Profile::Tizen4Plus, &report).unwrap();
        let status = read_done(&path).unwrap();
        assert_eq!((status.version, status.scanned, status.errors), (1, 3, 1));
        assert_eq!(status.profile, "tizen4plus");
    }

    #[test]
    fn wait_for_done_returns_none_without_the_expected_marker() {
        let temp = temp();
        let result = wait_for_done(
            &temp.0.join("done"),
            &temp.0.join("expected"),
            Duration::from_millis(10),
        )
        .unwrap();
        assert!(result.is_none());
        mark_expected(&temp.0.join("expected")).unwrap();
        fs::write(
            temp.0.join("done"),
            DoneStatus {
                version: 1,
                profile: "tizen3".into(),
                scanned: 1,
                marked: 1,
                mounted: 2,
                unmounted: 0,
                unchanged: 0,
                errors: 0,
                timestamp: 1,
            }
            .encode(),
        )
        .unwrap();
        let result = wait_for_done(
            &temp.0.join("done"),
            &temp.0.join("expected"),
            Duration::from_millis(50),
        )
        .unwrap()
        .unwrap();
        assert_eq!(result.mounted, 2);
    }

    #[test]
    fn mountinfo_parses_escaped_paths_and_stacks() {
        let text = "41 24 179:21 /a\\040b /opt/usr/apps/p/bin rw,relatime shared:12 - vdfs /dev/block rw\n42 41 179:21 /a\\040b /opt/usr/apps/p/bin ro,relatime - vdfs /dev/block rw\n";
        let mounts = parse_mountinfo(text);
        assert_eq!(mounts.len(), 2);
        assert_eq!(mounts[0].target, PathBuf::from("/opt/usr/apps/p/bin"));
        assert_eq!(mounts[0].fstype, "vdfs");
        assert!(mounts[1].is_read_only_vdfs());
        assert_eq!(
            topmost(&mounts_for(&mounts, Path::new("/opt/usr/apps/p/bin")))
                .unwrap()
                .id,
            Some(42)
        );
    }

    #[test]
    fn marker_detection_accepts_the_manifest_and_the_marker_file() {
        let temp = temp();
        package(&temp.0, "a", true);
        assert!(has_marker(&temp.0.join("apps/a")));
        let other = temp.0.join("apps/b");
        fs::create_dir_all(other.join("res")).unwrap();
        fs::write(other.join(MARKER_FILE), b"").unwrap();
        assert!(has_marker(&other));
        let plain = temp.0.join("apps/c");
        fs::create_dir_all(&plain).unwrap();
        assert!(!has_marker(&plain));
    }

    #[test]
    fn a_code_folder_outside_the_scan_root_is_not_mounted() {
        let temp = temp();
        package(&temp.0, "a", true);
        fs::remove_dir_all(temp.0.join("apps/a/bin")).unwrap();
        fs::create_dir_all(temp.0.join("outside")).unwrap();
        std::os::unix::fs::symlink(temp.0.join("outside"), temp.0.join("apps/a/bin")).unwrap();
        let mut state = Fake::default();
        let report = reconcile_with(&options(&temp.0, Profile::Tizen3), &mut state);
        assert!(report.ok());
        assert_eq!(report.mounted, 1);
        assert!(
            state
                .actions
                .iter()
                .all(|action| !action.contains("outside"))
        );
    }

    #[test]
    fn socket_requests_round_trip() {
        let temp = temp();
        let path = temp.0.join("sock");
        let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut line = String::new();
            stream.read_to_string(&mut line).unwrap();
            ReconcileRequest::parse(&line)
        });
        let _ = request_socket(&path, ReconcileRequest::Run, Duration::from_secs(1)).unwrap();
        assert_eq!(server.join().unwrap(), Some(ReconcileRequest::Run));
    }

    #[test]
    fn unmount_request_round_trips_and_rejects_paths() {
        let request = ReconcileRequest::Unmount("org.example.app".into());
        assert_eq!(
            ReconcileRequest::parse("UNMOUNT org.example.app\n"),
            Some(ReconcileRequest::Unmount("org.example.app".into()))
        );
        assert_eq!(request.encode(), b"UNMOUNT org.example.app\n");
        assert_eq!(ReconcileRequest::parse("UNMOUNT ../etc"), None);
        assert_eq!(ReconcileRequest::parse("UNMOUNT "), None);
        assert_eq!(ReconcileRequest::parse("UNMOUNT a/b"), None);
    }

    #[test]
    fn unmount_package_removes_only_its_code_mounts() {
        let temp = temp();
        package(&temp.0, "a", true);
        package(&temp.0, "b", true);
        let options = options(&temp.0, Profile::Tizen3);
        let mut state = Fake::default();
        let report = reconcile_with(&options, &mut state);
        assert!(report.ok());
        let report = unmount_package_with(&options, "a", &mut state);
        assert!(report.ok(), "{:?}", report.errors);
        assert!(
            state
                .mounts
                .iter()
                .all(|entry| !entry.target.starts_with(temp.0.join("apps/a")))
        );
        assert!(
            state
                .mounts
                .iter()
                .any(|entry| entry.target.starts_with(temp.0.join("apps/b")))
        );
    }
}
