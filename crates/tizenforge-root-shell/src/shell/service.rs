//! Client of the persistent TizenForge root service on the TV.

use crate::shell::{Error, Result};
use std::time::Duration;
use tizenforge_root_client::Client;
use tizenforge_root_core::agent::CommandOutput;
use tizenforge_root_core::service::PingReply;

fn client_error(error: tizenforge_root_client::Error) -> Error {
    Error::Agent(error.to_string())
}

/// The service identity from a `PING`.
pub fn ping(timeout: Duration) -> Result<PingReply> {
    Client::new().ping(timeout).map_err(client_error)
}

/// Runs `command` with `timeout` through the root service.
pub fn execute(command: &str, timeout: Duration) -> Result<CommandOutput> {
    Client::new()
        .execute(command, timeout)
        .map(|output| CommandOutput {
            exit_code: output.exit_code,
            timed_out: output.timed_out,
            stdout: output.stdout,
            stderr: output.stderr,
        })
        .map_err(client_error)
}

/// A quick check whether the service answers.
pub fn available() -> bool {
    Client::new().available()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_service_fails_instead_of_blocking() {
        let client = Client::with_path("/nonexistent/tizenforge-root.sock");
        let error = client.ping(Duration::from_millis(100)).unwrap_err();
        assert!(error.to_string().contains("cannot connect"));
    }
}
