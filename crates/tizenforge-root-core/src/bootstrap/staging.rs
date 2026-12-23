//! Staging paths and name validation shared by the archive-root launchers.

/// The SDK staging folder on the TV.
pub const STAGING_ROOT: &str = "/home/owner/share/tmp/sdk_tools";
/// The folder with the signed on-demand archives.
pub const ON_DEMAND_ROOT: &str = "/home/owner/share/tmp/sdk_tools/on-demand";
/// The prefix of an archive-root staging package.
pub const PACKAGE_PREFIX: &str = "archive-root-";

/// True when `name` is an `archive-root-<16 lowercase hex>` package name.
pub fn valid_package_name(name: &str) -> bool {
    let Some(hex) = name.strip_prefix(PACKAGE_PREFIX) else {
        return false;
    };
    hex.len() == 16
        && hex
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn package_names_need_the_archive_root_prefix_and_sixteen_lowercase_hex_digits() {
        assert!(valid_package_name("archive-root-0123456789abcdef"));
        assert!(!valid_package_name("archive-root-0123456789ABCDEF"));
        assert!(!valid_package_name("archive-root-0123"));
        assert!(!valid_package_name("other-0123456789abcdef"));
        assert!(!valid_package_name("archive-root-0123456789abcdef/.."));
    }
}
