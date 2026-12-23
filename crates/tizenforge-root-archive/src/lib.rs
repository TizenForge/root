//! The archive root launcher that runs on the TV inside the .NET host process.
//!
//! The library uses the effective capabilities of the host process to mount private verification files and run
//! `sdbd-tarlauncher` with the signed archive of the package.

use std::ffi::{CString, c_int};
use std::fmt;
use std::fs;
use std::fs::OpenOptions;
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::process::{Command, ExitStatus, Stdio};
use std::thread;
use std::time::{Duration, Instant};
use tizenforge_root_core::bootstrap::staging::STAGING_ROOT;
use tizenforge_root_core::process::{CAPTURE_DRAIN_TIMEOUT, Capture, drain, kill_group};

const TARLAUNCHER: &str = "/usr/sbin/sdbd-tarlauncher";
const STATUS_FILE: &str = "/proc/self/status";
const REQUIRED_CAPABILITIES: u64 = (1 << 6) | (1 << 21);
const LAUNCH_TIMEOUT: Duration = Duration::from_secs(120);
const MAX_CAPTURE_BYTES: usize = 1024 * 1024;
const CAPTURE_TRUNCATED: &[u8] = b"\n[output truncated]\n";

pub use tizenforge_root_core::host::{ABI, Host};

/// A launcher, mount, file or argument error.
#[derive(Debug)]
#[non_exhaustive]
pub enum Error {
    /// A file or process operation failed.
    Io(io::Error),
    /// A system file had invalid data.
    InvalidData(String),
    /// A system operation failed.
    InvalidOperation(String),
}

/// A result with [`Error`] as the default error type.
pub type Result<T, E = Error> = std::result::Result<T, E>;

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io(error) => write!(f, "{error}"),
            Error::InvalidData(message) | Error::InvalidOperation(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Io(error) => Some(error),
            _ => None,
        }
    }
}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Error {
        Error::Io(error)
    }
}

impl Error {
    fn invalid_data(message: impl Into<String>) -> Error {
        Error::InvalidData(message.into())
    }

    fn invalid_operation(message: impl Into<String>) -> Error {
        Error::InvalidOperation(message.into())
    }

    fn exception_name(&self) -> &'static str {
        match self {
            Error::Io(_) => "IOException",
            Error::InvalidData(_) => "InvalidDataException",
            Error::InvalidOperation(_) => "InvalidOperationException",
        }
    }
}

/// Runs the archive root launcher with the arguments of the host.
///
/// # Safety
/// `host` must point to a valid [`Host`] whose pointers are valid until the call returns.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tizenforge_app_main(host: *const Host) -> c_int {
    if host.is_null() {
        eprintln!("archive root launcher received no host");
        return 1;
    }
    let host = unsafe { &*host };
    if host.abi != ABI {
        eprintln!("the loader has interface {}, the crate has {ABI}", host.abi);
        return 1;
    }
    let arguments = unsafe { host_arguments(host) };
    run_arguments(&arguments)
}

unsafe fn host_arguments(host: &Host) -> Vec<String> {
    let mut arguments = unsafe { tizenforge_root_core::host::arguments(host) };
    if arguments.is_empty()
        && let Some(package) = unsafe { tizenforge_root_core::host::package(host) }
    {
        arguments.push(package);
    }
    arguments
}

fn run_arguments(arguments: &[String]) -> i32 {
    if arguments.len() != 1 || !is_valid_package(&arguments[0]) {
        eprintln!("usage: tizenforge-root-archive archive-root-HEX");
        return 2;
    }
    let package = &arguments[0];
    let staging = format!("{STAGING_ROOT}/{package}");
    let log_path = format!("{staging}/launcher.log");
    let mut mounts = Mounts::default();
    match archive_root(package, &staging, &log_path, &mut mounts) {
        Ok(code) => code,
        Err(error) => {
            let message = format!("{}: {error}", error.exception_name());
            let _ = write_log(&log_path, &format!("{message}\n"));
            eprintln!("{message}");
            1
        }
    }
}

fn archive_root(package: &str, staging: &str, log_path: &str, mounts: &mut Mounts) -> Result<i32> {
    let capabilities = read_effective_capabilities()?;
    if capabilities & REQUIRED_CAPABILITIES != REQUIRED_CAPABILITIES {
        return Err(Error::invalid_operation(
            "CAP_SYS_ADMIN and CAP_SETGID are required",
        ));
    }
    if unsafe { libc::unshare(libc::CLONE_NEWNS) } != 0 {
        return Err(native_error("unshare(CLONE_NEWNS)"));
    }
    if unsafe {
        libc::mount(
            std::ptr::null(),
            c"/".as_ptr(),
            std::ptr::null(),
            (libc::MS_REC | libc::MS_PRIVATE) as libc::c_ulong,
            std::ptr::null(),
        )
    } != 0
    {
        return Err(native_error("make root mount tree private"));
    }
    let public_key = path_cstring(format!("{staging}/public.pem"))?;
    if unsafe {
        libc::mount(
            public_key.as_ptr(),
            c"/usr/share/sdbd/public.pem".as_ptr(),
            std::ptr::null(),
            libc::MS_BIND as libc::c_ulong,
            std::ptr::null(),
        )
    } != 0
    {
        return Err(native_error("bind verification key"));
    }
    mounts.key = true;
    let passwd = path_cstring(format!("{staging}/passwd"))?;
    if unsafe {
        libc::mount(
            passwd.as_ptr(),
            c"/etc/passwd".as_ptr(),
            std::ptr::null(),
            libc::MS_BIND as libc::c_ulong,
            std::ptr::null(),
        )
    } != 0
    {
        return Err(native_error("bind passwd view"));
    }
    mounts.passwd = true;

    let archive = format!("{STAGING_ROOT}/on-demand/{package}.tar.gz");
    let mut command = Command::new(TARLAUNCHER);
    command
        .args(tarlauncher_arguments(package, &archive))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // Put the launcher in its own process group so a timeout can stop descendants that keep the pipes open.
    unsafe {
        command.pre_exec(|| {
            if libc::setpgid(0, 0) < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = command.spawn()?;
    let process_id = child.id();
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| Error::invalid_operation("tarlauncher did not start"))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| Error::invalid_operation("tarlauncher did not start"))?;
    let stdout_capture = Capture::start(stdout, MAX_CAPTURE_BYTES);
    let stderr_capture = Capture::start(stderr, MAX_CAPTURE_BYTES);
    let deadline = Instant::now() + LAUNCH_TIMEOUT;
    let mut timed_out = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) => {
                if Instant::now() >= deadline {
                    timed_out = true;
                    kill_group(process_id);
                    let _ = child.kill();
                    let wait_deadline = Instant::now() + Duration::from_secs(3);
                    break loop {
                        match child.try_wait() {
                            Ok(Some(status)) => break Some(status),
                            Ok(None) if Instant::now() >= wait_deadline => break None,
                            Ok(None) => thread::sleep(Duration::from_millis(20)),
                            Err(_) => break None,
                        }
                    };
                }
                thread::sleep(Duration::from_millis(20));
            }
            Err(error) => {
                kill_group(process_id);
                let _ = child.kill();
                let _ = child.wait();
                return Err(error.into());
            }
        }
    };
    let drained = drain(&[&stdout_capture, &stderr_capture], CAPTURE_DRAIN_TIMEOUT);
    if !drained && status.is_none() {
        kill_group(process_id);
    }
    let code = if timed_out {
        124
    } else {
        status.map(status_code).unwrap_or(125)
    };
    let stdout = capture_bytes(&stdout_capture);
    let stderr = capture_bytes(&stderr_capture);
    let log = format!(
        "exit={code}\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&stdout),
        String::from_utf8_lossy(&stderr)
    );
    write_log(log_path, &log)?;
    Ok(code)
}

fn is_valid_package(package: &str) -> bool {
    tizenforge_root_core::bootstrap::staging::valid_package_name(package)
}

fn tarlauncher_arguments(package: &str, archive: &str) -> Vec<String> {
    vec![
        "--package_name".to_string(),
        package.to_string(),
        "-xzf".to_string(),
        archive.to_string(),
        "--to-command=/bin/sh".to_string(),
    ]
}

fn read_effective_capabilities() -> Result<u64> {
    parse_effective_capabilities(&fs::read_to_string(STATUS_FILE)?)
}

fn parse_effective_capabilities(status: &str) -> Result<u64> {
    for line in status.lines() {
        if let Some(value) = line.strip_prefix("CapEff:") {
            return u64::from_str_radix(value.trim(), 16)
                .map_err(|_| Error::invalid_data("CapEff is invalid in /proc/self/status"));
        }
    }
    Err(Error::invalid_data(
        "CapEff is missing from /proc/self/status",
    ))
}

fn path_cstring(path: String) -> Result<CString> {
    CString::new(path).map_err(|_| Error::invalid_data("path contains NUL"))
}

fn native_error(action: &str) -> Error {
    let errno = io::Error::last_os_error().raw_os_error().unwrap_or(0);
    Error::invalid_operation(format!("{action} failed, errno {errno}"))
}

fn write_log(path: &str, text: &str) -> Result<()> {
    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)?;
    file.write_all(text.as_bytes())?;
    Ok(())
}

fn capture_bytes(capture: &Capture) -> Vec<u8> {
    let captured = capture.snapshot();
    if captured.truncated {
        let mut data = captured.data;
        data.extend_from_slice(CAPTURE_TRUNCATED);
        data
    } else {
        captured.data
    }
}

fn status_code(status: ExitStatus) -> i32 {
    status
        .code()
        .unwrap_or_else(|| 128 + status.signal().unwrap_or(0))
}

#[derive(Default)]
struct Mounts {
    key: bool,
    passwd: bool,
}

impl Drop for Mounts {
    fn drop(&mut self) {
        if self.passwd {
            self.passwd = false;
            unsafe { libc::umount2(c"/etc/passwd".as_ptr(), libc::MNT_DETACH) };
        }
        if self.key {
            self.key = false;
            unsafe { libc::umount2(c"/usr/share/sdbd/public.pem".as_ptr(), libc::MNT_DETACH) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packages_need_the_archive_root_prefix_and_sixteen_hex_digits() {
        assert!(is_valid_package("archive-root-0123456789abcdef"));
        assert!(!is_valid_package("archive-root-0123456789abcde"));
        assert!(!is_valid_package("archive-root-0123456789abcdef0"));
        assert!(!is_valid_package("archive-root-0123456789ABCDEF"));
        assert!(!is_valid_package("other-root-0123456789abcdef"));
        assert!(!is_valid_package("archive-root-0123456789abcdeg"));
    }

    #[test]
    fn effective_capabilities_come_from_the_status_line() {
        let status = "Name:\tlauncher\nCapEff:\t0000000000200040\n";
        assert_eq!(parse_effective_capabilities(status).unwrap(), 0x200040);
        let error = parse_effective_capabilities("Name:\tlauncher\n").unwrap_err();
        assert_eq!(
            error.to_string(),
            "CapEff is missing from /proc/self/status"
        );
        assert!(parse_effective_capabilities("CapEff:\tnot-hex\n").is_err());
    }

    #[test]
    fn tarlauncher_gets_the_package_archive_and_sh() {
        let package = "archive-root-0123456789abcdef";
        let archive = format!("{STAGING_ROOT}/on-demand/{package}.tar.gz");
        assert_eq!(
            tarlauncher_arguments(package, &archive),
            vec![
                "--package_name".to_string(),
                package.to_string(),
                "-xzf".to_string(),
                archive,
                "--to-command=/bin/sh".to_string(),
            ]
        );
    }

    #[test]
    fn captured_output_is_bounded() {
        let data = vec![b'a'; 100];
        let capture = Capture::start(std::io::Cursor::new(data), 32);
        assert!(drain(&[&capture], Duration::from_secs(60)));
        let bytes = capture_bytes(&capture);
        assert_eq!(&bytes[..32], &[b'a'; 32]);
        assert!(bytes.ends_with(CAPTURE_TRUNCATED));
        assert!(bytes.len() < 100);
        let capture = Capture::start(std::io::Cursor::new(b"short".to_vec()), 32);
        assert!(drain(&[&capture], Duration::from_secs(60)));
        assert_eq!(capture_bytes(&capture), b"short");
    }

    #[test]
    fn invalid_arguments_print_usage_and_return_two() {
        assert_eq!(run_arguments(&[]), 2);
        assert_eq!(
            run_arguments(&["archive-root-0123456789abcde".to_string()]),
            2
        );
        assert_eq!(run_arguments(&["one".to_string(), "two".to_string()]), 2);
    }

    #[test]
    fn host_arguments_skip_the_program_name_and_fall_back_to_the_package() {
        let program = CString::new("dotnet").unwrap();
        let package = CString::new("archive-root-0123456789abcdef").unwrap();
        let entries = [program.as_ptr(), package.as_ptr()];
        let host = Host {
            abi: ABI,
            argc: 2,
            argv: entries.as_ptr(),
            data_dir: std::ptr::null(),
            app_dir: std::ptr::null(),
            package: package.as_ptr(),
        };
        assert_eq!(
            unsafe { host_arguments(&host) },
            vec!["archive-root-0123456789abcdef".to_string()]
        );

        let program_only = [program.as_ptr()];
        let host = Host {
            argc: 1,
            argv: program_only.as_ptr(),
            ..host
        };
        assert_eq!(
            unsafe { host_arguments(&host) },
            vec!["archive-root-0123456789abcdef".to_string()]
        );
    }
}
