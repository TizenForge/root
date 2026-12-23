//! A root shell for native apps on Samsung Tizen TVs, and the root-agent protocol client.
//!
//! [`RootShell`] starts an authenticated root agent on the TV through the SDK appinstall archive path (Tizen 4-9)
//! or the debug menu path (Tizen 10) and keeps a direct loopback connection to it.
//!
//! The agent protocol matches the Samsung TV root agent of `vetro`: the server greets the agent with a nonce, every
//! frame carries an HMAC-SHA256 authenticator, and only an agent that proves a full root identity is accepted. The
//! shared frame format, limits and message parsers are in `tizenforge-root-core::agent`.
//!
//! The caller gives the SDB connection for bootstrap. On a TV, the `connect_restoring` function of
//! `tizenforge-sdb-loopback` opens the loopback override and connection that the bootstrap needs.

mod agent;
mod crypto;
mod error;
mod host;
mod payload;
mod platform;
mod preflight;
mod root;
pub mod service;
mod vddebug;

pub use error::*;
pub use host::DotnetHost;
pub use platform::{RootBackend, select_backend, selected_backend};
pub use root::{
    RootShell, cleanup_session, install_boot_hook_loopback, install_boot_hook_via_legacy_route,
    start_session_with_key_file,
};
