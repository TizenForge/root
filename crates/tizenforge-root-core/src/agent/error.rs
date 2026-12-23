use std::fmt;

/// A root agent protocol, authentication, crypto or I/O error.
#[derive(Debug)]
#[non_exhaustive]
pub enum Error {
    /// A frame was not valid UTF-8, had no separator, or failed authentication.
    Frame(String),
    /// An `AUTH` frame was invalid or lacked uid 0.
    Auth(String),
    /// A `PONG`, `RESULT`, `FILE` or `WROTE` frame was invalid.
    Response(String),
    /// A crypto operation failed.
    Crypto(String),
    /// A socket or file operation failed.
    Io(std::io::Error),
}

/// A result with [`Error`] as the default error type.
pub type Result<T, E = Error> = std::result::Result<T, E>;

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Frame(message)
            | Error::Auth(message)
            | Error::Response(message)
            | Error::Crypto(message) => f.write_str(message),
            Error::Io(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Io(error) => Some(error),
            _ => None,
        }
    }
}

impl From<std::io::Error> for Error {
    fn from(error: std::io::Error) -> Error {
        Error::Io(error)
    }
}

pub(crate) fn frame_error(message: impl Into<String>) -> Error {
    Error::Frame(message.into())
}

pub(crate) fn auth_error(message: impl Into<String>) -> Error {
    Error::Auth(message.into())
}

pub(crate) fn response_error(message: impl Into<String>) -> Error {
    Error::Response(message.into())
}

pub(crate) fn crypto_error(message: impl Into<String>) -> Error {
    Error::Crypto(message.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_are_send_sync_and_static() {
        fn check<T: Send + Sync + 'static>() {}
        check::<Error>();
        let io: Error = std::io::Error::from(std::io::ErrorKind::NotFound).into();
        assert!(std::error::Error::source(&io).is_some());
        assert_eq!(frame_error("bad").to_string(), "bad");
    }
}
