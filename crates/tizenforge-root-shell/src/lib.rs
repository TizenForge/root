//! The TV-side root shell routes and on-demand root session of TizenForge Root.
//!
//! The loader's `libtfroot.so` does not start the root service. It only uses the persistent root service
//! protocol. This crate keeps the archive, debug menu and physical-memory routes and the persistent TSR1
//! root session for the TizenForge Root tools.

pub mod session;
pub mod shell;
