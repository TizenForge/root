use std::fs;

const TIZEN_RELEASE: &str = "/etc/tizen-release";

/// The bootstrap backend for the TV's firmware or Tizen generation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RootBackend {
    Archive,
    VddebugMenu,
    Physmap,
    SdbSyncRace,
}

/// Reads the platform version from `/etc/tizen-release`.
pub(crate) fn release_platform_version() -> Option<String> {
    let text = fs::read_to_string(TIZEN_RELEASE).ok()?;
    parse_release_platform_version(&text)
}

/// Reads the firmware version from `/etc/prd_info.ini` or `/etc/version.info`.
pub(crate) fn firmware_version() -> Option<String> {
    tizenforge_root_physmap::firmware_version()
}

/// Chooses the physmap backend when the firmware version is in the allowlist.
pub(crate) fn backend_for_firmware(value: Option<&str>) -> Option<RootBackend> {
    let value = value?;
    if value.is_empty() {
        return None;
    }
    if tizenforge_root_physmap::firmware_supported(value) {
        Some(RootBackend::Physmap)
    } else {
        None
    }
}

/// The first firmware build month that uses the SDB sync race instead of the legacy routes.
const SDB_RACE_BUILD: (u32, u32) = (2026, 11);

/// Returns the year and month of the build date in a build string.
///
/// Build values contain the release date, for example `TIZEN-TRUNK2023-PontusM-HOTFIX-RELEASE_20261113.2`.
pub(crate) fn build_month(build: &str) -> Option<(u32, u32)> {
    let digits: String = build.chars().filter(char::is_ascii_digit).collect();
    let bytes = digits.as_bytes();
    for window in bytes.windows(8) {
        let text = std::str::from_utf8(window).ok()?;
        let year = text[0..4].parse::<u32>().ok()?;
        let month = text[4..6].parse::<u32>().ok()?;
        let day = text[6..8].parse::<u32>().ok()?;
        if (1990..=2100).contains(&year) && (1..=12).contains(&month) && (1..=31).contains(&day) {
            return Some((year, month));
        }
    }
    None
}

/// Returns true for a firmware build released before November 2026.
pub(crate) fn is_before_november_2026(build: Option<&str>) -> bool {
    build
        .and_then(build_month)
        .is_some_and(|date| date < SDB_RACE_BUILD)
}

/// Chooses the root backend from the environment override, the firmware version, the build and the platform version.
///
/// The physmap firmware allowlist takes priority over the build rule, as in Vetro 0.7.7.
/// A build before November 2026 uses the legacy platform routes. Other firmware uses the SDB sync race fallback.
pub fn select_backend(
    platform_version: Option<&str>,
    firmware: Option<&str>,
    build: Option<&str>,
    override_value: Option<&str>,
) -> RootBackend {
    match override_value {
        Some("physmap") => return RootBackend::Physmap,
        Some("vddebugmenu") => return RootBackend::VddebugMenu,
        Some("archive") => return RootBackend::Archive,
        Some("sdb-sync-race") => return RootBackend::SdbSyncRace,
        _ => {}
    }
    if let Some(backend) = backend_for_firmware(firmware) {
        return backend;
    }
    if is_before_november_2026(build) {
        return backend_for_platform_version(platform_version);
    }
    RootBackend::SdbSyncRace
}

/// Selects the root backend for this TV.
pub fn selected_backend() -> RootBackend {
    let override_value = std::env::var("TIZENFORGE_ROOT_BACKEND").ok();
    let platform_version = release_platform_version();
    let firmware = firmware_version();
    let build = tizenforge_root_physmap::read_prd_info_value("Build");
    let build = if build.is_empty() { None } else { Some(build) };
    select_backend(
        platform_version.as_deref(),
        firmware.as_deref(),
        build.as_deref(),
        override_value.as_deref(),
    )
}

/// Chooses the SDB bootstrap backend from the environment override and the platform version.
///
/// The physmap and sdb-sync-race backends do not launch a root agent through SDB, so their override keeps
/// the platform selection here.
pub(crate) fn bootstrap_backend_for(
    platform_version: Option<&str>,
    override_value: Option<&str>,
) -> RootBackend {
    match override_value {
        Some("vddebugmenu") => RootBackend::VddebugMenu,
        Some("archive") => RootBackend::Archive,
        _ => backend_for_platform_version(platform_version),
    }
}

/// Parses `VERSION = 10.0.0` or `Tizen10/TV ...` from a release file.
pub(crate) fn parse_release_platform_version(text: &str) -> Option<String> {
    for line in text.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("VERSION") {
            let rest = rest.trim_start();
            if let Some(rest) = rest.strip_prefix('=') {
                let version = version_prefix(rest.trim_start());
                if let Some(version) = version {
                    return Some(version);
                }
            }
        }
    }
    for line in text.lines() {
        let line = line.trim_start();
        if let Some(rest) = line.strip_prefix("Tizen") {
            let version = version_prefix(rest.trim_start());
            if let Some(version) = version {
                return Some(version);
            }
        }
    }
    None
}

fn version_prefix(text: &str) -> Option<String> {
    let version: String = text
        .chars()
        .take_while(|character| character.is_ascii_digit() || *character == '.')
        .collect();
    let parts: Vec<&str> = version.split('.').collect();
    if parts.is_empty() || parts.len() > 3 {
        return None;
    }
    let major = parts.first()?;
    if major.is_empty() || major.len() > 2 || !major.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    for part in &parts[1..] {
        if part.is_empty() || !part.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
    }
    Some(version)
}

fn platform_major(value: Option<&str>) -> Option<u32> {
    let value = value?;
    if version_prefix(value).as_deref() != Some(value) {
        return None;
    }
    value.split('.').next()?.parse().ok()
}

/// Chooses the backend from the platform major version. Unknown versions keep the archive path.
pub(crate) fn backend_for_platform_version(value: Option<&str>) -> RootBackend {
    if platform_major(value) == Some(10) {
        RootBackend::VddebugMenu
    } else {
        RootBackend::Archive
    }
}

/// Vetro falls back from the archive route to vddebugmenu once on Tizen 6-9 when the archive route is blocked.
pub(crate) fn allows_vddebug_fallback(value: Option<&str>) -> bool {
    matches!(platform_major(value), Some(6..=9))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn release_versions_are_parsed_like_vetro() {
        assert_eq!(
            parse_release_platform_version("VERSION = 10.0.0\n"),
            Some("10.0.0".into())
        );
        assert_eq!(
            parse_release_platform_version("Tizen10/TV 2025\nVERSION = 10.0.0\n"),
            Some("10.0.0".into())
        );
        assert_eq!(
            parse_release_platform_version("Tizen7/TV\n"),
            Some("7".into())
        );
        assert_eq!(
            parse_release_platform_version("VERSION=7.0\n"),
            Some("7.0".into())
        );
        assert_eq!(parse_release_platform_version("VERSION = 10.0.0.1\n"), None);
        assert_eq!(parse_release_platform_version("not a version\n"), None);
    }

    #[test]
    fn tizen_10_selects_vddebugmenu() {
        assert_eq!(
            backend_for_platform_version(Some("10.0.0")),
            RootBackend::VddebugMenu
        );
        assert_eq!(
            backend_for_platform_version(Some("7.0.0")),
            RootBackend::Archive
        );
        assert_eq!(backend_for_platform_version(None), RootBackend::Archive);
        assert!(allows_vddebug_fallback(Some("6.5")));
        assert!(allows_vddebug_fallback(Some("9.0")));
        assert!(!allows_vddebug_fallback(Some("10.0")));
        assert!(!allows_vddebug_fallback(Some("5.5")));
        assert!(!allows_vddebug_fallback(None));
    }

    #[test]
    fn allowed_firmware_selects_physmap_before_the_platform_version() {
        let build = Some("TIZEN-TRUNK2023-PontusM-HOTFIX-RELEASE_20261113.2");
        for firmware in [
            "T-KSU2EBUABC-1722.0",
            "T-PTMUABC-1722.1",
            "T-X22UDDEUC-1722.0",
            "T-NKLSAKUC-1722.1",
            "T-PTMLWWC-1740.0",
            "T-PTMWWC-1740.1",
            "T-NKLDABC-1740.0",
            "T-NKLSAKUC-0090",
        ] {
            assert_eq!(
                backend_for_firmware(Some(firmware)),
                Some(RootBackend::Physmap),
                "{firmware}"
            );
            assert_eq!(
                select_backend(Some("10.0.0"), Some(firmware), None, None),
                RootBackend::Physmap,
                "{firmware}"
            );
            assert_eq!(
                select_backend(Some("7.0.0"), Some(firmware), build, None),
                RootBackend::Physmap,
                "{firmware}"
            );
        }
        assert_eq!(
            backend_for_firmware(Some("T-PTMDEUC-REL-202408210126")),
            None
        );
        assert_eq!(backend_for_firmware(Some("")), None);
        assert_eq!(backend_for_firmware(None), None);
    }

    #[test]
    fn november_2026_and_newer_builds_select_the_sdb_sync_race() {
        let firmware = Some("T-PTMCDEUC-2005.3");
        let build = Some("TIZEN-TRUNK2023-PontusM-HOTFIX-RELEASE_20261113.2");
        assert_eq!(
            build_month("TIZEN-TRUNK2023-RELEASE_20251113.2"),
            Some((2025, 11))
        );
        assert_eq!(
            build_month("TIZEN-TRUNK2023-RELEASE_20261113.2"),
            Some((2026, 11))
        );
        assert_eq!(build_month("T-PTMCDEUC-REL-202612011302"), Some((2026, 12)));
        assert_eq!(build_month("not a date"), None);
        assert!(is_before_november_2026(Some(
            "TIZEN-TRUNK2023-RELEASE_20261031.1"
        )));
        assert!(!is_before_november_2026(build));
        assert!(!is_before_november_2026(Some(
            "TIZEN-TRUNK2023-RELEASE_20261201.1"
        )));
        assert!(!is_before_november_2026(None));
        for build in [build, Some("TIZEN-TRUNK2023-RELEASE_20261201.1"), None] {
            assert_eq!(
                select_backend(Some("7.0.0"), firmware, build, None),
                RootBackend::SdbSyncRace
            );
            assert_eq!(
                select_backend(Some("10.0.0"), firmware, build, None),
                RootBackend::SdbSyncRace
            );
        }
    }

    #[test]
    fn older_firmware_keeps_the_legacy_platform_selection() {
        let build = Some("TIZEN-TRUNK2023-RELEASE_20251113.2");
        assert_eq!(
            select_backend(Some("10.0.0"), Some("T-PTMCDEUC-2024"), build, None),
            RootBackend::VddebugMenu
        );
        assert_eq!(
            select_backend(Some("7.0.0"), Some("T-PTMCDEUC-2024"), build, None),
            RootBackend::Archive
        );
        assert_eq!(
            select_backend(None, Some("T-PTMCDEUC-2024"), build, None),
            RootBackend::Archive
        );
        assert_eq!(
            select_backend(None, None, None, None),
            RootBackend::SdbSyncRace
        );
    }

    #[test]
    fn bootstrap_override_reaches_the_sdb_path() {
        assert_eq!(
            bootstrap_backend_for(Some("7.0.0"), Some("vddebugmenu")),
            RootBackend::VddebugMenu
        );
        assert_eq!(
            bootstrap_backend_for(Some("10.0.0"), Some("archive")),
            RootBackend::Archive
        );
        assert_eq!(
            bootstrap_backend_for(Some("7.0.0"), Some("physmap")),
            RootBackend::Archive
        );
        assert_eq!(
            bootstrap_backend_for(Some("10.0.0"), Some("physmap")),
            RootBackend::VddebugMenu
        );
        assert_eq!(
            bootstrap_backend_for(Some("7.0.0"), Some("sdb-sync-race")),
            RootBackend::Archive
        );
        assert_eq!(
            bootstrap_backend_for(Some("10.0.0"), Some("sdb-sync-race")),
            RootBackend::VddebugMenu
        );
        assert_eq!(
            bootstrap_backend_for(Some("10.0.0"), Some("other")),
            RootBackend::VddebugMenu
        );
        assert_eq!(
            bootstrap_backend_for(Some("7.0.0"), None),
            RootBackend::Archive
        );
    }

    #[test]
    fn environment_override_wins_over_firmware() {
        let firmware = Some("T-KSU2EBUABC-1722.0");
        let build = Some("TIZEN-TRUNK2023-RELEASE_20251113.2");
        assert_eq!(
            select_backend(Some("7.0.0"), firmware, build, Some("physmap")),
            RootBackend::Physmap
        );
        assert_eq!(
            select_backend(Some("7.0.0"), firmware, build, Some("vddebugmenu")),
            RootBackend::VddebugMenu
        );
        assert_eq!(
            select_backend(Some("7.0.0"), firmware, build, Some("archive")),
            RootBackend::Archive
        );
        assert_eq!(
            select_backend(Some("7.0.0"), firmware, build, Some("sdb-sync-race")),
            RootBackend::SdbSyncRace
        );
        assert_eq!(
            select_backend(Some("7.0.0"), firmware, build, Some("other")),
            RootBackend::Physmap
        );
        assert_eq!(
            select_backend(Some("10.0.0"), None, None, Some("physmap")),
            RootBackend::Physmap
        );
    }
}
