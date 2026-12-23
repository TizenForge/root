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

/// The request of the host CLI for the owner bootstrap app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    /// The random token of this request.
    pub token: String,
    /// The app that becomes the boot Home app, when the CLI asks for it.
    pub home: Option<String>,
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

/// Returns true when `id` can be an app ID in a bootstrap request.
pub fn valid_app_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 127
        && !id.starts_with('.')
        && !id.ends_with('.')
        && !id.contains("..")
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

/// Makes the request text. The first line is the token, and the optional second line is the boot Home app.
pub fn encode_request(token: &str, home: Option<&str>) -> String {
    let mut text = format!("{token}\n");
    if let Some(home) = home {
        text.push_str(home);
        text.push('\n');
    }
    text
}

/// Reads the request text. Returns `None` when the token or the app ID is invalid.
pub fn parse_request(text: &str) -> Option<Request> {
    let mut lines = text.lines().map(str::trim);
    let token = lines.next()?;
    if !valid_token(token) {
        return None;
    }
    let home = match lines.next() {
        Some("") | None => None,
        Some(home) if valid_app_id(home) => Some(home.to_string()),
        Some(_) => return None,
    };
    if lines.any(|line| !line.is_empty()) {
        return None;
    }
    Some(Request {
        token: token.to_string(),
        home,
    })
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

    #[test]
    fn a_request_carries_an_optional_home_app() {
        let token = "0123456789abcdef0123456789abcdef";
        assert_eq!(
            parse_request(&encode_request(token, None)),
            Some(Request {
                token: token.into(),
                home: None
            })
        );
        let home = "io.github.tizenforge.system.startup";
        assert_eq!(
            parse_request(&encode_request(token, Some(home))),
            Some(Request {
                token: token.into(),
                home: Some(home.into())
            })
        );
        assert!(parse_request(&format!("{token}\n../bad\n")).is_none());
        assert!(parse_request(&format!("{token}\nextra\nmore\n")).is_none());
        assert!(!valid_app_id(""));
        assert!(!valid_app_id("a/b"));
        assert!(valid_app_id("io.github.tizenforge.system.startup"));
    }
}
