//! The SDB marker handshake between the host CLI and the owner bootstrap app.
//!
//! The CLI writes a request file that contains a random token below the SDK staging
//! folder and starts the hidden `root.bootstrap` app. The app removes the request,
//! runs the SDB sync race and writes one result file that names the token.

/// The SDK staging folder that both sides can write.
pub const STAGING_DIR: &str = "/home/owner/share/tmp/sdk_tools";
/// The name of the request file in the staging folder.
pub const REQUEST_NAME: &str = "tizenforge-root.bootstrap.request";
/// The name prefix of the result files in the staging folder.
pub const RESULT_PREFIX: &str = "tizenforge-root.bootstrap.";
/// The token length in hex characters.
pub const TOKEN_LEN: usize = 32;

/// The path of the request file.
pub fn request_path() -> String {
    format!("{STAGING_DIR}/{REQUEST_NAME}")
}

/// The path of the result file for `token`.
pub fn result_path(token: &str, ok: bool) -> String {
    format!(
        "{STAGING_DIR}/{RESULT_PREFIX}{token}.{}",
        if ok { "ok" } else { "failed" }
    )
}

/// Returns true when `token` is 32 lowercase hex digits.
pub fn valid_token(token: &str) -> bool {
    token.len() == TOKEN_LEN
        && token
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_are_lowercase_hex() {
        assert!(valid_token("0123456789abcdef0123456789abcdef"));
        assert!(!valid_token("0123456789ABCDEF0123456789abcdef"));
        assert!(!valid_token("short"));
        assert!(!valid_token("zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz"));
        assert_eq!(
            result_path("0123456789abcdef0123456789abcdef", true),
            format!("{STAGING_DIR}/{RESULT_PREFIX}0123456789abcdef0123456789abcdef.ok")
        );
    }
}
