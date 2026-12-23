//! Starts a library of the app package in a root shell through the .NET host.

use crate::shell::{Error, Result};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

const HOST_DLL: &str = "bin/TizenForge.Loader.dll";
const DOTNET: &str = "/usr/bin/dotnet";
/// The runtime host has the Smack floor label, so every requested label can start it and keep its label.
const CORERUN: &str = "/usr/share/dotnet.tizen/netcoreapp/corerun";
/// The inhouse host has no file capabilities and the Smack label `System`.
const DOTNET_INHOUSE: &str = "/usr/bin/dotnet-inhouse";
const DYNAMIC_LOADERS: [&str; 2] = ["/lib/ld-linux.so.3", "/lib/ld-linux-armhf.so.3"];
const RUNTIME_BASES: [&str; 2] = [
    "/usr/share/dotnet/shared/Microsoft.NETCore.App",
    "/usr/share/dotnet.tizen/netcoreapp",
];

/// The executable that starts the .NET host.
#[derive(Clone, Debug, PartialEq, Eq)]
enum HostExecutable {
    /// The runtime host that keeps the process Smack label.
    RuntimeHost(PathBuf),
    /// The host without file capabilities.
    Inhouse(PathBuf),
    /// The dynamic loader with the regular host as its argument.
    Loader { loader: PathBuf, dotnet: PathBuf },
    /// The regular host directly.
    Direct(PathBuf),
}

/// The .NET host and the newest .NET runtime of the TV.
pub struct DotnetHost {
    dll: PathBuf,
    runtime: PathBuf,
    executable: HostExecutable,
}

impl DotnetHost {
    /// Finds `bin/TizenForge.Loader.dll` in `package_root` and the newest .NET runtime of the TV.
    pub fn open(package_root: &Path) -> Result<DotnetHost> {
        let dll = package_root.join(HOST_DLL);
        if !dll.is_file() {
            return Err(Error::Host(format!(
                "cannot find the .NET host in {}",
                dll.display()
            )));
        }
        let runtime = find_runtime()
            .ok_or_else(|| Error::Host("cannot find the .NET runtime".to_string()))?;
        let executable = if is_executable(Path::new(CORERUN)) {
            HostExecutable::RuntimeHost(PathBuf::from(CORERUN))
        } else if is_executable(Path::new(DOTNET_INHOUSE)) {
            HostExecutable::Inhouse(PathBuf::from(DOTNET_INHOUSE))
        } else if let Some(loader) = DYNAMIC_LOADERS
            .iter()
            .map(PathBuf::from)
            .find(|path| is_executable(path))
        {
            HostExecutable::Loader {
                loader,
                dotnet: PathBuf::from(DOTNET),
            }
        } else {
            HostExecutable::Direct(PathBuf::from(DOTNET))
        };
        Ok(DotnetHost {
            dll,
            runtime,
            executable,
        })
    }

    /// The .NET host file of the package.
    pub fn dll_path(&self) -> &Path {
        &self.dll
    }

    /// The executable and arguments that start the .NET host.
    ///
    /// The runtime host takes the .NET host as its only argument. The other hosts take an explicit
    /// runtime path with `--clr-path`.
    pub fn command(&self) -> (PathBuf, Vec<String>) {
        let dll = self.dll.to_string_lossy().into_owned();
        match &self.executable {
            HostExecutable::RuntimeHost(path) => (path.clone(), vec![dll]),
            HostExecutable::Inhouse(path) => (path.clone(), self.dotnet_arguments()),
            HostExecutable::Loader { loader, dotnet } => {
                let mut arguments = vec![dotnet.to_string_lossy().into_owned()];
                arguments.extend(self.dotnet_arguments());
                (loader.clone(), arguments)
            }
            HostExecutable::Direct(path) => (path.clone(), self.dotnet_arguments()),
        }
    }

    fn dotnet_arguments(&self) -> Vec<String> {
        vec![
            "--clr-path".to_string(),
            self.runtime.to_string_lossy().into_owned(),
            self.dll.to_string_lossy().into_owned(),
        ]
    }

    /// Builds a foreground command for the root shell that starts `libtfroot.so` in switch mode.
    ///
    /// It prints the confirmation of the switch on standard output and returns the exit code of the switch.
    pub fn switch_command(&self, package_root: &Path, data_dir: &Path, spec_path: &Path) -> String {
        let (executable, mut arguments) = self.command();
        arguments.extend([
            "--library".to_string(),
            "libtfroot.so".to_string(),
            "--base-dir".to_string(),
            package_root.to_string_lossy().into_owned(),
            "--data-dir".to_string(),
            data_dir.to_string_lossy().into_owned(),
            "--".to_string(),
            "--tizenforge-switch".to_string(),
            spec_path.to_string_lossy().into_owned(),
        ]);
        let mut command = String::from("env XDG_RUNTIME_DIR=/run LD_LIBRARY_PATH=/usr/lib ");
        command.push_str(&quote(&executable.to_string_lossy()));
        for argument in arguments {
            command.push(' ');
            command.push_str(&quote(&argument));
        }
        command
    }
}

fn is_executable(path: &Path) -> bool {
    fs::metadata(path)
        .is_ok_and(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
}

fn find_runtime() -> Option<PathBuf> {
    for base in RUNTIME_BASES {
        let entries = match fs::read_dir(base) {
            Ok(entries) => entries,
            Err(_) => continue,
        };
        let mut found: Vec<(Vec<u64>, PathBuf)> = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            if !path.join("libcoreclr.so").is_file()
                || !path.join("System.Private.CoreLib.dll").is_file()
            {
                continue;
            }
            let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            found.push((parse_version(name), path));
        }
        found.sort_by(|left, right| left.0.cmp(&right.0));
        if let Some((_, path)) = found.pop() {
            return Some(path);
        }
    }
    None
}

fn parse_version(name: &str) -> Vec<u64> {
    name.split(['.', '-'])
        .map(|part| {
            let digits: String = part.chars().take_while(char::is_ascii_digit).collect();
            digits.parse().unwrap_or(0)
        })
        .collect()
}

fn quote(value: &str) -> String {
    if !value.is_empty()
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_./:@".contains(&byte))
    {
        value.to_string()
    } else {
        format!("'{}'", value.replace('\'', "'\\''"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host(executable: HostExecutable) -> DotnetHost {
        DotnetHost {
            dll: PathBuf::from("/opt/usr/apps/org.example.sshd/bin/TizenForge.Loader.dll"),
            runtime: PathBuf::from("/usr/share/dotnet/shared/Microsoft.NETCore.App/6.0.9"),
            executable,
        }
    }

    fn loader_host() -> DotnetHost {
        host(HostExecutable::Loader {
            loader: PathBuf::from("/lib/ld-linux.so.3"),
            dotnet: PathBuf::from("/usr/bin/dotnet"),
        })
    }

    #[test]
    fn the_switch_command_starts_libtfroot_with_explicit_paths() {
        let command = loader_host().switch_command(
            Path::new("/opt/usr/apps/org.example.sshd"),
            Path::new("/home/owner/apps_rw/org.example.sshd/data"),
            Path::new("/home/owner/apps_rw/org.example.sshd/data/.tizenforge-switch-a.spec"),
        );
        assert_eq!(
            command,
            "env XDG_RUNTIME_DIR=/run LD_LIBRARY_PATH=/usr/lib /lib/ld-linux.so.3 /usr/bin/dotnet --clr-path /usr/share/dotnet/shared/Microsoft.NETCore.App/6.0.9 /opt/usr/apps/org.example.sshd/bin/TizenForge.Loader.dll --library libtfroot.so --base-dir /opt/usr/apps/org.example.sshd --data-dir /home/owner/apps_rw/org.example.sshd/data -- --tizenforge-switch /home/owner/apps_rw/org.example.sshd/data/.tizenforge-switch-a.spec"
        );
        assert!(!command.ends_with('&'));
        assert!(!command.contains(">/dev/null"));
    }

    #[test]
    fn the_command_uses_the_dynamic_loader_for_dotnet() {
        let host = loader_host();
        let (executable, arguments) = host.command();
        assert_eq!(executable, PathBuf::from("/lib/ld-linux.so.3"));
        assert_eq!(
            arguments,
            [
                "/usr/bin/dotnet",
                "--clr-path",
                "/usr/share/dotnet/shared/Microsoft.NETCore.App/6.0.9",
                "/opt/usr/apps/org.example.sshd/bin/TizenForge.Loader.dll",
            ]
        );
        let direct = self::host(HostExecutable::Direct(PathBuf::from("/usr/bin/dotnet")));
        let (executable, arguments) = direct.command();
        assert_eq!(executable, PathBuf::from("/usr/bin/dotnet"));
        assert_eq!(
            arguments,
            [
                "--clr-path",
                "/usr/share/dotnet/shared/Microsoft.NETCore.App/6.0.9",
                "/opt/usr/apps/org.example.sshd/bin/TizenForge.Loader.dll",
            ]
        );
        let inhouse = self::host(HostExecutable::Inhouse(PathBuf::from(
            "/usr/bin/dotnet-inhouse",
        )));
        let (executable, arguments) = inhouse.command();
        assert_eq!(executable, PathBuf::from("/usr/bin/dotnet-inhouse"));
        assert_eq!(
            arguments,
            [
                "--clr-path",
                "/usr/share/dotnet/shared/Microsoft.NETCore.App/6.0.9",
                "/opt/usr/apps/org.example.sshd/bin/TizenForge.Loader.dll",
            ]
        );
        let runtime = self::host(HostExecutable::RuntimeHost(PathBuf::from(CORERUN)));
        let (executable, arguments) = runtime.command();
        assert_eq!(executable, PathBuf::from(CORERUN));
        assert_eq!(
            arguments,
            ["/opt/usr/apps/org.example.sshd/bin/TizenForge.Loader.dll"]
        );
    }

    #[test]
    fn the_command_quotes_spaces_and_quotes() {
        let single = loader_host().switch_command(
            Path::new("/opt/my app"),
            Path::new("/data"),
            Path::new("/data/a'b"),
        );
        assert!(single.contains(
            "--base-dir '/opt/my app' --data-dir /data -- --tizenforge-switch '/data/a'\\''b'"
        ));
        assert_eq!(quote("/opt/app/bin/Runner.dll"), "/opt/app/bin/Runner.dll");
        assert_eq!(quote("/opt/my app/bin"), "'/opt/my app/bin'");
    }

    #[test]
    fn only_an_executable_file_is_a_host() {
        use std::sync::atomic::{AtomicU32, Ordering};
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let path = std::env::temp_dir().join(format!(
            "tizenforge-host-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::write(&path, b"host").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(!is_executable(&path));
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(is_executable(&path));
        fs::remove_file(&path).unwrap();
        assert!(!is_executable(&path));
        assert!(!is_executable(&std::env::temp_dir()));
    }

    #[test]
    fn versions_compare_by_number() {
        assert!(parse_version("6.0.9") > parse_version("3.1.3"));
        assert!(parse_version("10.0.0") > parse_version("6.0.9"));
    }
}
