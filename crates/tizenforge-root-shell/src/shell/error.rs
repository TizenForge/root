use std::fmt;
use tizenforge_root_core::agent::Error as ProtocolError;

/// A root, preflight, agent, package or SDB error.
#[derive(Debug)]
#[non_exhaustive]
pub enum Error {
    /// A random number, HMAC or RSA operation failed.
    Crypto(String),
    /// Building or writing a package failed.
    Package(String),
    /// A preflight check failed with a code.
    Preflight {
        /// The preflight failure code.
        code: String,
    },
    /// The root agent frame or command failed.
    Agent(String),
    /// The root agent protocol failed.
    Protocol(ProtocolError),
    /// The TV debug menu bootstrap failed.
    Vddebug(String),
    /// An SDB operation failed.
    Sdb(tizenforge_sdb::Error),
    /// A socket or file operation failed.
    Io(std::io::Error),
    /// The .NET host or the .NET runtime is missing.
    Host(String),
}

/// A result with [`Error`] as the default error type.
pub type Result<T, E = Error> = std::result::Result<T, E>;

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Crypto(message)
            | Error::Package(message)
            | Error::Agent(message)
            | Error::Vddebug(message)
            | Error::Host(message) => f.write_str(message),
            Error::Protocol(error) => write!(f, "{error}"),
            Error::Preflight { code } => write!(f, "root preflight: {code}"),
            Error::Sdb(error) => write!(f, "{error}"),
            Error::Io(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Protocol(error) => Some(error),
            Error::Sdb(error) => Some(error),
            Error::Io(error) => Some(error),
            _ => None,
        }
    }
}

impl From<ProtocolError> for Error {
    fn from(error: ProtocolError) -> Error {
        Error::Protocol(error)
    }
}

impl From<tizenforge_sdb::Error> for Error {
    fn from(error: tizenforge_sdb::Error) -> Error {
        Error::Sdb(error)
    }
}

impl From<std::io::Error> for Error {
    fn from(error: std::io::Error) -> Error {
        Error::Io(error)
    }
}

impl From<tizenforge_root_core::bootstrap::Error> for Error {
    fn from(error: tizenforge_root_core::bootstrap::Error) -> Error {
        match error {
            tizenforge_root_core::bootstrap::Error::Crypto(message) => Error::Crypto(message),
            tizenforge_root_core::bootstrap::Error::Package(message) => Error::Package(message),
            tizenforge_root_core::bootstrap::Error::Io(error) => Error::Io(error),
            _ => Error::Package(error.to_string()),
        }
    }
}

pub(crate) fn crypto_error(message: impl Into<String>) -> Error {
    Error::Crypto(message.into())
}

pub(crate) fn preflight_error(code: impl Into<String>) -> Error {
    Error::Preflight { code: code.into() }
}

pub(crate) fn sdb_error(message: impl Into<String>) -> Error {
    Error::Sdb(tizenforge_sdb::Error::Protocol(message.into()))
}

pub(crate) fn agent_error(message: impl Into<String>) -> Error {
    Error::Agent(message.into())
}

pub(crate) fn vddebug_error(message: impl Into<String>) -> Error {
    Error::Vddebug(message.into())
}

pub(crate) fn io_error(error: std::io::Error) -> Error {
    Error::Io(error)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_keep_their_messages_and_sources() {
        assert_eq!(crypto_error("crypto failed").to_string(), "crypto failed");
        assert_eq!(
            preflight_error("tar-unsupported").to_string(),
            "root preflight: tar-unsupported"
        );
        let sdb: Error = tizenforge_sdb::Error::Lock("busy".into()).into();
        assert_eq!(sdb.to_string(), "busy");
        assert!(std::error::Error::source(&sdb).is_some());
        let io: Error = std::io::Error::from(std::io::ErrorKind::NotFound).into();
        assert!(matches!(io, Error::Io(error) if error.kind() == std::io::ErrorKind::NotFound));
    }

    #[test]
    fn errors_are_send_sync_and_static() {
        fn check<T: Send + Sync + 'static>() {}
        check::<Error>();
    }
}
