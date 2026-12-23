//! The root agent that runs on the TV and serves the `SAMSUNG-TV-ROOT/1` protocol.
//!
//! The agent connects to the callback listener, authenticates with the session secret, runs commands as root and
//! serves file reads and writes in its staging and runtime directories.

use std::ffi::{CString, c_int};
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::os::unix::io::FromRawFd;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tizenforge_root_core::agent::{
    PROTOCOL_VERSION, base64_decode, base64_encode, encode_frame, hex_decode, sha256_hex,
    verify_frame,
};
use tizenforge_root_core::process::{CAPTURE_DRAIN_TIMEOUT, Capture, drain, kill_group};

const ALLOWED_STAGING_ROOT: &str = "/home/owner/share/tmp/sdk_tools/";
const RUNTIME_ROOT: &str = "/run/samsung-tv-root";
const CONNECT_TIMEOUT: Duration = Duration::from_millis(5000);
const MAXIMUM_LINE_BYTES: usize = 4 * 1024 * 1024;
const MAXIMUM_COMMAND_BYTES: usize = 64 * 1024;
const MAXIMUM_FILE_BYTES: usize = 4 * 1024 * 1024;
const MAXIMUM_PATH_BYTES: usize = 4096;
const MAXIMUM_COMMAND_OUTPUT_BYTES: usize = 1024 * 1024;
const MAXIMUM_COMMAND_TIMEOUT_MILLISECONDS: i32 = 300_000;
const MINIMUM_COMMAND_TIMEOUT_MILLISECONDS: i32 = 100;

pub use tizenforge_root_core::host::{ABI, Host};

/// An agent protocol, file, process or I/O error.
#[derive(Debug)]
#[non_exhaustive]
pub enum Error {
    /// A socket or file operation failed.
    Io(io::Error),
    /// A protocol frame or authentication failed.
    Protocol(tizenforge_root_core::agent::Error),
    /// A frame or payload had invalid data.
    InvalidData(String),
    /// A command-line argument was invalid.
    InvalidArgument(String),
    /// A system operation failed.
    InvalidOperation(String),
    /// A callback or command timed out.
    Timeout(String),
}

/// A result with [`Error`] as the default error type.
pub type Result<T, E = Error> = std::result::Result<T, E>;

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io(error) => write!(f, "{error}"),
            Error::Protocol(error) => write!(f, "{error}"),
            Error::InvalidData(message)
            | Error::InvalidArgument(message)
            | Error::InvalidOperation(message)
            | Error::Timeout(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Io(error) => Some(error),
            Error::Protocol(error) => Some(error),
            _ => None,
        }
    }
}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Error {
        Error::Io(error)
    }
}

impl From<tizenforge_root_core::agent::Error> for Error {
    fn from(error: tizenforge_root_core::agent::Error) -> Error {
        Error::Protocol(error)
    }
}

impl Error {
    fn invalid_data(message: impl Into<String>) -> Error {
        Error::InvalidData(message.into())
    }

    fn invalid_argument(message: impl Into<String>) -> Error {
        Error::InvalidArgument(message.into())
    }

    fn invalid_operation(message: impl Into<String>) -> Error {
        Error::InvalidOperation(message.into())
    }

    fn exception_name(&self) -> &'static str {
        match self {
            Error::Io(_) => "IOException",
            Error::Protocol(_) | Error::InvalidData(_) => "InvalidDataException",
            Error::InvalidArgument(_) => "ArgumentException",
            Error::InvalidOperation(_) => "InvalidOperationException",
            Error::Timeout(_) => "TimeoutException",
        }
    }
}

/// # Safety
/// `host` must point to a valid [`Host`] whose pointers are valid until the call returns.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tizenforge_app_main(host: *const Host) -> c_int {
    if host.is_null() {
        eprintln!("root agent received no host");
        return 1;
    }
    let host = unsafe { &*host };
    if host.abi != ABI {
        eprintln!("the loader has interface {}, the crate has {ABI}", host.abi);
        return 1;
    }
    let arguments = unsafe { tizenforge_root_core::host::arguments(host) };
    run_arguments(&arguments, ALLOWED_STAGING_ROOT, RUNTIME_ROOT)
}

fn run_arguments(arguments: &[String], staging_root: &str, runtime_root: &str) -> i32 {
    let mut status_path: Option<String> = None;
    let mut runtime_directory: Option<String> = None;
    let mut secret: Option<Vec<u8>> = None;

    let result = (|| -> Result<()> {
        if arguments.len() != 4 {
            return Err(Error::invalid_argument(
                "usage: tizenforge-root-agent CALLBACK_IPV4 PORT TOKEN_FILE STAGING_DIRECTORY",
            ));
        }
        let staging_directory = validate_staging_directory(&arguments[3], staging_root)?;
        let status = format!("{staging_directory}root-agent.status");
        write_status(Some(&status), "starting");
        status_path = Some(status.clone());

        let runtime = prepare_runtime_directory(runtime_root)?;
        runtime_directory = Some(runtime.trim_end_matches('/').to_string());

        let port: u16 = arguments[1]
            .parse()
            .ok()
            .filter(|port| (1..=65535).contains(port))
            .ok_or_else(|| Error::invalid_argument("invalid callback port"))?;

        let token_path = normalize_path(&arguments[2])?;
        if !token_path.starts_with(&staging_directory) {
            return Err(Error::invalid_argument(
                "root-agent token is outside the staging directory",
            ));
        }
        let secret_bytes = read_and_remove_secret(&token_path, &staging_directory)?;
        if secret_bytes.len() < 32 {
            return Err(Error::invalid_data(
                "root-agent secret must contain at least 32 bytes",
            ));
        }
        secret = Some(secret_bytes);
        let secret_bytes = secret.as_deref().unwrap_or(&[]);

        if unsafe { libc::setsid() } < 0 {
            let errno = io::Error::last_os_error().raw_os_error().unwrap_or(0);
            if unsafe { libc::getsid(0) } != unsafe { libc::getpid() } {
                return Err(Error::invalid_operation(format!(
                    "setsid failed with errno {errno}"
                )));
            }
        }
        detach_standard_streams()?;
        run_session(
            &arguments[0],
            port,
            secret_bytes,
            &staging_directory,
            &runtime,
            Some(&status),
        )?;
        write_status(Some(&status), "stopped");
        Ok(())
    })();

    if let Err(error) = &result
        && let Some(path) = status_path.as_deref()
    {
        write_status(
            Some(path),
            &format!("failed {}: {error}", error.exception_name()),
        );
    }
    if let Some(directory) = runtime_directory {
        let _ = fs::remove_dir_all(directory);
    }
    if let Some(mut bytes) = secret {
        for byte in &mut bytes {
            unsafe { std::ptr::write_volatile(byte, 0) };
        }
    }
    match result {
        Ok(()) => 0,
        Err(_) => 1,
    }
}

fn write_status(path: Option<&str>, value: &str) {
    let Some(path) = path else {
        return;
    };
    let Ok(mut file) = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)
    else {
        return;
    };
    let _ = file.write_all(format!("{} {value}\n", utc_timestamp()).as_bytes());
}

fn utc_timestamp() -> String {
    let duration = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let seconds = duration.as_secs() as libc::time_t;
    let mut time: libc::tm = unsafe { std::mem::zeroed() };
    unsafe { libc::gmtime_r(&seconds, &mut time) };
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:07}Z",
        time.tm_year + 1900,
        time.tm_mon + 1,
        time.tm_mday,
        time.tm_hour,
        time.tm_min,
        time.tm_sec,
        duration.subsec_nanos() / 100
    )
}

fn normalize_path(value: &str) -> Result<String> {
    if value.is_empty() || value.as_bytes().contains(&0) {
        return Err(Error::invalid_data("invalid path"));
    }
    let mut parts: Vec<String> = Vec::new();
    if !value.starts_with('/') {
        let current = std::env::current_dir()?.to_string_lossy().into_owned();
        push_path_parts(&mut parts, &current);
    }
    push_path_parts(&mut parts, value);
    Ok(format!("/{}", parts.join("/")))
}

fn push_path_parts(parts: &mut Vec<String>, value: &str) {
    for part in value.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other.to_string()),
        }
    }
}

fn validate_staging_directory(value: &str, allowed_root: &str) -> Result<String> {
    let path = normalize_path(value)?;
    let path = if path.ends_with('/') {
        path
    } else {
        format!("{path}/")
    };
    if !path.starts_with(allowed_root) {
        return Err(Error::invalid_argument(
            "root-agent staging directory is outside the allowed root",
        ));
    }
    Ok(path)
}

fn is_allowed_file_path(path: &str, staging_directory: &str, runtime_directory: &str) -> bool {
    path.starts_with(staging_directory) || path.starts_with(runtime_directory)
}

struct ConfinedPath {
    root: PathBuf,
    components: Vec<String>,
}

fn confined_path(
    path_text: &str,
    staging_directory: &str,
    runtime_directory: &str,
) -> Result<ConfinedPath> {
    let path = normalize_path(path_text)?;
    if !is_allowed_file_path(&path, staging_directory, runtime_directory) {
        return Err(Error::invalid_data(
            "path is outside the allowed directories",
        ));
    }
    for directory in [staging_directory, runtime_directory] {
        let root = normalize_path(directory)?;
        let prefix = if root == "/" {
            "/".to_string()
        } else {
            format!("{root}/")
        };
        if let Some(rest) = path.strip_prefix(&prefix) {
            let components: Vec<String> = rest
                .split('/')
                .filter(|part| !part.is_empty())
                .map(str::to_string)
                .collect();
            if !components.is_empty() {
                return Ok(ConfinedPath {
                    root: PathBuf::from(root),
                    components,
                });
            }
        }
    }
    Err(Error::invalid_data(
        "path is outside the allowed directories",
    ))
}

fn open_directory(path: &Path) -> io::Result<File> {
    let text = CString::new(path.as_os_str().as_bytes())
        .map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
    let descriptor = unsafe {
        libc::open(
            text.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC | libc::O_NOFOLLOW,
        )
    };
    if descriptor < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { File::from_raw_fd(descriptor) })
}

fn open_at(parent: &File, name: &str, flags: libc::c_int, mode: u32) -> io::Result<File> {
    let text = CString::new(name).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
    let descriptor = unsafe {
        libc::openat(
            parent.as_raw_fd(),
            text.as_ptr(),
            flags | libc::O_CLOEXEC | libc::O_NOFOLLOW,
            mode as libc::c_uint,
        )
    };
    if descriptor < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { File::from_raw_fd(descriptor) })
}

fn open_parent(confined: &ConfinedPath) -> io::Result<(File, String)> {
    let mut directory = open_directory(&confined.root)?;
    let Some((name, parents)) = confined.components.split_last() else {
        return Err(io::Error::from(io::ErrorKind::InvalidInput));
    };
    for component in parents {
        directory = open_at(&directory, component, libc::O_RDONLY | libc::O_DIRECTORY, 0)?;
    }
    Ok((directory, name.clone()))
}

fn read_allowed_file(
    path_text: &str,
    staging_directory: &str,
    runtime_directory: &str,
) -> Result<Vec<u8>> {
    let confined = confined_path(path_text, staging_directory, runtime_directory)
        .map_err(|_| Error::invalid_data("READFILE path is outside the allowed directories"))?;
    let (parent, name) = open_parent(&confined)
        .map_err(|_| Error::invalid_data("READFILE payload is missing or too large"))?;
    let file = open_at(&parent, &name, libc::O_RDONLY | libc::O_NONBLOCK, 0)
        .map_err(|_| Error::invalid_data("READFILE payload is missing or too large"))?;
    let metadata = file
        .metadata()
        .map_err(|_| Error::invalid_data("READFILE payload is missing or too large"))?;
    if !metadata.is_file() || metadata.len() > MAXIMUM_FILE_BYTES as u64 {
        return Err(Error::invalid_data(
            "READFILE payload is missing or too large",
        ));
    }
    let mut data = Vec::new();
    file.take(MAXIMUM_FILE_BYTES as u64 + 1)
        .read_to_end(&mut data)?;
    if data.len() > MAXIMUM_FILE_BYTES {
        return Err(Error::invalid_data(
            "READFILE payload is missing or too large",
        ));
    }
    Ok(data)
}

fn write_allowed_file(
    path_text: &str,
    data: &[u8],
    staging_directory: &str,
    runtime_directory: &str,
) -> Result<()> {
    let confined = confined_path(path_text, staging_directory, runtime_directory)
        .map_err(|_| Error::invalid_data("WRITEFILE path is outside the allowed directories"))?;
    let (parent, name) = open_parent(&confined)
        .map_err(|_| Error::invalid_data("WRITEFILE parent directory is missing"))?;
    let mut file = open_at(
        &parent,
        &name,
        libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL,
        0o600,
    )
    .map_err(|_| Error::invalid_data("WRITEFILE path already exists or is not writable"))?;
    let result = (|| -> Result<()> {
        file.write_all(data)?;
        file.flush()?;
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
        Ok(())
    })();
    if let Err(error) = result {
        if let Ok(text) = CString::new(name.as_str()) {
            unsafe {
                libc::unlinkat(parent.as_raw_fd(), text.as_ptr(), 0);
            }
        }
        return Err(error);
    }
    Ok(())
}

fn prepare_runtime_directory(root: &str) -> Result<String> {
    let root = normalize_path(root)?;
    fs::create_dir_all(&root)?;
    fs::set_permissions(&root, fs::Permissions::from_mode(0o700))?;
    let pid = unsafe { libc::getpid() };
    let path = format!("{}/agent-{pid}", root.trim_end_matches('/'));
    if Path::new(&path).exists() {
        fs::remove_dir_all(&path)?;
    }
    fs::create_dir(&path)?;
    if let Err(error) = fs::set_permissions(&path, fs::Permissions::from_mode(0o700)) {
        let _ = fs::remove_dir_all(&path);
        return Err(Error::Io(error));
    }
    Ok(format!("{path}/"))
}

fn read_and_remove_secret(path: &str, staging_directory: &str) -> Result<Vec<u8>> {
    let confined = confined_path(path, staging_directory, staging_directory)?;
    let (parent, name) = open_parent(&confined)?;
    let text = (|| -> io::Result<String> {
        let file = open_at(&parent, &name, libc::O_RDONLY | libc::O_NONBLOCK, 0)?;
        let metadata = file.metadata()?;
        if !metadata.is_file() || metadata.len() > MAXIMUM_PATH_BYTES as u64 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "root-agent secret is not a regular file",
            ));
        }
        let mut text = String::new();
        file.take(MAXIMUM_PATH_BYTES as u64 + 1)
            .read_to_string(&mut text)?;
        Ok(text)
    })();
    if let Ok(text) = CString::new(name.as_str()) {
        unsafe {
            libc::unlinkat(parent.as_raw_fd(), text.as_ptr(), 0);
        }
    }
    let text = text?;
    if text.len() > MAXIMUM_PATH_BYTES {
        return Err(Error::invalid_data("root-agent secret is too large"));
    }
    base64_decode(text.trim())
        .ok_or_else(|| Error::invalid_data("root-agent secret is not valid base64"))
}

fn detach_standard_streams() -> Result<()> {
    let descriptor = unsafe { libc::open(c"/dev/null".as_ptr(), libc::O_RDWR) };
    if descriptor < 0 {
        let errno = io::Error::last_os_error().raw_os_error().unwrap_or(0);
        return Err(Error::invalid_operation(format!(
            "open /dev/null failed with errno {errno}"
        )));
    }
    let mut result = Ok(());
    for target in 0..=2 {
        if unsafe { libc::dup2(descriptor, target) } < 0 {
            let errno = io::Error::last_os_error().raw_os_error().unwrap_or(0);
            result = Err(Error::invalid_operation(format!(
                "dup2 failed with errno {errno}"
            )));
            break;
        }
    }
    if descriptor > 2 {
        unsafe { libc::close(descriptor) };
    }
    result
}

fn run_session(
    host: &str,
    port: u16,
    secret: &[u8],
    staging_directory: &str,
    runtime_directory: &str,
    status_path: Option<&str>,
) -> Result<()> {
    let stream = connect(host, port)?;
    stream.set_nodelay(true)?;
    let reader_stream = stream.try_clone()?;
    let mut reader = BufReader::new(reader_stream);
    let mut writer = stream;

    let hello = read_line(&mut reader, MAXIMUM_LINE_BYTES)?;
    let hello_fields: Vec<&str> = hello.split('\t').collect();
    if hello_fields.len() != 2 || hello_fields[0] != PROTOCOL_VERSION {
        return Err(Error::invalid_data("invalid root-agent hello"));
    }
    let nonce = hex_decode(hello_fields[1])
        .ok_or_else(|| Error::invalid_data("invalid root-agent hello"))?;
    if nonce.len() != 32 {
        return Err(Error::invalid_data("invalid challenge length"));
    }

    let pid = unsafe { libc::getpid() };
    let uid = unsafe { libc::getuid() };
    let euid = unsafe { libc::geteuid() };
    let gid = unsafe { libc::getgid() };
    let egid = unsafe { libc::getegid() };
    let cap_eff = read_status_value("/proc/self/status", "CapEff");
    let smack = read_text("/proc/self/attr/current");
    let auth_payload = format!(
        "AUTH\t{pid}\t{uid}\t{euid}\t{gid}\t{egid}\t{cap_eff}\t{}",
        base64_encode(smack.as_bytes())
    );
    write_authenticated(&mut writer, &nonce, secret, &auth_payload)?;
    if let Some(path) = status_path {
        write_status(
            Some(path),
            &format!("connected pid={pid} uid={uid} gid={gid}"),
        );
    }

    let mut previous_sequence: u64 = 0;
    loop {
        let line = read_line(&mut reader, MAXIMUM_LINE_BYTES)?;
        let payload = verify_frame(line.as_bytes(), secret, &nonce)?;
        let fields: Vec<&str> = payload.split('\t').collect();
        if fields.len() < 2 {
            return Err(Error::invalid_data("invalid command frame"));
        }
        let sequence: u64 = fields[1]
            .parse()
            .ok()
            .filter(|sequence| *sequence > previous_sequence)
            .ok_or_else(|| Error::invalid_data("root-agent command sequence is not increasing"))?;
        previous_sequence = sequence;

        if fields[0] == "PING" && fields.len() == 2 {
            let response = format!(
                "PONG\t{}\t{}\t{}\t{}\t{}",
                fields[1],
                unsafe { libc::getuid() },
                unsafe { libc::geteuid() },
                unsafe { libc::getgid() },
                unsafe { libc::getegid() }
            );
            write_authenticated(&mut writer, &nonce, secret, &response)?;
            continue;
        }
        if fields[0] == "SHUTDOWN" && fields.len() == 2 {
            let response = format!("BYE\t{}", fields[1]);
            write_authenticated(&mut writer, &nonce, secret, &response)?;
            return Ok(());
        }
        if fields[0] == "READFILE" && fields.len() == 3 {
            handle_read_file(
                &mut writer,
                &nonce,
                secret,
                &fields,
                staging_directory,
                runtime_directory,
            )?;
            continue;
        }
        if fields[0] == "WRITEFILE" && fields.len() == 5 {
            handle_write_file(
                &mut reader,
                &mut writer,
                &nonce,
                secret,
                &fields,
                staging_directory,
                runtime_directory,
            )?;
            continue;
        }
        if fields[0] != "EXEC" || fields.len() != 4 {
            return Err(Error::invalid_data("unsupported command frame"));
        }
        let timeout: i32 = fields[2]
            .parse()
            .ok()
            .filter(|timeout| {
                (MINIMUM_COMMAND_TIMEOUT_MILLISECONDS..=MAXIMUM_COMMAND_TIMEOUT_MILLISECONDS)
                    .contains(timeout)
            })
            .ok_or_else(|| Error::invalid_data("invalid command timeout"))?;
        let command_bytes = base64_decode(fields[3])
            .ok_or_else(|| Error::invalid_data("invalid command length"))?;
        if command_bytes.is_empty() || command_bytes.len() > MAXIMUM_COMMAND_BYTES {
            return Err(Error::invalid_data("invalid command length"));
        }
        let command = String::from_utf8_lossy(&command_bytes);
        let result = execute_command(&command, timeout)?;
        let response = format!(
            "RESULT\t{}\t{}\t{}\t{}\t{}",
            fields[1],
            result.exit_code,
            if result.timed_out { "1" } else { "0" },
            base64_encode(&result.stdout),
            base64_encode(&result.stderr)
        );
        write_authenticated(&mut writer, &nonce, secret, &response)?;
    }
}

fn connect(host: &str, port: u16) -> Result<TcpStream> {
    let deadline = Instant::now() + CONNECT_TIMEOUT;
    let addresses: Vec<_> = (host, port).to_socket_addrs()?.collect();
    let mut last_error = None;
    for address in addresses {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        match TcpStream::connect_timeout(&address, remaining) {
            Ok(stream) => return Ok(stream),
            Err(error) => last_error = Some(error),
        }
    }
    if Instant::now() >= deadline {
        return Err(Error::Timeout("root-agent callback timed out".into()));
    }
    match last_error {
        Some(error) => Err(Error::Io(error)),
        None => Err(Error::invalid_argument(
            "invalid root-agent callback address",
        )),
    }
}

fn read_line(reader: &mut BufReader<TcpStream>, maximum: usize) -> Result<String> {
    let mut line = Vec::new();
    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            return Err(Error::invalid_data("root-agent peer disconnected"));
        }
        if let Some(position) = available.iter().position(|&byte| byte == b'\n') {
            if line.len() + position > maximum {
                return Err(Error::invalid_data("root-agent frame exceeds size limit"));
            }
            line.extend_from_slice(&available[..position]);
            reader.consume(position + 1);
            break;
        }
        if line.len() + available.len() > maximum {
            return Err(Error::invalid_data("root-agent frame exceeds size limit"));
        }
        line.extend_from_slice(available);
        let length = available.len();
        reader.consume(length);
    }
    while line.last() == Some(&b'\r') {
        line.pop();
    }
    String::from_utf8(line).map_err(|_| Error::invalid_data("root-agent frame is not UTF-8"))
}

fn read_exact(reader: &mut BufReader<TcpStream>, length: usize) -> Result<Vec<u8>> {
    let mut data = vec![0u8; length];
    let mut offset = 0;
    while offset < length {
        match reader.read(&mut data[offset..]) {
            Ok(0) => return Err(Error::invalid_data("root-agent payload was truncated")),
            Ok(count) => offset += count,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(Error::Io(error)),
        }
    }
    Ok(data)
}

fn write_authenticated(
    writer: &mut TcpStream,
    nonce: &[u8],
    secret: &[u8],
    payload: &str,
) -> Result<()> {
    let line = encode_frame(payload, secret, nonce)?;
    writer.write_all(&line)?;
    writer.flush()?;
    Ok(())
}

fn handle_read_file(
    writer: &mut TcpStream,
    nonce: &[u8],
    secret: &[u8],
    fields: &[&str],
    staging_directory: &str,
    runtime_directory: &str,
) -> Result<()> {
    let path_bytes =
        base64_decode(fields[2]).ok_or_else(|| Error::invalid_data("invalid READFILE path"))?;
    if path_bytes.is_empty() || path_bytes.len() > MAXIMUM_PATH_BYTES {
        return Err(Error::invalid_data("invalid READFILE path length"));
    }
    let path_text = std::str::from_utf8(&path_bytes)
        .map_err(|_| Error::invalid_data("invalid READFILE path"))?;
    let data = read_allowed_file(path_text, staging_directory, runtime_directory)?;
    let digest = sha256_hex(&data);
    let header = format!("FILE\t{}\t{}\t{digest}", fields[1], data.len());
    write_authenticated(writer, nonce, secret, &header)?;
    writer.write_all(&data)?;
    writer.flush()?;
    Ok(())
}

fn handle_write_file(
    reader: &mut BufReader<TcpStream>,
    writer: &mut TcpStream,
    nonce: &[u8],
    secret: &[u8],
    fields: &[&str],
    staging_directory: &str,
    runtime_directory: &str,
) -> Result<()> {
    let path_bytes = base64_decode(fields[2])
        .ok_or_else(|| Error::invalid_data("invalid WRITEFILE metadata"))?;
    let length: i32 = fields[3]
        .parse()
        .ok()
        .filter(|length| (0..=MAXIMUM_FILE_BYTES as i32).contains(length))
        .ok_or_else(|| Error::invalid_data("invalid WRITEFILE metadata"))?;
    if path_bytes.is_empty() || path_bytes.len() > MAXIMUM_PATH_BYTES {
        return Err(Error::invalid_data("invalid WRITEFILE metadata"));
    }
    let path_text = std::str::from_utf8(&path_bytes)
        .map_err(|_| Error::invalid_data("invalid WRITEFILE metadata"))?;
    let data = read_exact(reader, length as usize)?;
    let digest = sha256_hex(&data);
    if !digest.eq_ignore_ascii_case(fields[4]) {
        return Err(Error::invalid_data("WRITEFILE payload digest mismatch"));
    }
    write_allowed_file(path_text, &data, staging_directory, runtime_directory)?;
    let response = format!("WROTE\t{}\t{length}\t{digest}", fields[1]);
    write_authenticated(writer, nonce, secret, &response)?;
    Ok(())
}

struct CommandResult {
    exit_code: i32,
    timed_out: bool,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

fn setsid() -> &'static str {
    if Path::new("/usr/bin/setsid").exists() {
        "/usr/bin/setsid"
    } else {
        "setsid"
    }
}

fn shell() -> &'static str {
    if Path::new("/bin/sh").exists() {
        "/bin/sh"
    } else {
        "sh"
    }
}

fn execute_command(command: &str, timeout_ms: i32) -> Result<CommandResult> {
    let mut child = Command::new(setsid())
        .arg(shell())
        .arg("-c")
        .arg(command)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| Error::invalid_operation("failed to capture stdout"))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| Error::invalid_operation("failed to capture stderr"))?;
    let stdout_capture = Capture::start(stdout, MAXIMUM_COMMAND_OUTPUT_BYTES);
    let stderr_capture = Capture::start(stderr, MAXIMUM_COMMAND_OUTPUT_BYTES);
    let process_id = child.id();

    let deadline = Instant::now() + Duration::from_millis(timeout_ms as u64);
    let mut timed_out = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if Instant::now() >= deadline {
                    timed_out = true;
                    kill_group(process_id);
                    let _ = child.kill();
                    break child.wait()?;
                }
                thread::sleep(Duration::from_millis(5));
            }
            Err(error) => {
                kill_group(process_id);
                let _ = child.kill();
                let _ = child.wait();
                return Err(error.into());
            }
        }
    };
    let _ = drain(&[&stdout_capture, &stderr_capture], CAPTURE_DRAIN_TIMEOUT);
    let stdout = stdout_capture.snapshot();
    let mut stderr = stderr_capture.snapshot();
    if stdout.truncated || stderr.truncated {
        append_output_limit_notice(&mut stderr.data, stdout.truncated, stderr.truncated);
    }
    let exit_code = if timed_out {
        124
    } else {
        status
            .code()
            .unwrap_or_else(|| 128 + status.signal().unwrap_or(0))
    };
    Ok(CommandResult {
        exit_code,
        timed_out,
        stdout: stdout.data,
        stderr: stderr.data,
    })
}

#[cfg(test)]
fn capture_output(mut stream: impl Read) -> io::Result<tizenforge_root_core::process::Captured> {
    let mut captured = tizenforge_root_core::process::Captured::default();
    let mut chunk = [0u8; 8192];
    loop {
        let count = match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(count) => count,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        };
        captured.append(&chunk[..count], MAXIMUM_COMMAND_OUTPUT_BYTES);
    }
    Ok(captured)
}

fn append_output_limit_notice(
    stderr: &mut Vec<u8>,
    stdout_truncated: bool,
    stderr_truncated: bool,
) {
    let streams = match (stdout_truncated, stderr_truncated) {
        (true, true) => "stdout and stderr",
        (true, false) => "stdout",
        (false, true) => "stderr",
        (false, false) => return,
    };
    stderr.extend_from_slice(
        format!("\n[samsung-tv-root: {streams} exceeded the 1 MiB capture limit]\n").as_bytes(),
    );
}

fn read_status_value(path: &str, key: &str) -> String {
    let Ok(text) = fs::read_to_string(path) else {
        return "unavailable".to_string();
    };
    let prefix = format!("{key}:");
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix(&prefix) {
            return rest.trim().to_string();
        }
    }
    "missing".to_string()
}

fn read_text(path: &str) -> String {
    match fs::read_to_string(path) {
        Ok(text) => text.trim().to_string(),
        Err(_) => "unavailable".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static TEST_COUNTER: AtomicUsize = AtomicUsize::new(0);

    struct TestDir(std::path::PathBuf);

    impl TestDir {
        fn new(name: &str) -> TestDir {
            let path = std::env::temp_dir().join(format!(
                "tizenforge-root-agent-{name}-{}-{}",
                std::process::id(),
                TEST_COUNTER.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(&path).unwrap();
            TestDir(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn host_arguments_skip_the_program_name() {
        let program = CString::new("dotnet").unwrap();
        let argument = CString::new("127.0.0.1").unwrap();
        let entries = [program.as_ptr(), argument.as_ptr()];
        let host = Host {
            abi: ABI,
            argc: 2,
            argv: entries.as_ptr(),
            data_dir: std::ptr::null(),
            app_dir: std::ptr::null(),
            package: std::ptr::null(),
        };
        assert_eq!(
            unsafe { tizenforge_root_core::host::arguments(&host) },
            vec!["127.0.0.1".to_string()]
        );
    }

    #[test]
    fn paths_stay_inside_the_staging_root() {
        let root = "/home/owner/share/tmp/sdk_tools/";
        assert_eq!(
            validate_staging_directory("/home/owner/share/tmp/sdk_tools/pkg", root).unwrap(),
            "/home/owner/share/tmp/sdk_tools/pkg/"
        );
        assert!(
            validate_staging_directory("/home/owner/share/tmp/sdk_tools/../other", root).is_err()
        );
        assert!(validate_staging_directory("/tmp/pkg", root).is_err());
        assert!(!is_allowed_file_path(
            "/home/owner/share/tmp/sdk_toolsx/a",
            &format!("{root}pkg/"),
            &format!("{root}pkg/run/")
        ));
        assert!(is_allowed_file_path(
            "/home/owner/share/tmp/sdk_tools/pkg/a",
            &format!("{root}pkg/"),
            &format!("{root}pkg/run/")
        ));
    }

    #[test]
    fn file_operations_stay_inside_the_allowed_directories() {
        let directory = TestDir::new("confinement");
        let staging = directory.path().join("stage");
        let outside = directory.path().join("outside");
        fs::create_dir_all(&staging).unwrap();
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("secret"), b"outside-data").unwrap();
        let staging_text = format!("{}/", staging.display());
        std::os::unix::fs::symlink(outside.join("secret"), staging.join("link")).unwrap();
        std::os::unix::fs::symlink(&outside, staging.join("linkdir")).unwrap();
        let link = staging.join("link").to_string_lossy().into_owned();
        let link_inside = staging
            .join("linkdir/secret")
            .to_string_lossy()
            .into_owned();
        let link_dir_target = staging.join("linkdir/new").to_string_lossy().into_owned();
        for path in [&link, &link_inside] {
            assert!(
                read_allowed_file(path, &staging_text, &staging_text).is_err(),
                "{path}"
            );
        }
        assert!(
            write_allowed_file(&link_dir_target, b"new-data", &staging_text, &staging_text)
                .is_err()
        );
        assert!(!outside.join("new").exists());
        assert_eq!(fs::read(outside.join("secret")).unwrap(), b"outside-data");
        let normal = staging.join("normal");
        let normal_text = normal.to_string_lossy().into_owned();
        write_allowed_file(&normal_text, b"normal-data", &staging_text, &staging_text).unwrap();
        assert_eq!(
            read_allowed_file(&normal_text, &staging_text, &staging_text).unwrap(),
            b"normal-data"
        );
    }

    #[test]
    fn commands_do_not_hang_on_a_pipe_holding_descendant() {
        let started = Instant::now();
        let result = execute_command("sleep 30 & echo hi", 60_000).unwrap();
        assert_eq!(result.stdout, b"hi\n");
        assert_eq!(result.exit_code, 0);
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "took {:?}",
            started.elapsed()
        );
        let _ = execute_command("true", 60_000).unwrap();
    }

    #[test]
    fn output_capture_truncates_and_keeps_the_first_megabyte() {
        let data = vec![7u8; MAXIMUM_COMMAND_OUTPUT_BYTES + 100];
        let captured = capture_output(Cursor::new(data)).unwrap();
        assert_eq!(captured.data.len(), MAXIMUM_COMMAND_OUTPUT_BYTES);
        assert!(captured.truncated);
        let mut stderr = captured.data;
        append_output_limit_notice(&mut stderr, true, false);
        assert!(
            stderr.ends_with(b"\n[samsung-tv-root: stdout exceeded the 1 MiB capture limit]\n")
        );
    }

    #[test]
    fn a_fifo_does_not_block_file_reads_or_the_secret() {
        let directory = TestDir::new("fifo");
        let staging = directory.path().join("stage");
        fs::create_dir_all(&staging).unwrap();
        let staging_text = format!("{}/", staging.display());
        for name in ["read.fifo", "secret.fifo"] {
            let fifo = staging.join(name);
            let path = std::ffi::CString::new(fifo.to_string_lossy().as_bytes()).unwrap();
            assert_eq!(unsafe { libc::mkfifo(path.as_ptr(), 0o600) }, 0);
        }
        let read_fifo = staging.join("read.fifo").to_string_lossy().into_owned();
        let secret_fifo = staging.join("secret.fifo").to_string_lossy().into_owned();
        let started = Instant::now();
        assert!(read_allowed_file(&read_fifo, &staging_text, &staging_text).is_err());
        assert!(read_and_remove_secret(&secret_fifo, &staging_text).is_err());
        assert!(started.elapsed() < Duration::from_secs(20));
        assert!(!staging.join("secret.fifo").exists());
    }

    #[test]
    fn commands_report_the_exit_code_and_output() {
        let result = execute_command("echo ok; echo err >&2; exit 7", 60_000).unwrap();
        assert_eq!(result.exit_code, 7);
        assert!(!result.timed_out);
        assert_eq!(result.stdout, b"ok\n");
        assert_eq!(result.stderr, b"err\n");
    }

    #[test]
    fn commands_time_out_and_kill_their_process_group() {
        let result = execute_command("sleep 60", 100).unwrap();
        assert_eq!(result.exit_code, 124);
        assert!(result.timed_out);
    }

    fn read_test_line(reader: &mut BufReader<TcpStream>) -> String {
        let mut line = Vec::new();
        let mut byte = [0u8; 1];
        loop {
            reader.read_exact(&mut byte).unwrap();
            if byte[0] == b'\n' {
                break;
            }
            line.push(byte[0]);
        }
        String::from_utf8(line).unwrap()
    }

    #[test]
    fn a_mock_host_exercises_authentication_commands_and_files() {
        let directory = TestDir::new("session");
        let staging = directory.path().join("stage");
        let runtime = directory.path().join("run");
        fs::create_dir_all(&staging).unwrap();
        fs::create_dir_all(runtime.join("agent-test")).unwrap();
        let staging_text = format!("{}/", staging.display());
        let runtime_text = format!("{}/agent-test/", runtime.display());
        let readable = staging.join("read.txt");
        fs::write(&readable, b"file-data").unwrap();
        let writable = staging.join("written.txt");
        let secret = [3u8; 32];
        let nonce = [7u8; 32];

        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let readable_text = readable.to_string_lossy().into_owned();
        let writable_text = writable.to_string_lossy().into_owned();

        let host = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .write_all(
                    format!(
                        "{PROTOCOL_VERSION}\t{}\n",
                        tizenforge_root_core::agent::hex_encode(&nonce)
                    )
                    .as_bytes(),
                )
                .unwrap();
            stream.flush().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());

            let auth_line = read_test_line(&mut reader);
            let auth = verify_frame(auth_line.as_bytes(), &secret, &nonce).unwrap();
            assert!(auth.starts_with("AUTH\t"));
            assert_eq!(auth.split('\t').count(), 8);

            stream
                .write_all(&encode_frame("PING\t1", &secret, &nonce).unwrap())
                .unwrap();
            let pong_line = read_test_line(&mut reader);
            let pong = verify_frame(pong_line.as_bytes(), &secret, &nonce).unwrap();
            assert!(pong.starts_with("PONG\t1\t"));

            let command = format!(
                "EXEC\t2\t5000\t{}",
                base64_encode(b"echo ok; echo err >&2; exit 7")
            );
            stream
                .write_all(&encode_frame(&command, &secret, &nonce).unwrap())
                .unwrap();
            let result_line = read_test_line(&mut reader);
            let result = verify_frame(result_line.as_bytes(), &secret, &nonce).unwrap();
            let fields: Vec<&str> = result.split('\t').collect();
            assert_eq!(&fields[..4], &["RESULT", "2", "7", "0"]);
            assert_eq!(base64_decode(fields[4]).unwrap(), b"ok\n");
            assert_eq!(base64_decode(fields[5]).unwrap(), b"err\n");

            let read_command = format!("READFILE\t3\t{}", base64_encode(readable_text.as_bytes()));
            stream
                .write_all(&encode_frame(&read_command, &secret, &nonce).unwrap())
                .unwrap();
            let file_line = read_test_line(&mut reader);
            let file_header = verify_frame(file_line.as_bytes(), &secret, &nonce).unwrap();
            let fields: Vec<&str> = file_header.split('\t').collect();
            assert_eq!(&fields[..3], &["FILE", "3", "9"]);
            let mut data = [0u8; 9];
            reader.read_exact(&mut data).unwrap();
            assert_eq!(&data, b"file-data");
            assert_eq!(fields[3], sha256_hex(b"file-data"));

            let write_data = b"written-data";
            let write_command = format!(
                "WRITEFILE\t4\t{}\t{}\t{}",
                base64_encode(writable_text.as_bytes()),
                write_data.len(),
                sha256_hex(write_data)
            );
            stream
                .write_all(&encode_frame(&write_command, &secret, &nonce).unwrap())
                .unwrap();
            stream.write_all(write_data).unwrap();
            stream.flush().unwrap();
            let wrote_line = read_test_line(&mut reader);
            let wrote = verify_frame(wrote_line.as_bytes(), &secret, &nonce).unwrap();
            assert_eq!(
                wrote,
                format!("WROTE\t4\t{}\t{}", write_data.len(), sha256_hex(write_data))
            );

            stream
                .write_all(&encode_frame("SHUTDOWN\t5", &secret, &nonce).unwrap())
                .unwrap();
            let bye_line = read_test_line(&mut reader);
            assert_eq!(
                verify_frame(bye_line.as_bytes(), &secret, &nonce).unwrap(),
                "BYE\t5"
            );
        });

        run_session(
            "127.0.0.1",
            port,
            &secret,
            &staging_text,
            &runtime_text,
            None,
        )
        .unwrap();
        host.join().unwrap();
        assert_eq!(fs::read(&writable).unwrap(), b"written-data");
        let mode = fs::metadata(&writable).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }
}
