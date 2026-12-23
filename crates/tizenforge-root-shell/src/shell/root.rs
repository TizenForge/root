use crate::shell::agent::{self, RootConnection};
use crate::shell::crypto::random_bytes;
use crate::shell::payload::{self, Runtime};
use crate::shell::platform::{self, RootBackend};
use crate::shell::preflight;
use crate::shell::vddebug;
use crate::shell::{Error, Result, agent_error, sdb_error};
use std::ffi::CString;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::os::unix::io::{AsRawFd, FromRawFd};
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};
use tizenforge_root_core::agent::{
    CommandOutput, MAX_COMMAND_TIMEOUT_MS, MIN_COMMAND_TIMEOUT_MS, base64_encode, hex_encode,
};
use tizenforge_root_core::bootstrap::staging::ON_DEMAND_ROOT;
use tizenforge_root_core::bootstrap::{RsaSigner, build_package, build_package_with_signer};
use tizenforge_sdb::{Sdb, dotnet_gate_refused};

const STAGE: &str = tizenforge_root_core::bootstrap::staging::STAGING_ROOT;
const STAGE_KEEP: usize = 3;
const START_TIMEOUT: Duration = Duration::from_secs(30);
const VDDEBUG_LINK_PREFIX: &str = "/tmp/tf-";
const VDDEBUG_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_SIGNING_KEY_BYTES: usize = 16 * 1024;

/// A root session on the TV: the authenticated loopback connection to the root agent launched through either the
/// archive route (Tizen 4-9) or the debug menu route (Tizen 10).
///
/// The session ends on drop or [`RootShell::stop`]. The agent exits when the connection closes.
pub struct RootShell {
    connection: RootConnection,
    package: String,
    stopped: bool,
}

impl Drop for RootShell {
    fn drop(&mut self) {
        if !self.stopped {
            self.connection.close();
            let _ = cleanup_package(&self.package);
        }
    }
}

impl RootShell {
    /// Starts a root agent on the TV through the SDB connection `sdb`.
    pub fn start(sdb: &Sdb) -> Result<RootShell> {
        let mut shell = RootShell::start_agent(sdb)?;
        // The legacy route keeps the persistent root service after this shell ends when its package is installed.
        let _ = shell.install_boot_hook();
        Ok(shell)
    }

    fn start_agent(sdb: &Sdb) -> Result<RootShell> {
        launch_agent(sdb)?.accept()
    }

    /// Saves the vendor boot hook and writes the TizenForge boot hook through this root session.
    pub fn install_boot_hook(&mut self) -> Result<()> {
        let paths = tizenforge_root_bootstrap::Paths::default_tv();
        self.install_boot_hook_for(&paths)
    }

    /// Saves the vendor boot hook and writes the TizenForge boot hook at `paths` through this root session.
    pub fn install_boot_hook_for(
        &mut self,
        paths: &tizenforge_root_bootstrap::Paths,
    ) -> Result<()> {
        let script = tizenforge_root_bootstrap::install_script(paths);
        let output = self.run_with_timeout(&script, Duration::from_secs(30))?;
        if output.timed_out {
            return Err(agent_error("the boot hook install timed out"));
        }
        if output.exit_code != 0 {
            let detail = String::from_utf8_lossy(&output.stderr).trim().to_string();
            return Err(agent_error(format!(
                "the boot hook install failed with exit code {}{}",
                output.exit_code,
                if detail.is_empty() {
                    String::new()
                } else {
                    format!(": {detail}")
                }
            )));
        }
        Ok(())
    }

    /// Runs `command` as root with `timeout`. A timeout of 0 is refused; values under 100 ms are raised to 100 ms and
    /// values above 120 s are refused.
    pub fn run_with_timeout(&mut self, command: &str, timeout: Duration) -> Result<CommandOutput> {
        let millis = timeout.as_millis();
        if millis == 0 || millis > MAX_COMMAND_TIMEOUT_MS as u128 {
            return Err(agent_error("invalid command timeout"));
        }
        let millis = (millis as u64).max(MIN_COMMAND_TIMEOUT_MS);
        self.connection.execute(command, millis)
    }

    /// Stops the agent and removes the staging files of this session.
    pub fn stop(mut self) -> Result<()> {
        let result = self.connection.shutdown();
        let _ = cleanup_package(&self.package);
        self.stopped = true;
        result
    }
}

struct PendingAgent {
    listener: TcpListener,
    secret: [u8; 32],
    package: String,
}

fn launch_agent(sdb: &Sdb) -> Result<PendingAgent> {
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let port = listener.local_addr()?.port();
    let secret = random_bytes::<32>()?;
    let package = format!("archive-root-{}", hex_encode(&random_bytes::<8>()?));
    bootstrap_with_fallback(sdb, &package, |sdb, backend, paced| {
        bootstrap(sdb, backend, &package, port, &secret, paced)
    })?;
    Ok(PendingAgent {
        listener,
        secret,
        package,
    })
}

impl PendingAgent {
    fn accept(self) -> Result<RootShell> {
        let connection = match agent::accept_agent(&self.listener, &self.secret, START_TIMEOUT) {
            Ok(connection) => connection,
            Err(error) => {
                let _ = cleanup_package(&self.package);
                return Err(error);
            }
        };
        Ok(RootShell {
            connection,
            package: self.package,
            stopped: false,
        })
    }
}

/// Starts a root agent through the archive or debug menu route and installs the boot hook with `paths`.
pub fn install_boot_hook_via_legacy_route(
    sdb: &Sdb,
    paths: &tizenforge_root_bootstrap::Paths,
) -> Result<()> {
    let mut shell = RootShell::start_agent(sdb)?;
    let result = shell.install_boot_hook_for(paths);
    let stop = shell.stop();
    result.and(stop)
}

/// Connects to the TV-local SDB service, starts a legacy root agent and installs the boot hook with `paths`.
///
/// The archive route targets old firmware and saves the vendor boot hook backup as root.
/// The debug menu route targets Tizen 10. The loopback vconf override ends before the agent connects.
pub fn install_boot_hook_loopback(
    paths: &tizenforge_root_bootstrap::Paths,
    log: &dyn Fn(&str),
) -> Result<(), String> {
    let loopback = tizenforge_sdb_loopback::connect_restoring(log)?;
    let launched = launch_agent(loopback.sdb());
    if let Err(error) = loopback.close() {
        log(&format!("warning: cannot restore the vconf key: {error}"));
    }
    let pending = launched.map_err(|error| format!("the legacy root route failed: {error}"))?;
    let mut shell = pending
        .accept()
        .map_err(|error| format!("the legacy root route failed: {error}"))?;
    let result = shell.install_boot_hook_for(paths);
    let stop = shell.stop();
    result
        .and(stop)
        .map_err(|error| format!("the legacy root route failed: {error}"))
}

/// Starts the persistent root session daemon and reuses the PKCS#8 RSA key in `key_file`.
///
/// The archive backend creates `key_file` with mode 0600 when it is missing. Other backends do not use it.
/// The caller must validate the daemon with a PING and remove the directory with [`cleanup_session`] if it does not start.
pub fn start_session_with_key_file(
    sdb: &Sdb,
    secret: &[u8; 32],
    port: u16,
    idle_seconds: u64,
    key_file: &Path,
) -> Result<String> {
    start_session_inner(sdb, secret, port, idle_seconds, Some(key_file))
}

struct SessionOptions<'a> {
    secret: &'a [u8; 32],
    port: u16,
    idle_seconds: u64,
    key_file: Option<&'a Path>,
}

fn start_session_inner(
    sdb: &Sdb,
    secret: &[u8; 32],
    port: u16,
    idle_seconds: u64,
    key_file: Option<&Path>,
) -> Result<String> {
    let package = format!("archive-root-{}", hex_encode(&random_bytes::<8>()?));
    let directory = format!("{STAGE}/{package}");
    let options = SessionOptions {
        secret,
        port,
        idle_seconds,
        key_file,
    };
    bootstrap_with_fallback(sdb, &package, |sdb, backend, paced| {
        bootstrap_session(sdb, backend, &package, &options, paced)
    })?;
    Ok(directory)
}

/// Removes a session staging directory and its signed on-demand files.
///
/// The function refuses directories outside the staging root or with an invalid package name.
pub fn cleanup_session(directory: &str) -> Result<()> {
    let prefix = format!("{STAGE}/");
    let Some(package) = directory.strip_prefix(&prefix) else {
        return Err(agent_error("invalid session directory"));
    };
    if !valid_package_name(package) {
        return Err(agent_error("invalid session directory"));
    }
    cleanup_package(package)
}

fn bootstrap_with_fallback<T>(
    sdb: &Sdb,
    package: &str,
    mut run: impl FnMut(&Sdb, RootBackend, bool) -> Result<T>,
) -> Result<T> {
    let platform_version = platform::release_platform_version();
    let override_value = std::env::var("TIZENFORGE_ROOT_BACKEND").ok();
    let backend =
        platform::bootstrap_backend_for(platform_version.as_deref(), override_value.as_deref());
    let mut result = run(sdb, backend, false);
    if let Err(error) = &result
        && backend == RootBackend::Archive
        && platform::allows_vddebug_fallback(platform_version.as_deref())
        && archive_blocked(error)
    {
        let _ = cleanup_package(package);
        result = run(sdb, RootBackend::VddebugMenu, true);
    }
    if let Err(error) = result {
        let _ = cleanup_package(package);
        return Err(error);
    }
    result
}

fn archive_launch(package: &str) -> String {
    format!(
        "/usr/bin/dotnet {STAGE}/{package}/TizenForge.Loader.dll --library libtizenforge_root_archive.so -- {package}"
    )
}

fn run_vddebug_script(sdb: &Sdb, link: &str, paced: bool) -> Result<()> {
    let command = format!("cat {link}/l.sh|/bin/sh");
    match vddebug::run(sdb, &command, VDDEBUG_TIMEOUT, paced) {
        Ok(()) => Ok(()),
        Err(error) if paced && !error.to_string().contains("refuses the task name") => {
            vddebug::run(sdb, &command, VDDEBUG_TIMEOUT, false)
        }
        Err(error) => Err(error),
    }
}

fn bootstrap(
    sdb: &Sdb,
    backend: RootBackend,
    package: &str,
    port: u16,
    secret: &[u8; 32],
    vddebug_paced: bool,
) -> Result<()> {
    match backend {
        RootBackend::Archive => bootstrap_archive(sdb, package, port, secret),
        RootBackend::VddebugMenu => bootstrap_vddebug(sdb, package, port, secret, vddebug_paced),
        RootBackend::Physmap => Err(agent_error(
            "the physmap backend does not use an SDB bootstrap",
        )),
        RootBackend::SdbSyncRace => Err(agent_error(
            "the sdb-sync-race backend installs the boot hook and does not start a root agent",
        )),
    }
}

fn bootstrap_session(
    sdb: &Sdb,
    backend: RootBackend,
    package: &str,
    options: &SessionOptions<'_>,
    vddebug_paced: bool,
) -> Result<()> {
    match backend {
        RootBackend::Archive => bootstrap_session_archive(sdb, package, options),
        RootBackend::VddebugMenu => bootstrap_session_vddebug(sdb, package, options, vddebug_paced),
        RootBackend::Physmap => Err(agent_error(
            "the physmap backend does not use an SDB bootstrap",
        )),
        RootBackend::SdbSyncRace => Err(agent_error(
            "the sdb-sync-race backend installs the boot hook and does not start a root agent",
        )),
    }
}

fn bootstrap_archive(sdb: &Sdb, package: &str, port: u16, secret: &[u8; 32]) -> Result<()> {
    let runtime = preflight::check(sdb)?;
    prepare_stage(sdb, package, runtime, port, secret)?;
    let launch = archive_launch(package);
    let (_, output) = sdb.execute_sdk_with_output(&launch)?;
    if dotnet_gate_refused(&output) {
        return Err(sdb_error("the TV refuses .NET appinstall"));
    }
    Ok(())
}

fn bootstrap_vddebug(
    sdb: &Sdb,
    package: &str,
    port: u16,
    secret: &[u8; 32],
    paced: bool,
) -> Result<()> {
    let runtime = preflight::runtime(sdb)?;
    let link = vddebug_link(package)?;
    prepare_vddebug_stage(sdb, package, runtime, port, secret, &link)?;
    run_vddebug_script(sdb, &link, paced)
}

fn bootstrap_session_archive(sdb: &Sdb, package: &str, options: &SessionOptions<'_>) -> Result<()> {
    let runtime = preflight::check(sdb)?;
    prepare_session_stage(
        sdb,
        package,
        runtime,
        options.secret,
        options.port,
        options.idle_seconds,
        options.key_file,
    )?;
    let launch = archive_launch(package);
    let (_, output) = sdb.execute_sdk_with_output(&launch)?;
    if dotnet_gate_refused(&output) {
        return Err(sdb_error("the TV refuses .NET appinstall"));
    }
    Ok(())
}

fn bootstrap_session_vddebug(
    sdb: &Sdb,
    package: &str,
    options: &SessionOptions<'_>,
    paced: bool,
) -> Result<()> {
    let runtime = preflight::runtime(sdb)?;
    let link = vddebug_link(package)?;
    prepare_vddebug_session_stage(
        sdb,
        package,
        runtime,
        options.secret,
        options.port,
        options.idle_seconds,
        &link,
    )?;
    run_vddebug_script(sdb, &link, paced)
}

fn archive_blocked(error: &Error) -> bool {
    matches!(error, Error::Preflight { .. })
        || matches!(error, Error::Sdb(tizenforge_sdb::Error::Protocol(message)) if message == "the TV refuses .NET appinstall")
}

type StagedFile = (String, Vec<u8>, u32);
type ArchiveFile = (String, Vec<u8>);

fn prepare_stage(
    sdb: &Sdb,
    package: &str,
    runtime: Runtime,
    port: u16,
    secret: &[u8; 32],
) -> Result<()> {
    let stage = format!("{STAGE}/{package}");
    let launch = launch_script(&stage, port);
    let token = format!("{}\n", base64_encode(secret));
    stage_archive(
        sdb,
        package,
        runtime,
        launch.as_bytes(),
        vec![("root-agent.token".into(), token.into_bytes(), 0o600)],
        None,
    )
}

fn prepare_session_stage(
    sdb: &Sdb,
    package: &str,
    runtime: Runtime,
    secret: &[u8; 32],
    port: u16,
    idle_seconds: u64,
    key_file: Option<&Path>,
) -> Result<()> {
    let stage = format!("{STAGE}/{package}");
    let launch = session_launch_script(&stage, port, idle_seconds);
    stage_archive(
        sdb,
        package,
        runtime,
        launch.as_bytes(),
        vec![("session.key".into(), secret.to_vec(), 0o600)],
        key_file,
    )
}

fn stage_archive(
    sdb: &Sdb,
    package: &str,
    runtime: Runtime,
    launch: &[u8],
    extra: Vec<StagedFile>,
    key_file: Option<&Path>,
) -> Result<()> {
    let stage = format!("{STAGE}/{package}");
    let on_demand = ON_DEMAND_ROOT.to_string();
    let build = match key_file {
        Some(path) => build_package_with_signer(launch, &load_or_generate_signer(path)?)?,
        None => build_package(launch)?,
    };
    let mut staged: Vec<StagedFile> = payload::files(runtime)?
        .into_iter()
        .map(|(name, data, mode)| (name.to_string(), data, mode))
        .collect();
    staged.push(("public.pem".into(), build.public_pem.clone(), 0o644));
    staged.push(("passwd".into(), build.passwd.clone(), 0o644));
    staged.extend(extra);
    let archives: Vec<ArchiveFile> = vec![
        (format!("{package}.tar.gz"), build.archive.clone()),
        (
            format!("{package}.tar.gz.signature"),
            build.signature.clone(),
        ),
    ];

    match prepare_stage_local(&stage, &on_demand, &staged, &archives) {
        Ok(()) => {}
        Err(error) if staging_permission_denied(&error) => {
            prepare_stage_sdb(sdb, &stage, &on_demand, &staged, &archives)?
        }
        Err(error) => return Err(error),
    }
    let _ = clean_stage(package);
    Ok(())
}

fn prepare_stage_local(
    stage: &str,
    on_demand: &str,
    staged: &[StagedFile],
    archives: &[ArchiveFile],
) -> Result<()> {
    create_stage_directory(stage)?;
    create_stage_directory(on_demand)?;
    for (name, data, mode) in staged {
        write_file(stage, name, data, *mode)?;
    }
    for (name, data) in archives {
        write_file(on_demand, name, data, 0o644)?;
    }
    Ok(())
}

fn prepare_stage_sdb(
    sdb: &Sdb,
    stage: &str,
    on_demand: &str,
    staged: &[StagedFile],
    archives: &[ArchiveFile],
) -> Result<()> {
    let mut command = format!("/bin/mkdir -p {stage} {on_demand}");
    for (name, _, _) in staged {
        if let Some((parent, _)) = name.rsplit_once('/') {
            command.push_str(&format!(" {stage}/{parent}"));
        }
    }
    sdb.execute_sdk_with_output(&command)?;
    let mut chmods = Vec::new();
    for (name, data, mode) in staged {
        let path = format!("{stage}/{name}");
        sdb.sync_push(data, &path, *mode)?;
        chmods.push((path, *mode));
    }
    for (name, data) in archives {
        let path = format!("{on_demand}/{name}");
        sdb.sync_push(data, &path, 0o644)?;
        chmods.push((path, 0o644));
    }
    sdb_chmod(sdb, &chmods)?;
    Ok(())
}

fn vddebug_link(package: &str) -> Result<String> {
    if !valid_package_name(package) {
        return Err(agent_error("invalid package name"));
    }
    let suffix = package.strip_prefix("archive-root-").unwrap_or(package);
    Ok(format!("{VDDEBUG_LINK_PREFIX}{suffix}"))
}

fn prepare_vddebug_stage(
    sdb: &Sdb,
    package: &str,
    runtime: Runtime,
    port: u16,
    secret: &[u8; 32],
    link: &str,
) -> Result<()> {
    let stage = format!("{STAGE}/{package}");
    let launch = vddebug_launch_script(&stage, port);
    let token = format!("{}\n", base64_encode(secret));
    stage_vddebug(
        sdb,
        package,
        runtime,
        launch,
        vec![("root-agent.token".into(), token.into_bytes(), 0o600)],
        link,
    )
}

fn prepare_vddebug_session_stage(
    sdb: &Sdb,
    package: &str,
    runtime: Runtime,
    secret: &[u8; 32],
    port: u16,
    idle_seconds: u64,
    link: &str,
) -> Result<()> {
    let stage = format!("{STAGE}/{package}");
    let launch = vddebug_session_launch_script(&stage, port, idle_seconds);
    stage_vddebug(
        sdb,
        package,
        runtime,
        launch,
        vec![("session.key".into(), secret.to_vec(), 0o600)],
        link,
    )
}

fn stage_vddebug(
    sdb: &Sdb,
    package: &str,
    runtime: Runtime,
    launch: String,
    extra: Vec<StagedFile>,
    link: &str,
) -> Result<()> {
    let stage = format!("{STAGE}/{package}");
    let mut staged: Vec<StagedFile> = payload::files(runtime)?
        .into_iter()
        .map(|(name, data, mode)| (name.to_string(), data, mode))
        .collect();
    staged.extend(extra);
    staged.push(("l.sh".into(), launch.into_bytes(), 0o755));
    match prepare_vddebug_local(&stage, &staged) {
        Ok(()) => {}
        Err(error) if staging_permission_denied(&error) => {
            let mut command = format!("/bin/mkdir -p {stage}");
            for (name, _, _) in &staged {
                if let Some((parent, _)) = name.rsplit_once('/') {
                    command.push_str(&format!(" {stage}/{parent}"));
                }
            }
            sdb.execute_sdk_with_output(&command)?;
            let mut chmods = Vec::new();
            for (name, data, mode) in &staged {
                let path = format!("{stage}/{name}");
                sdb.sync_push(data, &path, *mode)?;
                chmods.push((path, *mode));
            }
            sdb_chmod(sdb, &chmods)?;
        }
        Err(error) => return Err(error),
    }
    set_vddebug_link(&stage, link)?;
    let _ = clean_stage(package);
    Ok(())
}

fn prepare_vddebug_local(stage: &str, staged: &[StagedFile]) -> Result<()> {
    create_stage_directory(stage)?;
    for (name, data, mode) in staged {
        write_file(stage, name, data, *mode)?;
    }
    Ok(())
}

fn vddebug_launch_script(stage: &str, port: u16) -> String {
    format!(
        "#!/bin/sh\ncd {stage} || exit 0\n/usr/bin/dotnet TizenForge.Loader.dll --library libtizenforge_root_agent.so -- \
         127.0.0.1 {port} {stage}/root-agent.token {stage} </dev/null >/dev/null 2>&1 &\nsleep 3\n"
    )
}

fn session_launch_script(stage: &str, port: u16, idle_seconds: u64) -> String {
    format!(
        "#!/bin/sh\nif ! mkdir {stage}/run.once 2>/dev/null; then exit 0; fi\n\
         cd {stage} || exit 0\n\
         nohup /usr/bin/dotnet TizenForge.Loader.dll --library libtizenforge_root_session.so -- \
         {stage} {port} {idle_seconds} </dev/null >{stage}/session.log 2>&1 &\n"
    )
}

fn vddebug_session_launch_script(stage: &str, port: u16, idle_seconds: u64) -> String {
    format!(
        "#!/bin/sh\nif ! mkdir {stage}/run.once 2>/dev/null; then exit 0; fi\n\
         cd {stage} || exit 0\n\
         nohup /usr/bin/dotnet TizenForge.Loader.dll --library libtizenforge_root_session.so -- \
         {stage} {port} {idle_seconds} </dev/null >{stage}/session.log 2>&1 &\nsleep 3\n"
    )
}

fn set_vddebug_link(stage: &str, link: &str) -> Result<()> {
    std::os::unix::fs::symlink(stage, Path::new(link))?;
    Ok(())
}

fn remove_vddebug_link(package: &str) {
    let Ok(link) = vddebug_link(package) else {
        return;
    };
    let link = Path::new(&link);
    if let Ok(target) = fs::read_link(link)
        && target.ends_with(package)
    {
        let _ = fs::remove_file(link);
    }
}

fn staging_permission_denied(error: &Error) -> bool {
    match error {
        Error::Io(error) => {
            error.kind() == std::io::ErrorKind::PermissionDenied
                || matches!(error.raw_os_error(), Some(code) if code == libc::EACCES || code == libc::EPERM || code == libc::EROFS)
        }
        _ => false,
    }
}

fn launch_script(stage: &str, port: u16) -> String {
    format!(
        "#!/bin/sh\ncd {stage} || exit 0\n/usr/bin/dotnet TizenForge.Loader.dll --library libtizenforge_root_agent.so -- \
         127.0.0.1 {port} {stage}/root-agent.token {stage} </dev/null >{stage}/root-agent.log 2>&1 &\n"
    )
}

fn create_stage_directory(path: &str) -> Result<()> {
    if let Ok(metadata) = fs::symlink_metadata(path) {
        if metadata.file_type().is_dir() && !metadata.file_type().is_symlink() {
            return Ok(());
        }
        return Err(agent_error("staging path is not a directory"));
    }
    fs::create_dir_all(path)?;
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.file_type().is_dir() || metadata.file_type().is_symlink() {
        return Err(agent_error("staging path is not a directory"));
    }
    Ok(())
}

fn open_dir_nofollow(path: &str) -> Result<File> {
    let path = CString::new(path).map_err(|_| agent_error("staging path contains NUL"))?;
    let descriptor = unsafe {
        libc::open(
            path.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC | libc::O_NOFOLLOW,
        )
    };
    if descriptor < 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(unsafe { File::from_raw_fd(descriptor) })
}

fn open_child_dir(parent: &File, name: &std::ffi::OsStr, create: bool) -> Result<File> {
    let name =
        CString::new(name.as_bytes()).map_err(|_| agent_error("staging path contains NUL"))?;
    let flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC | libc::O_NOFOLLOW;
    let mut descriptor = unsafe { libc::openat(parent.as_raw_fd(), name.as_ptr(), flags) };
    if descriptor < 0
        && create
        && std::io::Error::last_os_error().raw_os_error() == Some(libc::ENOENT)
    {
        if unsafe { libc::mkdirat(parent.as_raw_fd(), name.as_ptr(), 0o755) } < 0
            && std::io::Error::last_os_error().raw_os_error() != Some(libc::EEXIST)
        {
            return Err(std::io::Error::last_os_error().into());
        }
        descriptor = unsafe { libc::openat(parent.as_raw_fd(), name.as_ptr(), flags) };
    }
    if descriptor < 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(unsafe { File::from_raw_fd(descriptor) })
}

fn write_file(directory: &str, name: &str, data: &[u8], mode: u32) -> Result<()> {
    let relative = Path::new(name);
    if relative.is_absolute() {
        return Err(agent_error("write_file path must be relative"));
    }
    let mut components = Vec::new();
    for component in relative.components() {
        match component {
            std::path::Component::Normal(part) => components.push(part.to_os_string()),
            std::path::Component::CurDir => {}
            _ => return Err(agent_error("write_file path is unsafe")),
        }
    }
    let Some(file_name) = components.pop() else {
        return Err(agent_error("write_file path is empty"));
    };
    let mut directory_fd = open_dir_nofollow(directory)?;
    for component in components {
        directory_fd = open_child_dir(&directory_fd, &component, true)?;
    }
    let file_name = CString::new(file_name.as_bytes())
        .map_err(|_| agent_error("write_file name contains NUL"))?;
    let descriptor = unsafe {
        libc::openat(
            directory_fd.as_raw_fd(),
            file_name.as_ptr(),
            libc::O_WRONLY | libc::O_CREAT | libc::O_TRUNC | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            mode as libc::c_uint,
        )
    };
    if descriptor < 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    let mut file = unsafe { File::from_raw_fd(descriptor) };
    file.write_all(data)?;
    file.set_permissions(fs::Permissions::from_mode(mode))?;
    Ok(())
}

fn shell_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

fn chmod_command(files: &[(String, u32)]) -> String {
    files
        .iter()
        .map(|(path, mode)| format!("/bin/chmod {:o} {}", mode, shell_quote(path)))
        .collect::<Vec<_>>()
        .join(" && ")
}

fn sdb_chmod(sdb: &Sdb, files: &[(String, u32)]) -> Result<()> {
    if files.is_empty() {
        return Ok(());
    }
    sdb.execute_sdk_with_output(&chmod_command(files))?;
    Ok(())
}

fn cleanup_package(package: &str) -> Result<()> {
    if !valid_package_name(package) {
        return Ok(());
    }
    let _ = fs::remove_dir_all(format!("{STAGE}/{package}"));
    let _ = fs::remove_file(format!("{ON_DEMAND_ROOT}/{package}.tar.gz"));
    let _ = fs::remove_file(format!("{ON_DEMAND_ROOT}/{package}.tar.gz.signature"));
    remove_vddebug_link(package);
    Ok(())
}

fn valid_package_name(name: &str) -> bool {
    tizenforge_root_core::bootstrap::staging::valid_package_name(name)
}

fn clean_stage(keep: &str) -> std::io::Result<()> {
    let used = stage_in_use();
    let mut directories = Vec::new();
    for entry in fs::read_dir(STAGE)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name == keep || !valid_package_name(&name) {
            continue;
        }
        let time = entry
            .metadata()
            .and_then(|meta| meta.modified())
            .ok()
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
            .map(|duration| duration.as_secs())
            .unwrap_or(0);
        directories.push((name, time));
    }
    directories.sort_by_key(|entry| std::cmp::Reverse(entry.1));
    let mut spared = std::collections::HashSet::new();
    spared.insert(keep.to_string());
    for (index, (name, _)) in directories.iter().enumerate() {
        if index < STAGE_KEEP - 1 || used.contains(name.as_str()) {
            spared.insert(name.clone());
            continue;
        }
        let _ = fs::remove_dir_all(format!("{STAGE}/{name}"));
        remove_vddebug_link(name);
    }
    if let Ok(entries) = fs::read_dir(ON_DEMAND_ROOT) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let package = name
                .strip_suffix(".tar.gz.signature")
                .or_else(|| name.strip_suffix(".tar.gz"))
                .unwrap_or("");
            if valid_package_name(package) && !spared.contains(package) {
                let _ = fs::remove_file(entry.path());
                remove_vddebug_link(package);
            }
        }
    }
    if let Ok(entries) = fs::read_dir("/tmp") {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let Some(suffix) = name.strip_prefix("tf-") else {
                continue;
            };
            let package = format!("archive-root-{suffix}");
            if valid_package_name(&package) && !spared.contains(&package) {
                remove_vddebug_link(&package);
            }
        }
    }
    Ok(())
}

fn stage_in_use() -> String {
    let mut used = String::new();
    if let Ok(entries) = fs::read_dir("/proc") {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                continue;
            };
            if !name.bytes().all(|byte| byte.is_ascii_digit()) {
                continue;
            }
            if let Ok(cmdline) = fs::read(format!("/proc/{name}/cmdline")) {
                used.push_str(&String::from_utf8_lossy(&cmdline));
                used.push('\n');
            }
        }
    }
    used
}

fn load_or_generate_signer(path: &Path) -> Result<RsaSigner> {
    if let Ok(Some(signer)) = load_signer(path) {
        return Ok(signer);
    }
    let signer = RsaSigner::generate()?;
    let _ = save_signer(path, &signer.to_pkcs8_pem());
    Ok(signer)
}

fn load_signer(path: &Path) -> Result<Option<RsaSigner>> {
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    if !file.metadata()?.is_file() {
        return Err(agent_error("the signing key is not a regular file"));
    }
    let mut pem = Vec::new();
    file.take((MAX_SIGNING_KEY_BYTES + 1) as u64)
        .read_to_end(&mut pem)?;
    if pem.len() > MAX_SIGNING_KEY_BYTES {
        return Err(agent_error("the signing key is too large"));
    }
    Ok(Some(RsaSigner::from_pkcs8_pem(&pem)?))
}

fn save_signer(path: &Path, pem: &[u8]) -> Result<()> {
    let mut temporary = path.as_os_str().to_owned();
    temporary.push(format!(".{}", std::process::id()));
    let temporary = PathBuf::from(temporary);
    let _ = fs::remove_file(&temporary);
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(&temporary)?;
    let result = (|| -> Result<()> {
        file.write_all(pem)?;
        file.sync_all()?;
        fs::rename(&temporary, path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_archive_root_names_are_touched() {
        assert!(valid_package_name("archive-root-0123456789abcdef"));
        assert!(!valid_package_name("archive-root-0123456789ABCDEF"));
        assert!(!valid_package_name("archive-root-0123"));
        assert!(!valid_package_name("other-0123456789abcdef"));
        assert!(!valid_package_name("archive-root-0123456789abcdef/.."));
    }

    #[test]
    fn only_permission_errors_switch_to_the_sdb_staging() {
        let denied: Error = crate::shell::io_error(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "denied",
        ));
        assert!(staging_permission_denied(&denied));
        let missing: Error =
            crate::shell::io_error(std::io::Error::new(std::io::ErrorKind::NotFound, "missing"));
        assert!(!staging_permission_denied(&missing));
        assert!(!staging_permission_denied(&agent_error("other")));
    }

    #[test]
    fn vddebug_links_are_unique_per_package() {
        let first = vddebug_link("archive-root-0123456789abcdef").unwrap();
        let second = vddebug_link("archive-root-fedcba9876543210").unwrap();
        assert_eq!(first, "/tmp/tf-0123456789abcdef");
        assert_ne!(first, second);
        assert!(vddebug_link("other").is_err());
    }

    #[test]
    fn chmod_commands_quote_paths_and_batch_files() {
        let command = chmod_command(&[
            ("/stage/a b".to_string(), 0o600),
            ("/stage/c'd".to_string(), 0o755),
        ]);
        assert_eq!(
            command,
            "/bin/chmod 600 '/stage/a b' && /bin/chmod 755 '/stage/c'\\''d'"
        );
    }

    #[test]
    fn write_file_rejects_symlinks() {
        let nanos = std::time::SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let base =
            std::env::temp_dir().join(format!("tf-root-shell-test-{}-{nanos}", std::process::id()));
        let stage = base.join("stage");
        let outside = base.join("outside");
        fs::create_dir_all(&outside).unwrap();
        let stage_text = stage.to_string_lossy().into_owned();
        create_stage_directory(&stage_text).unwrap();
        write_file(&stage_text, "res/app/a.bin", b"data", 0o640).unwrap();
        let mode = fs::metadata(stage.join("res/app/a.bin"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o640);

        let target = outside.join("target");
        fs::write(&target, b"original").unwrap();
        std::os::unix::fs::symlink(&target, stage.join("link")).unwrap();
        assert!(write_file(&stage_text, "link", b"changed", 0o644).is_err());
        assert_eq!(fs::read(&target).unwrap(), b"original");

        std::os::unix::fs::symlink(&outside, stage.join("escape")).unwrap();
        assert!(write_file(&stage_text, "escape/new", b"changed", 0o644).is_err());
        assert!(!outside.join("new").exists());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn the_launch_script_starts_the_rust_agent_library_through_the_dotnet_host() {
        let script = launch_script(
            "/home/owner/share/tmp/sdk_tools/archive-root-0123456789abcdef",
            23456,
        );
        assert_eq!(
            script,
            "#!/bin/sh\ncd /home/owner/share/tmp/sdk_tools/archive-root-0123456789abcdef || exit 0\n/usr/bin/dotnet TizenForge.Loader.dll \
             --library libtizenforge_root_agent.so -- 127.0.0.1 23456 \
             /home/owner/share/tmp/sdk_tools/archive-root-0123456789abcdef/root-agent.token \
             /home/owner/share/tmp/sdk_tools/archive-root-0123456789abcdef \
             </dev/null >/home/owner/share/tmp/sdk_tools/archive-root-0123456789abcdef/root-agent.log 2>&1 &\n"
        );
    }

    #[test]
    fn the_vddebug_launch_script_starts_the_rust_agent_library_through_the_dotnet_host() {
        let script = vddebug_launch_script(
            "/home/owner/share/tmp/sdk_tools/archive-root-0123456789abcdef",
            23456,
        );
        assert_eq!(
            script,
            "#!/bin/sh\ncd /home/owner/share/tmp/sdk_tools/archive-root-0123456789abcdef || exit 0\n/usr/bin/dotnet TizenForge.Loader.dll \
             --library libtizenforge_root_agent.so -- 127.0.0.1 23456 \
             /home/owner/share/tmp/sdk_tools/archive-root-0123456789abcdef/root-agent.token \
             /home/owner/share/tmp/sdk_tools/archive-root-0123456789abcdef </dev/null >/dev/null 2>&1 &\nsleep 3\n"
        );
    }

    #[test]
    fn the_session_launch_scripts_start_the_session_daemon_once() {
        let stage = "/home/owner/share/tmp/sdk_tools/archive-root-0123456789abcdef";
        assert_eq!(
            session_launch_script(stage, 23456, 900),
            "#!/bin/sh\nif ! mkdir /home/owner/share/tmp/sdk_tools/archive-root-0123456789abcdef/run.once 2>/dev/null; then exit 0; fi\n\
             cd /home/owner/share/tmp/sdk_tools/archive-root-0123456789abcdef || exit 0\n\
             nohup /usr/bin/dotnet TizenForge.Loader.dll \
             --library libtizenforge_root_session.so -- /home/owner/share/tmp/sdk_tools/archive-root-0123456789abcdef 23456 900 \
             </dev/null >/home/owner/share/tmp/sdk_tools/archive-root-0123456789abcdef/session.log 2>&1 &\n"
        );
        assert_eq!(
            vddebug_session_launch_script(stage, 23456, 900),
            format!(
                "{}\nsleep 3\n",
                session_launch_script(stage, 23456, 900).trim_end_matches('\n')
            )
        );
    }

    #[test]
    fn a_cached_signing_key_is_reused_with_mode_0600() {
        let nanos = std::time::SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let directory = std::env::temp_dir().join(format!(
            "tf-root-signer-test-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&directory).unwrap();
        let path = directory.join("tizenforge-signing-key");
        let first = load_or_generate_signer(&path).unwrap();
        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        let second = load_or_generate_signer(&path).unwrap();
        assert_eq!(second.public_pem(), first.public_pem());
        let _ = fs::remove_dir_all(&directory);
    }

    #[test]
    fn cleanup_session_rejects_paths_outside_the_archive_staging() {
        assert!(cleanup_session("/tmp/archive-root-0123456789abcdef").is_err());
        assert!(cleanup_session("/home/owner/share/tmp/sdk_tools/other-0123456789abcdef").is_err());
        assert!(
            cleanup_session("/home/owner/share/tmp/sdk_tools/archive-root-0123456789abcdef/..")
                .is_err()
        );
    }
}
