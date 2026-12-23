use std::fmt;

/// A key, signature or package error.
#[derive(Debug)]
#[non_exhaustive]
pub enum Error {
    /// A random number or RSA operation failed.
    Crypto(String),
    /// Building or writing a package failed.
    Package(String),
    /// A file operation failed.
    Io(std::io::Error),
}

/// A result with [`Error`] as the default error type.
pub type Result<T, E = Error> = std::result::Result<T, E>;

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Crypto(message) | Error::Package(message) => f.write_str(message),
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

pub(crate) fn crypto_error(message: impl Into<String>) -> Error {
    Error::Crypto(message.into())
}

pub(crate) fn package_error(message: impl Into<String>) -> Error {
    Error::Package(message.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_are_send_sync_and_static() {
        fn check<T: Send + Sync + 'static>() {}
        check::<Error>();
        assert_eq!(crypto_error("crypto failed").to_string(), "crypto failed");
        assert_eq!(
            package_error("package failed").to_string(),
            "package failed"
        );
    }
}
