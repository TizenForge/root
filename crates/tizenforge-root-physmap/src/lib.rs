//! Physical-memory root path for Samsung Tizen TVs with firmware 1722, 1740 or 0090.
//!
//! The crate ports the direct credential patch of Vetro `VetroPhysmapPersist` 2.12.32. It finds the kernel image
//! through a device node that maps physical memory, walks the task list, and replaces the credentials of the
//! current process with root. When the TizenForge Root package has its service files, it saves the vendor boot hook
//! and writes the TizenForge boot hook. On monitor-only firmware it stops after the credential patch. It does not run
//! a daemon. It does not disarm UEP and it does not use `vetro-cve.elf` or `modprobe_path`.

mod discover;
mod memory;
mod node;
mod physmem;
mod root;
mod variant;

use std::fmt;
use std::fs;

pub use root::{root_current_process, root_current_process_for};

/// The virtual base of the kernel image on these firmware versions.
pub const KIMG_VIRT: u32 = variant::KIMG_VIRT;

const PRD_INFO_PATHS: [&str; 2] = ["/etc/prd_info.ini", "/etc/version.info"];

/// The root error with the diagnostic report that led to it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PhysmapError {
    message: String,
    report: String,
}

impl PhysmapError {
    pub(crate) fn new(message: impl Into<String>, report: impl Into<String>) -> Self {
        PhysmapError {
            message: message.into(),
            report: report.into(),
        }
    }

    /// The short cause of the failure.
    pub fn message(&self) -> &str {
        &self.message
    }

    /// The full report with the device nodes, kernel base and task walk details.
    pub fn report(&self) -> &str {
        &self.report
    }
}

impl fmt::Display for PhysmapError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for PhysmapError {}

/// Returns true when the firmware version is in the physmap allowlist.
///
/// This matches the `backendForFirmware` rule of Vetro 0.7.7 and the `FirmwareSupported` rule of
/// `VetroPhysmapPersist` 2.12.32. The match ignores case.
pub fn firmware_supported(version: &str) -> bool {
    firmware_supported_upper(&version.to_ascii_uppercase())
}

/// Returns true when the firmware of this TV is in the physmap allowlist.
pub fn firmware_allowlisted() -> bool {
    firmware_version().is_some_and(|version| firmware_supported(&version))
}

fn firmware_supported_upper(upper: &str) -> bool {
    let Some(rest) = upper.strip_prefix("T-") else {
        return false;
    };
    if ["KSU2E", "PTM", "X22UD", "NKL"]
        .iter()
        .any(|family| starts_family_patch(rest, family, "-1722."))
    {
        return true;
    }
    if ["PTMLWWC", "PTMWWC"].iter().any(|family| {
        rest.strip_prefix(family)
            .is_some_and(|tail| tail.starts_with("-1740."))
    }) {
        return true;
    }
    if starts_family_patch(rest, "NKL", "-1740.") {
        return true;
    }
    if let Some(tail) = rest.strip_prefix("NKL") {
        let suffix = alphanumeric_prefix(tail);
        let after_family = &tail[suffix..];
        if let Some(after) = after_family.strip_prefix("-0090") {
            return after.is_empty() || after.starts_with('.') || after.starts_with('-');
        }
    }
    false
}

fn starts_family_patch(rest: &str, family: &str, patch: &str) -> bool {
    let Some(tail) = rest.strip_prefix(family) else {
        return false;
    };
    let suffix = alphanumeric_prefix(tail);
    tail[suffix..].starts_with(patch)
}

fn alphanumeric_prefix(text: &str) -> usize {
    text.bytes()
        .take_while(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit())
        .count()
}

/// Returns true for `T-PTMLWWC-1740.x`, which Vetro treats as monitor-only.
pub fn firmware_is_monitor_only(version: &str) -> bool {
    version.to_ascii_uppercase().starts_with("T-PTMLWWC-1740.")
}

/// Returns true when the TV firmware is monitor-only.
pub fn monitor_only_firmware() -> bool {
    firmware_version().is_some_and(|version| firmware_is_monitor_only(&version))
}

/// Returns true for the NKL firmware family.
pub(crate) fn firmware_is_nkl(version: &str) -> bool {
    version.to_ascii_uppercase().starts_with("T-NKL")
}

/// Reads one key from `/etc/prd_info.ini` or `/etc/version.info`.
pub fn read_prd_info_value(key: &str) -> String {
    for path in PRD_INFO_PATHS {
        if let Ok(text) = fs::read_to_string(path)
            && let Some(value) = parse_prd_info_value(&text, key)
        {
            return value;
        }
    }
    String::new()
}

/// The firmware version from `/etc/prd_info.ini` or `/etc/version.info`.
pub fn firmware_version() -> Option<String> {
    let value = read_prd_info_value("Version");
    if value.is_empty() { None } else { Some(value) }
}

/// Parses one `Key=value;` line from a product information file.
pub fn parse_prd_info_value(text: &str, key: &str) -> Option<String> {
    let prefix = format!("{key}=");
    for raw in text.lines() {
        let line = raw.trim();
        let Some(rest) = line.strip_prefix(&prefix) else {
            continue;
        };
        let value = rest.trim().trim_end_matches(';').trim();
        if !value.is_empty() {
            return Some(value.to_string());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn firmware_allowlist_matches_vetro() {
        for version in [
            "T-KSU2EBUABC-1722.0",
            "T-KSU2E-1722.0",
            "T-PTMUABC-1722.1",
            "T-PTMDEUC-1722.1",
            "T-X22UDDEUC-1722.0",
            "T-NKLSAKUC-1722.1",
            "T-PTMLWWC-1740.0",
            "T-PTMWWC-1740.1",
            "T-NKLDABC-1740.0",
            "T-NKLSAKUC-0090",
            "T-NKLSAKUC-0090.1",
            "T-NKLSAKUC-0090-1",
            "t-ksu2ebuabc-1722.0",
        ] {
            assert!(firmware_supported(version), "{version}");
        }
        for version in [
            "",
            "T-FOO-1722.0",
            "T-KSU2EBUABC-1723.0",
            "T-PTMUABC-1740.0",
            "T-X22UDDEUC-1740.0",
            "T-PTMLWWCX-1740.0",
            "T-PTMWWCABC-1740.0",
            "T-NKLSAKUC-0091",
        ] {
            assert!(!firmware_supported(version), "{version}");
        }
    }

    #[test]
    fn firmware_family_helpers_are_case_insensitive() {
        assert!(firmware_is_monitor_only("T-PTMLWWC-1740.0"));
        assert!(firmware_is_monitor_only("t-ptmlwwc-1740.1"));
        assert!(!firmware_is_monitor_only("T-PTMLDEUC-1722.0"));
        assert!(!firmware_is_monitor_only("T-PTMWWC-1740.1"));
        assert!(firmware_is_nkl("T-NKLSAKUC-1722.1"));
        assert!(!firmware_is_nkl("T-KSU2EBUABC-1722.0"));
    }

    #[test]
    fn product_info_values_are_trimmed() {
        let text = "Model=QE65QN90B\nVersion=T-KSU2EBUABC-1722.0;\nBuild=1;\n";
        assert_eq!(
            parse_prd_info_value(text, "Version").as_deref(),
            Some("T-KSU2EBUABC-1722.0")
        );
        assert_eq!(
            parse_prd_info_value(text, "Model").as_deref(),
            Some("QE65QN90B")
        );
        assert_eq!(parse_prd_info_value(text, "Build").as_deref(), Some("1"));
        assert_eq!(parse_prd_info_value(text, "Missing"), None);
        assert_eq!(
            parse_prd_info_value("Version=;\nVersion=ok\n", "Version").as_deref(),
            Some("ok")
        );
    }
}
