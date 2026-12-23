use crate::shell::payload::Runtime;
use crate::shell::{Error, Result, preflight_error};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tizenforge_root_core::bootstrap::{
    parse_apphost_version, parse_runtime_listing, select_runtime,
};
use tizenforge_sdb::{Sdb, capture};

const PROBE_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Debug, Clone, PartialEq, Eq)]
struct ProbeResult {
    ok: bool,
    code: i32,
    output: String,
}

pub(crate) fn runtime(sdb: &Sdb) -> Result<Runtime> {
    let dotnet = run_probe(sdb, "/usr/bin/dotnet", &["--list-runtimes"])?;
    detect_runtime(&dotnet, &SystemFiles)
}

pub(crate) fn check(sdb: &Sdb) -> Result<Runtime> {
    let runtime = runtime(sdb)?;
    let caps = run_probe(
        sdb,
        "getcap",
        &["/usr/bin/dotnet", "/usr/sbin/sdbd-tarlauncher"],
    )?;
    if !caps.ok {
        return Err(failure("capabilities-probe-failed"));
    }
    if !effective_capabilities(
        &caps.output,
        "/usr/bin/dotnet",
        &["cap_setgid", "cap_sys_admin"],
    ) {
        return Err(failure("dotnet-capabilities-missing"));
    }
    if !effective_capabilities(
        &caps.output,
        "/usr/sbin/sdbd-tarlauncher",
        &["cap_setgid", "cap_setuid"],
    ) {
        return Err(failure("launcher-capabilities-missing"));
    }
    let tar = run_probe(sdb, "/usr/bin/tar", &["--help"])?;
    if !tar.ok {
        return Err(failure("tar-probe-failed"));
    }
    if !tar.output.contains("--to-command") {
        return Err(failure("tar-unsupported"));
    }
    Ok(runtime)
}

fn failure(code: &str) -> Error {
    preflight_error(code)
}

fn run_probe(sdb: &Sdb, file: &str, args: &[&str]) -> Result<ProbeResult> {
    let mut command = shell_quote(file);
    for arg in args {
        command.push(' ');
        command.push_str(&shell_quote(arg));
    }
    let capture = capture::run(sdb, &command, PROBE_TIMEOUT)
        .map_err(|_| failure("preflight-probe-failed"))?;
    Ok(ProbeResult {
        ok: capture.code == 0,
        code: capture.code,
        output: String::from_utf8_lossy(&capture.output).into_owned(),
    })
}

fn shell_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

trait ApphostFiles {
    fn canonicalize(&self, path: &Path) -> std::io::Result<PathBuf>;
    fn readable(&self, path: &Path) -> bool;
}

struct SystemFiles;

impl ApphostFiles for SystemFiles {
    fn canonicalize(&self, path: &Path) -> std::io::Result<PathBuf> {
        fs::canonicalize(path)
    }

    fn readable(&self, path: &Path) -> bool {
        fs::File::open(path).is_ok()
    }
}

fn detect_runtime(result: &ProbeResult, files: &dyn ApphostFiles) -> Result<Runtime> {
    if result.ok {
        return select_runtime(&parse_runtime_listing(&result.output))
            .ok_or_else(|| failure("runtime-unsupported"));
    }
    if result.code != 255 || !result.output.contains("Unknown option --list-runtimes") {
        return Err(failure("runtime-probe-failed"));
    }
    let active = Path::new("/usr/share/dotnet.tizen/netcoreapp");
    let real = files
        .canonicalize(active)
        .map_err(|_| failure("runtime-probe-failed"))?;
    let name = real
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| failure("runtime-probe-failed"))?;
    let (major, minor) =
        parse_apphost_version(name).ok_or_else(|| failure("runtime-probe-failed"))?;
    if !files.readable(&active.join("libcoreclr.so"))
        || !files.readable(&active.join("System.Private.CoreLib.dll"))
    {
        return Err(failure("runtime-probe-failed"));
    }
    select_runtime(&[(major, minor)]).ok_or_else(|| failure("runtime-unsupported"))
}

fn effective_capabilities(output: &str, file: &str, required: &[&str]) -> bool {
    let line = output
        .lines()
        .find(|line| line.split_whitespace().next() == Some(file))
        .unwrap_or("");
    let mut caps: Vec<(&str, &str)> = Vec::new();
    let bytes = line.as_bytes();
    let mut index = 0;
    while let Some(offset) = line[index..].find("cap_") {
        let start = index + offset;
        let mut cursor = start;
        let mut names = Vec::new();
        loop {
            let name_start = cursor;
            while cursor < bytes.len()
                && (bytes[cursor].is_ascii_lowercase()
                    || bytes[cursor].is_ascii_digit()
                    || bytes[cursor] == b'_')
            {
                cursor += 1;
            }
            if cursor == name_start {
                break;
            }
            names.push(&line[name_start..cursor]);
            if cursor < bytes.len() && bytes[cursor] == b',' {
                cursor += 1;
                continue;
            }
            break;
        }
        if cursor < bytes.len() && (bytes[cursor] == b'=' || bytes[cursor] == b'+') {
            let flags_start = cursor + 1;
            let mut flags_end = flags_start;
            while flags_end < bytes.len() && matches!(bytes[flags_end], b'e' | b'i' | b'p') {
                flags_end += 1;
            }
            if flags_end > flags_start {
                let flags = &line[flags_start..flags_end];
                for name in names {
                    caps.push((name, flags));
                }
                index = flags_end;
                continue;
            }
        }
        index = start + 4;
    }
    required.iter().all(|required| {
        caps.iter()
            .any(|&(name, flags)| name == *required && flags.contains('e'))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const CAPS: &str = "/usr/bin/dotnet = cap_setgid,cap_sys_admin+ep\n/usr/sbin/sdbd-tarlauncher cap_setuid,cap_setgid=ep\n";
    const VERY_OLD: &str = "Unknown option --list-runtimes.\n";

    struct FakeFs {
        real: Option<&'static str>,
        readable: bool,
    }

    impl ApphostFiles for FakeFs {
        fn canonicalize(&self, _: &Path) -> std::io::Result<PathBuf> {
            self.real
                .map(PathBuf::from)
                .ok_or_else(|| std::io::Error::from(std::io::ErrorKind::NotFound))
        }

        fn readable(&self, _: &Path) -> bool {
            self.readable
        }
    }

    fn probe_result(output: &str) -> Result<Runtime> {
        let result = ProbeResult {
            ok: true,
            code: 0,
            output: output.to_string(),
        };
        detect_runtime(
            &result,
            &FakeFs {
                real: Some("/opt/runtime/6.0.2"),
                readable: true,
            },
        )
    }

    #[test]
    fn listed_runtimes_select_the_bundle() {
        assert_eq!(
            probe_result("Microsoft.NETCore.App 3.1.3 [/x]\n").unwrap(),
            Runtime::Net31
        );
        assert_eq!(
            probe_result("Microsoft.NETCore.App 8.0.1 [/x]\n").unwrap(),
            Runtime::Net6
        );
        assert_eq!(
            probe_result("Microsoft.NETCore.App 3.1.3 [/x]\nMicrosoft.NETCore.App 6.0.2 [/y]\n")
                .unwrap(),
            Runtime::Net6
        );
        for version in ["2.1.4", "3.0.1", "5.0.1"] {
            assert!(probe_result(&format!("Microsoft.NETCore.App {version} [/x]\n")).is_err());
        }
        assert!(parse_runtime_listing("Microsoft.NETCore.App 6.0.2\n").is_empty());
    }

    #[test]
    fn the_samsung_apphost_fallback_reads_the_active_clr() {
        let old = ProbeResult {
            ok: false,
            code: 255,
            output: VERY_OLD.into(),
        };
        let good = FakeFs {
            real: Some("/opt/runtime/3.1.3"),
            readable: true,
        };
        assert_eq!(detect_runtime(&old, &good).unwrap(), Runtime::Net31);
        let good = FakeFs {
            real: Some("/opt/runtime/6.0.1"),
            readable: true,
        };
        assert_eq!(detect_runtime(&old, &good).unwrap(), Runtime::Net6);
        let unsupported = FakeFs {
            real: Some("/opt/runtime/3.0.1"),
            readable: true,
        };
        assert!(detect_runtime(&old, &unsupported).is_err());
        let bad_name = FakeFs {
            real: Some("/opt/runtime/not-a-version"),
            readable: true,
        };
        assert!(detect_runtime(&old, &bad_name).is_err());
        let unreadable = FakeFs {
            real: Some("/opt/runtime/3.1.3"),
            readable: false,
        };
        assert!(detect_runtime(&old, &unreadable).is_err());
        let other = ProbeResult {
            ok: false,
            code: 1,
            output: VERY_OLD.into(),
        };
        assert!(detect_runtime(&other, &good).is_err());
    }

    #[test]
    fn capabilities_require_the_effective_flag() {
        assert!(effective_capabilities(
            CAPS,
            "/usr/bin/dotnet",
            &["cap_setgid", "cap_sys_admin"]
        ));
        assert!(effective_capabilities(
            CAPS,
            "/usr/sbin/sdbd-tarlauncher",
            &["cap_setgid", "cap_setuid"]
        ));
        assert!(!effective_capabilities(
            CAPS,
            "/usr/bin/dotnet",
            &["cap_setuid"]
        ));
        let missing = CAPS.replace("cap_sys_admin+ep", "cap_sys_admin+p");
        assert!(!effective_capabilities(
            &missing,
            "/usr/bin/dotnet",
            &["cap_setgid", "cap_sys_admin"]
        ));
        let first_only = CAPS.lines().next().unwrap();
        assert!(!effective_capabilities(
            first_only,
            "/usr/sbin/sdbd-tarlauncher",
            &["cap_setuid"]
        ));
    }
}
