/// The `.NET` runtime that runs the staged archive host on the TV.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Runtime {
    /// `.NET Core` 3.1 with the `LatestPatch` roll forward.
    Net31,
    /// `.NET` 6.0 or later with the `Major` roll forward.
    Net6,
}

const ARCHIVE_HOST_CONFIG_31: &str = r#"{
  "runtimeOptions": {
    "tfm": "netcoreapp3.1",
    "rollForward": "LatestPatch",
    "framework": {
      "name": "Microsoft.NETCore.App",
      "version": "3.1.0"
    },
    "configProperties": {
      "System.Reflection.Metadata.MetadataUpdater.IsSupported": false
    }
  }
}"#;

const ARCHIVE_HOST_CONFIG_6: &str = r#"{
  "runtimeOptions": {
    "tfm": "net6.0",
    "rollForward": "Major",
    "framework": {
      "name": "Microsoft.NETCore.App",
      "version": "6.0.0"
    },
    "configProperties": {
      "System.Reflection.Metadata.MetadataUpdater.IsSupported": false
    }
  }
}"#;

const ARCHIVE_HOST_DEPS: &str = r#"{
  "runtimeTarget": {
    "name": "@TARGET@",
    "signature": ""
  },
  "compilationOptions": {},
  "targets": {
    "@TARGET@": {
      "TizenForge.Loader/1.0.0.0": {
        "runtime": {
          "TizenForge.Loader.dll": {}
        }
      }
    }
  },
  "libraries": {
    "TizenForge.Loader/1.0.0.0": {
      "type": "project",
      "serviceable": false,
      "sha512": ""
    }
  }
}
"#;

impl Runtime {
    fn target(self) -> &'static str {
        match self {
            Runtime::Net31 => ".NETCoreApp,Version=v3.1",
            Runtime::Net6 => ".NETCoreApp,Version=v6.0",
        }
    }
}

/// The `.deps.json` file of `TizenForge.Loader.dll` for `runtime`.
pub fn archive_host_deps(runtime: Runtime) -> Vec<u8> {
    ARCHIVE_HOST_DEPS
        .replace("@TARGET@", runtime.target())
        .into_bytes()
}

/// The `.runtimeconfig.json` file of `TizenForge.Loader.dll` for `runtime`.
pub fn archive_host_runtime_config(runtime: Runtime) -> &'static [u8] {
    match runtime {
        Runtime::Net31 => ARCHIVE_HOST_CONFIG_31.as_bytes(),
        Runtime::Net6 => ARCHIVE_HOST_CONFIG_6.as_bytes(),
    }
}

/// The runtime versions that `/usr/bin/dotnet --list-runtimes` prints.
pub fn parse_runtime_listing(output: &str) -> Vec<(u32, u32)> {
    let mut versions = Vec::new();
    for line in output.lines() {
        let Some(rest) = line.strip_prefix("Microsoft.NETCore.App ") else {
            continue;
        };
        let mut fields = rest.split_whitespace();
        let Some(version) = fields.next() else {
            continue;
        };
        let Some(marker) = fields.next() else {
            continue;
        };
        if !marker.starts_with('[') {
            continue;
        }
        let mut parts = version.split('.');
        let (Some(major), Some(minor), Some(patch), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        let all_digits =
            |text: &str| !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
        if !all_digits(major) || !all_digits(minor) || !all_digits(patch) {
            continue;
        }
        if let (Ok(major), Ok(minor)) = (major.parse::<u32>(), minor.parse::<u32>()) {
            versions.push((major, minor));
        }
    }
    versions
}

/// The major and minor version of an apphost directory name such as `3.1.3` or `6.0.2`.
pub fn parse_apphost_version(text: &str) -> Option<(u32, u32)> {
    let mut parts = text.split('.');
    let (major, minor, patch, rest) = (parts.next()?, parts.next()?, parts.next()?, parts.next());
    if rest.is_some() {
        return None;
    }
    let digits = |part: &str| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit());
    if !digits(major) || !digits(minor) || !digits(patch) {
        return None;
    }
    Some((major.parse().ok()?, minor.parse().ok()?))
}

/// Selects the archive host runtime from the available runtime versions. The
/// archive host has a config for 3.1 and for 6.0. The 6.0 config rolls forward
/// to 6 and later, so 6, 7, 8 and 9 give Net6. A runtime below 6 that is not
/// 3.1 gives None. The archive route targets Tizen 4 to 9, as Vetro does.
pub fn select_runtime(versions: &[(u32, u32)]) -> Option<Runtime> {
    if versions.iter().any(|&(major, _)| major >= 6) {
        return Some(Runtime::Net6);
    }
    if versions
        .iter()
        .any(|&(major, minor)| major == 3 && minor == 1)
    {
        return Some(Runtime::Net31);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_runtime_configs_choose_the_right_roll_forward() {
        let net31 = std::str::from_utf8(archive_host_runtime_config(Runtime::Net31)).unwrap();
        assert!(net31.contains("\"rollForward\": \"LatestPatch\""));
        assert!(net31.contains("\"tfm\": \"netcoreapp3.1\""));
        assert!(net31.contains("\"version\": \"3.1.0\""));
        let deps31 = String::from_utf8(archive_host_deps(Runtime::Net31)).unwrap();
        assert!(deps31.contains("\".NETCoreApp,Version=v3.1\""));
        assert!(deps31.contains("\"TizenForge.Loader/1.0.0.0\""));
        assert!(deps31.contains("\"TizenForge.Loader.dll\""));

        let net6 = std::str::from_utf8(archive_host_runtime_config(Runtime::Net6)).unwrap();
        assert!(net6.contains("\"rollForward\": \"Major\""));
        assert!(net6.contains("\"tfm\": \"net6.0\""));
        assert!(net6.contains("\"version\": \"6.0.0\""));
        let deps6 = String::from_utf8(archive_host_deps(Runtime::Net6)).unwrap();
        assert!(deps6.contains("\".NETCoreApp,Version=v6.0\""));
        assert!(!deps6.contains("@TARGET@"));
    }

    #[test]
    fn runtime_listing_and_apphost_versions_select_the_bundle() {
        assert_eq!(
            parse_runtime_listing("Microsoft.NETCore.App 3.1.3 [/x]\n"),
            vec![(3, 1)]
        );
        assert_eq!(
            parse_runtime_listing("Microsoft.NETCore.App 8.0.1 [/x]\n"),
            vec![(8, 0)]
        );
        assert!(parse_runtime_listing("Microsoft.NETCore.App 6.0.2\n").is_empty());
        assert_eq!(parse_apphost_version("3.1.3"), Some((3, 1)));
        assert_eq!(parse_apphost_version("6.0.2"), Some((6, 0)));
        assert_eq!(parse_apphost_version("6.0"), None);
        assert_eq!(parse_apphost_version("not-a-version"), None);
        assert_eq!(select_runtime(&[(3, 1)]), Some(Runtime::Net31));
        assert_eq!(select_runtime(&[(8, 0)]), Some(Runtime::Net6));
        assert_eq!(select_runtime(&[(3, 1), (6, 0)]), Some(Runtime::Net6));
        for version in [(2, 1), (3, 0), (5, 0)] {
            assert_eq!(select_runtime(&[version]), None);
        }
    }
}
