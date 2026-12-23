//! Wire protocol of the root agent of Samsung Tizen TVs.
//!
//! The protocol, `SAMSUNG-TV-ROOT/1`, matches the root agent of `vetro`. The server greets the agent with a nonce.
//! Every frame carries an HMAC-SHA256 authenticator. The client accepts only an agent that proves a full root
//! identity. [`AgentIdentity`] holds that identity and [`CommandOutput`] holds the result of a command.

mod codec;
mod error;
mod frame;
mod message;

use std::time::Duration;

pub use codec::{
    base64_decode, base64_encode, hex_decode, hex_encode, hmac_sha256, sha256_hex,
    verify_hmac_sha256,
};
pub use error::{Error, Result};
pub(crate) use error::{auth_error, crypto_error, frame_error, response_error};
pub use frame::{encode_frame, verify_frame};
pub use message::{
    AgentIdentity, CommandOutput, parse_file_header, parse_identity, parse_result, parse_wrote,
    valid_pong,
};

/// The protocol version in the server greeting.
pub const PROTOCOL_VERSION: &str = "SAMSUNG-TV-ROOT/1";
/// The maximum size of one frame line.
pub const MAX_FRAME_BYTES: usize = 8 * 1024 * 1024;
/// The maximum size of a command.
pub const MAX_COMMAND_BYTES: usize = 65_536;
/// The maximum size of one output stream of a command.
pub const MAX_OUTPUT_BYTES: usize = 8 * 1024 * 1024;
/// The maximum size of a file transfer.
pub const MAX_FILE_BYTES: usize = 4 * 1024 * 1024;
/// The maximum size of a file path.
pub const MAX_FILE_PATH_BYTES: usize = 4096;
/// The time that the agent has to authenticate.
pub const AUTH_TIMEOUT: Duration = Duration::from_secs(10);
/// The grace period after a command timeout before a late answer is unexpected.
pub const GRACE: Duration = Duration::from_secs(5);
/// The time during which a late answer can clear a timed out command.
pub const LATE_MAX: Duration = Duration::from_secs(30);
/// The minimum command timeout.
pub const MIN_COMMAND_TIMEOUT_MS: u64 = 100;
/// The maximum command timeout.
pub const MAX_COMMAND_TIMEOUT_MS: u64 = 120_000;
