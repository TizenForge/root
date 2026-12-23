//! Signed appinstall launch packages and archive-host runtime files for Samsung Tizen TVs.
//!
//! [`build_package`] creates a signed launch package with a fresh RSA-2048 key, and [`RsaSigner`] lets callers reuse a key. [`Runtime`],
//! [`archive_host_deps`] and [`archive_host_runtime_config`] give the `.NET` files that the archive host needs for
//! the `TizenForge.Loader.dll` payload. The `tizenforge-root` crate and host tools use the same code.

mod archive;
mod crypto;
mod error;
mod package;
pub mod staging;

pub use archive::{
    Runtime, archive_host_deps, archive_host_runtime_config, parse_apphost_version,
    parse_runtime_listing, select_runtime,
};
pub use crypto::RsaSigner;
pub use error::{Error, Result};
pub use package::{PASSWD, Package, build_package, build_package_with_signer};

pub(crate) use error::{crypto_error, package_error};
