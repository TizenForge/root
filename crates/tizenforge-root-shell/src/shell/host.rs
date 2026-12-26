//! Starts a library of the app package in a root shell through the .NET host.

use crate::shell::{Error, Result};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

const HOST_DLL: &str = "bin/TizenForge.Loader.dll";
/// The package host that loads the .NET runtime of the TV directly.
const PACKAGE_HOST: &str = "bin/tfdotnet";
/// The host file in the read-only view of the root supervisor.
const VIEW_HOST: &str = "tfdotnet";
/// The view folder next to the root service socket.
const VIEW_NAME: &str = "tizenforge-root-view";
const DOTNET: &str = "/usr/bin/dotnet";
/// The runtime host has the Smack floor label, so every requested label can start it and keep its label.
const CORERUN: &str = "/usr/share/dotnet.tizen/netcoreapp/corerun";
/// The inhouse host has no file capabilities and the Smack label `System`.
const DOTNET_INHOUSE: &str = "/usr/bin/dotnet-inhouse";
const DYNAMIC_LOADERS: [&str; 2] = ["/lib/ld-linux.so.3", "/lib/ld-linux-armhf.so.3"];
const RUNTIME_BASES: [&str; 3] = [
    "/usr/share/dotnet/shared/Microsoft.NETCore.App",
    "/usr/share/dotnet.tizen/netcoreapp",
    "/usr/share/dotnet.tizen",
];

/// One way to start the .NET host.
#[derive(Clone, Debug, PartialEq, Eq)]
enum HostExecutable {
    /// The package host in the read-only view of the root supervisor.
    View(PathBuf),
    /// The view host through the dynamic loader when the kernel refuses direct exec.
    ViewLoader { loader: PathBuf, host: PathBuf },
    /// The package host in the app package.
    Package(PathBuf),
    /// The package host through the dynamic loader when the kernel refuses direct exec.
    PackageLoader { loader: PathBuf, host: PathBuf },
    /// The runtime host that keeps the process Smack label.
    RuntimeHost(PathBuf),
    /// The host without file capabilities.
    Inhouse(PathBuf),
    /// The dynamic loader with the regular host as its argument.
    Loader { loader: PathBuf, dotnet: PathBuf },
    /// The regular host directly.
    Direct(PathBuf),
}

/// The .NET host and its runtime.
pub struct DotnetHost {
    dll: PathBuf,
    runtime: Option<PathBuf>,
    executables: Vec<HostExecutable>,
}

impl DotnetHost {
    /// Finds `bin/TizenForge.Loader.dll` in `package_root` and the .NET hosts of the TV.
    ///
    /// The order is the read-only view host, the package host, corerun, dotnet-inhouse and the regular host. The shell
    /// tries the next host when it cannot start a host.
    pub fn open(package_root: &Path) -> Result<DotnetHost> {
        let dll = package_root.join(HOST_DLL);
        if !dll.is_file() {
            return Err(Error::Host(format!(
                "cannot find the .NET host in {}",
                dll.display()
            )));
        }
        let runtime = find_runtime();
        let dynamic_loader = DYNAMIC_LOADERS
            .iter()
            .map(PathBuf::from)
            .find(|path| is_executable(path));
        let mut executables = Vec::new();
        let view_host = view_dir().join(VIEW_HOST);
        if is_executable(&view_host) {
            executables.push(HostExecutable::View(view_host.clone()));
        }
        if view_host.is_file()
            && let Some(loader) = dynamic_loader.clone()
        {
            executables.push(HostExecutable::ViewLoader {
                loader,
                host: view_host.clone(),
            });
        }
        let package_host = package_root.join(PACKAGE_HOST);
        if is_executable(&package_host) {
            executables.push(HostExecutable::Package(package_host.clone()));
        }
        if package_host.is_file()
            && let Some(loader) = dynamic_loader.clone()
        {
            executables.push(HostExecutable::PackageLoader {
                loader,
                host: package_host.clone(),
            });
        }
        if is_executable(Path::new(CORERUN)) {
            executables.push(HostExecutable::RuntimeHost(PathBuf::from(CORERUN)));
        }
        if runtime.is_some() {
            if is_executable(Path::new(DOTNET_INHOUSE)) {
                executables.push(HostExecutable::Inhouse(PathBuf::from(DOTNET_INHOUSE)));
            }
            if let Some(loader) = dynamic_loader {
                executables.push(HostExecutable::Loader {
                    loader,
                    dotnet: PathBuf::from(DOTNET),
                });
            }
            if is_executable(Path::new(DOTNET)) {
                executables.push(HostExecutable::Direct(PathBuf::from(DOTNET)));
            }
        }
        if executables.is_empty() {
            return Err(Error::Host(format!(
                "cannot find the .NET host tfdotnet in {} or {}, or another .NET host",
                view_host.display(),
                package_host.display()
            )));
        }
        Ok(DotnetHost {
            dll,
            runtime,
            executables,
        })
    }

    /// The .NET host file of the package.
    pub fn dll_path(&self) -> &Path {
        &self.dll
    }

    /// The executable and arguments of the first host.
    pub fn command(&self) -> (PathBuf, Vec<String>) {
        self.commands()
            .into_iter()
            .next()
            .unwrap_or_else(|| (self.dll.clone(), Vec::new()))
    }

    /// All executables and arguments that can start the .NET host, best first.
    pub fn commands(&self) -> Vec<(PathBuf, Vec<String>)> {
        let dll = self.dll.to_string_lossy().into_owned();
        self.executables
            .iter()
            .map(|executable| match executable {
                HostExecutable::View(path) => (path.clone(), vec![dll.clone()]),
                HostExecutable::ViewLoader { loader, host }
                | HostExecutable::PackageLoader { loader, host } => (
                    loader.clone(),
                    vec![host.to_string_lossy().into_owned(), dll.clone()],
                ),
                HostExecutable::Package(path) => (path.clone(), vec![dll.clone()]),
                HostExecutable::RuntimeHost(path) => (path.clone(), vec![dll.clone()]),
                HostExecutable::Inhouse(path) => (path.clone(), self.dotnet_arguments()),
                HostExecutable::Loader { loader, dotnet } => {
                    let mut arguments = vec![dotnet.to_string_lossy().into_owned()];
                    arguments.extend(self.dotnet_arguments());
                    (loader.clone(), arguments)
                }
                HostExecutable::Direct(path) => (path.clone(), self.dotnet_arguments()),
            })
            .collect()
    }

    fn dotnet_arguments(&self) -> Vec<String> {
        let runtime = self
            .runtime
            .as_ref()
            .map(|path| path.to_string_lossy().into_owned())
            .unwrap_or_default();
        vec![
            "--clr-path".to_string(),
            runtime,
            self.dll.to_string_lossy().into_owned(),
        ]
    }

    /// Builds a foreground command for the root shell that starts `libtfroot.so` in switch mode.
    ///
    /// It tries the hosts in order when the shell cannot start a host. It prints the confirmation of the switch on
    /// standard output and returns the exit code of the switch.
    pub fn switch_command(&self, package_root: &Path, data_dir: &Path, spec_path: &Path) -> String {
        let attempts: Vec<String> = self
            .commands()
            .iter()
            .map(|command| switch_attempt(command, package_root, data_dir, spec_path))
            .collect();
        if attempts.len() <= 1 {
            return attempts.into_iter().next().unwrap_or_default();
        }
        let mut text = String::new();
        for (index, attempt) in attempts.iter().enumerate() {
            if index > 0 {
                text.push_str("if [ \"$rc\" = 126 ] || [ \"$rc\" = 127 ]; then ");
            }
            text.push_str(attempt);
            text.push_str("; rc=$?; ");
        }
        for _ in 1..attempts.len() {
            text.push_str("fi; ");
        }
        text.push_str("exit \"$rc\"");
        text
    }
}

/// The read-only view folder that the root supervisor creates next to the root socket.
pub fn view_dir() -> PathBuf {
    tizenforge_root_core::service::socket_path()
        .parent()
        .unwrap_or_else(|| Path::new("/run"))
        .join(VIEW_NAME)
}

fn switch_attempt(
    command: &(PathBuf, Vec<String>),
    package_root: &Path,
    data_dir: &Path,
    spec_path: &Path,
) -> String {
    let (executable, arguments) = command;
    let mut arguments = arguments.clone();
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
    let mut text = String::from("env XDG_RUNTIME_DIR=/run LD_LIBRARY_PATH=/usr/lib ");
    text.push_str(&quote(&executable.to_string_lossy()));
    for argument in arguments {
        text.push(' ');
        text.push_str(&quote(&argument));
    }
    text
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
            runtime: Some(PathBuf::from(
                "/usr/share/dotnet/shared/Microsoft.NETCore.App/6.0.9",
            )),
            executables: vec![executable],
        }
    }

    fn view_host() -> DotnetHost {
        host(HostExecutable::View(PathBuf::from(
            "/run/tizenforge-root-view/tfdotnet",
        )))
    }

    fn loader_host() -> DotnetHost {
        host(HostExecutable::Loader {
            loader: PathBuf::from("/lib/ld-linux.so.3"),
            dotnet: PathBuf::from("/usr/bin/dotnet"),
        })
    }

    #[test]
    fn the_switch_command_starts_libtfroot_from_the_view_host() {
        let command = view_host().switch_command(
            Path::new("/opt/usr/apps/org.example.sshd"),
            Path::new("/home/owner/apps_rw/org.example.sshd/data"),
            Path::new("/home/owner/apps_rw/org.example.sshd/data/.tizenforge-switch-a.spec"),
        );
        assert_eq!(
            command,
            "env XDG_RUNTIME_DIR=/run LD_LIBRARY_PATH=/usr/lib /run/tizenforge-root-view/tfdotnet /opt/usr/apps/org.example.sshd/bin/TizenForge.Loader.dll --library libtfroot.so --base-dir /opt/usr/apps/org.example.sshd --data-dir /home/owner/apps_rw/org.example.sshd/data -- --tizenforge-switch /home/owner/apps_rw/org.example.sshd/data/.tizenforge-switch-a.spec"
        );
        assert!(!command.ends_with('&'));
        assert!(!command.contains(">/dev/null"));
    }

    #[test]
    fn the_view_host_tries_the_dynamic_loader_after_direct_exec() {
        let loader = host(HostExecutable::ViewLoader {
            loader: PathBuf::from("/lib/ld-linux.so.3"),
            host: PathBuf::from("/run/tizenforge-root-view/tfdotnet"),
        });
        let (executable, arguments) = loader.command();
        assert_eq!(executable, PathBuf::from("/lib/ld-linux.so.3"));
        assert_eq!(
            arguments,
            [
                "/run/tizenforge-root-view/tfdotnet",
                "/opt/usr/apps/org.example.sshd/bin/TizenForge.Loader.dll",
            ]
        );
        let command = loader.switch_command(
            Path::new("/opt/usr/apps/org.example.sshd"),
            Path::new("/data"),
            Path::new("/data/a.spec"),
        );
        assert!(command.starts_with(
            "env XDG_RUNTIME_DIR=/run LD_LIBRARY_PATH=/usr/lib /lib/ld-linux.so.3 /run/tizenforge-root-view/tfdotnet /opt/usr/apps/org.example.sshd/bin/TizenForge.Loader.dll"
        ));
    }

    #[test]
    fn the_switch_command_falls_back_to_the_next_host() {
        let multi = DotnetHost {
            dll: PathBuf::from("/opt/usr/apps/org.example.sshd/bin/TizenForge.Loader.dll"),
            runtime: Some(PathBuf::from(
                "/usr/share/dotnet/shared/Microsoft.NETCore.App/6.0.9",
            )),
            executables: vec![
                HostExecutable::View(PathBuf::from("/run/tizenforge-root-view/tfdotnet")),
                HostExecutable::RuntimeHost(PathBuf::from(CORERUN)),
            ],
        };
        let command = multi.switch_command(
            Path::new("/opt/usr/apps/org.example.sshd"),
            Path::new("/data"),
            Path::new("/data/a.spec"),
        );
        assert!(command.contains("/run/tizenforge-root-view/tfdotnet"));
        assert!(command.contains(CORERUN));
        assert!(command.contains("if [ \"$rc\" = 126 ] || [ \"$rc\" = 127 ]; then "));
        assert!(command.ends_with("fi; exit \"$rc\""));
    }

    #[test]
    fn the_command_uses_the_host_and_the_package_dll() {
        let host = self::host(HostExecutable::Package(PathBuf::from(
            "/opt/usr/apps/org.example.sshd/bin/tfdotnet",
        )));
        let (executable, arguments) = host.command();
        assert_eq!(
            executable,
            PathBuf::from("/opt/usr/apps/org.example.sshd/bin/tfdotnet")
        );
        assert_eq!(
            arguments,
            ["/opt/usr/apps/org.example.sshd/bin/TizenForge.Loader.dll"]
        );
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
