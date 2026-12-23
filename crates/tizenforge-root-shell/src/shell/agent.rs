use crate::shell::crypto::random_bytes;
use crate::shell::{Result, agent_error, io_error};
use std::io::{ErrorKind, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::time::{Duration, Instant};
use tizenforge_root_core::agent::{
    AUTH_TIMEOUT, CommandOutput, GRACE, LATE_MAX, MAX_COMMAND_BYTES, MAX_COMMAND_TIMEOUT_MS,
    MAX_FRAME_BYTES, MIN_COMMAND_TIMEOUT_MS, PROTOCOL_VERSION, base64_encode, encode_frame,
    hex_encode, parse_identity, parse_result, verify_frame,
};

struct LineReader {
    stream: TcpStream,
    buffer: Vec<u8>,
}

impl LineReader {
    fn new(stream: TcpStream) -> LineReader {
        LineReader {
            stream,
            buffer: Vec::new(),
        }
    }

    fn read_line(&mut self, max: usize, timeout: Duration) -> std::io::Result<Vec<u8>> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(index) = self.buffer.iter().position(|&byte| byte == b'\n') {
                let mut line: Vec<u8> = self.buffer.drain(..=index).collect();
                line.pop();
                if line.last() == Some(&b'\r') {
                    line.pop();
                }
                if line.len() > max {
                    return Err(std::io::Error::new(
                        ErrorKind::InvalidData,
                        "frame too large",
                    ));
                }
                return Ok(line);
            }
            if self.buffer.len() > max {
                return Err(std::io::Error::new(
                    ErrorKind::InvalidData,
                    "frame too large",
                ));
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(std::io::Error::new(ErrorKind::TimedOut, "timed out"));
            }
            self.stream.set_read_timeout(Some(remaining))?;
            let mut chunk = [0u8; 8192];
            match self.stream.read(&mut chunk) {
                Ok(0) => {
                    return Err(std::io::Error::new(
                        ErrorKind::UnexpectedEof,
                        "root agent disconnected",
                    ));
                }
                Ok(count) => self.buffer.extend_from_slice(&chunk[..count]),
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                Err(error)
                    if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) =>
                {
                    if Instant::now() >= deadline {
                        return Err(std::io::Error::new(ErrorKind::TimedOut, "timed out"));
                    }
                }
                Err(error) => return Err(error),
            }
        }
    }
}

/// An EXEC command that timed out, so its RESULT may still arrive.
struct LateCommand {
    sequence: u64,
    deadline: Instant,
}

/// The authenticated loopback connection to the root agent on the TV.
pub(crate) struct RootConnection {
    reader: LineReader,
    writer: TcpStream,
    secret: [u8; 32],
    nonce: [u8; 32],
    sequence: u64,
    late: Option<LateCommand>,
    dead: bool,
}

impl RootConnection {
    fn require_alive(&self) -> Result<()> {
        if self.dead {
            Err(agent_error("root agent disconnected"))
        } else {
            Ok(())
        }
    }

    /// Closes the socket without waiting for the agent. The agent exits when the connection closes.
    pub(crate) fn close(&mut self) {
        self.mark_dead();
    }

    fn mark_dead(&mut self) {
        if !self.dead {
            self.dead = true;
            let _ = self.writer.shutdown(Shutdown::Both);
        }
        self.late = None;
    }

    fn write_payload(&mut self, payload: &str) -> Result<()> {
        let line = encode_frame(payload, &self.secret, &self.nonce)?;
        if let Err(error) = self
            .writer
            .write_all(&line)
            .and_then(|()| self.writer.flush())
        {
            self.mark_dead();
            return Err(io_error(error));
        }
        Ok(())
    }

    fn verify_line(&self, line: &[u8]) -> Result<String> {
        Ok(verify_frame(line, &self.secret, &self.nonce)?)
    }

    /// Reads one verified frame before `deadline`. `Ok(None)` means the wait timed out.
    fn read_frame(&mut self, deadline: Instant) -> Result<Option<String>> {
        self.require_alive()?;
        let now = Instant::now();
        if now >= deadline {
            return Ok(None);
        }
        match self.reader.read_line(MAX_FRAME_BYTES, deadline - now) {
            Ok(line) => match self.verify_line(&line) {
                Ok(payload) => Ok(Some(payload)),
                Err(error) => {
                    self.mark_dead();
                    Err(error)
                }
            },
            Err(error) if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                Ok(None)
            }
            Err(error) => {
                self.mark_dead();
                if error.kind() == ErrorKind::UnexpectedEof {
                    Err(agent_error("root agent disconnected"))
                } else {
                    Err(agent_error(format!("root agent disconnected: {error}")))
                }
            }
        }
    }

    fn next_sequence(&mut self) -> Result<u64> {
        self.sequence = self
            .sequence
            .checked_add(1)
            .ok_or_else(|| agent_error("root agent sequence overflow"))?;
        Ok(self.sequence)
    }

    fn parse_late(&mut self, payload: &str, sequence: u64) -> Result<()> {
        if parse_result(payload, sequence).is_ok() {
            self.late = None;
            Ok(())
        } else {
            self.mark_dead();
            Err(agent_error("invalid root agent result"))
        }
    }

    /// Waits for the RESULT of a timed out command before sending another command.
    fn wait_for_late(&mut self, queue_deadline: Instant) -> Result<()> {
        while let Some((sequence, late_deadline)) = self
            .late
            .as_ref()
            .map(|late| (late.sequence, late.deadline))
        {
            let deadline = late_deadline.min(queue_deadline);
            if Instant::now() >= late_deadline {
                self.mark_dead();
                return Err(agent_error(
                    "root agent disconnected: no answer after a timed out command",
                ));
            }
            if Instant::now() >= deadline {
                return Err(agent_error(
                    "root agent busy: an earlier command has not answered yet",
                ));
            }
            match self.read_frame(deadline)? {
                Some(payload) => self.parse_late(&payload, sequence)?,
                None => continue,
            }
        }
        Ok(())
    }

    /// Runs `command` as root with `timeout_ms`, which must be in the agent's range.
    pub(crate) fn execute(&mut self, command: &str, timeout_ms: u64) -> Result<CommandOutput> {
        self.require_alive()?;
        if command.trim().is_empty() || command.len() > MAX_COMMAND_BYTES {
            return Err(agent_error("root agent command is empty or oversized"));
        }
        if timeout_ms == 0 || timeout_ms > MAX_COMMAND_TIMEOUT_MS {
            return Err(agent_error("invalid command timeout"));
        }
        let timeout_ms = timeout_ms.max(MIN_COMMAND_TIMEOUT_MS);
        let queue_deadline = Instant::now() + Duration::from_millis(timeout_ms) + GRACE;
        self.wait_for_late(queue_deadline)?;

        let sequence = self.next_sequence()?;
        let payload = format!(
            "EXEC\t{sequence}\t{timeout_ms}\t{}",
            base64_encode(command.as_bytes())
        );
        self.write_payload(&payload)?;
        let deadline = Instant::now() + Duration::from_millis(timeout_ms) + GRACE;
        match self.read_frame(deadline)? {
            Some(payload) => match parse_result(&payload, sequence) {
                Ok(output) => Ok(output),
                Err(error) => {
                    self.mark_dead();
                    Err(error.into())
                }
            },
            None => {
                self.late = Some(LateCommand {
                    sequence,
                    deadline: Instant::now() + LATE_MAX,
                });
                Err(agent_error(
                    "root agent execute timeout; command outcome unknown",
                ))
            }
        }
    }

    /// Sends SHUTDOWN and waits for BYE.
    pub(crate) fn shutdown(&mut self) -> Result<()> {
        if self.dead {
            return Ok(());
        }
        let queue_deadline = Instant::now() + Duration::from_secs(5) + GRACE;
        if let Err(error) = self.wait_for_late(queue_deadline) {
            self.mark_dead();
            return Err(error);
        }
        let sequence = self.next_sequence()?;
        if let Err(error) = self.write_payload(&format!("SHUTDOWN\t{sequence}")) {
            self.mark_dead();
            return Err(error);
        }
        let deadline = Instant::now() + Duration::from_secs(5) + GRACE;
        let result = match self.read_frame(deadline) {
            Ok(Some(payload)) => {
                let fields: Vec<&str> = payload.split('\t').collect();
                if fields.len() == 2 && fields[0] == "BYE" && fields[1] == sequence.to_string() {
                    Ok(())
                } else {
                    Err(agent_error("root agent did not answer BYE"))
                }
            }
            Ok(None) => Err(agent_error("root agent shutdown timed out")),
            Err(error) => Err(error),
        };
        self.mark_dead();
        result
    }
}

/// Accepts the agent connection on `listener`, authenticates it and requires a full root identity.
pub(crate) fn accept_agent(
    listener: &TcpListener,
    secret: &[u8; 32],
    timeout: Duration,
) -> Result<RootConnection> {
    listener.set_nonblocking(true)?;
    let deadline = Instant::now() + timeout;
    let mut last_error: Option<String> = None;
    loop {
        let now = Instant::now();
        if now >= deadline {
            return Err(agent_error(match last_error {
                Some(error) => format!("root agent did not connect: {error}"),
                None => "root agent did not connect".to_string(),
            }));
        }
        match listener.accept() {
            Ok((stream, _)) => {
                let remaining = deadline
                    .saturating_duration_since(Instant::now())
                    .min(AUTH_TIMEOUT);
                match handshake(stream, secret, remaining) {
                    Ok(connection) => return Ok(connection),
                    Err(error) => last_error = Some(error.to_string()),
                }
            }
            Err(error) if error.kind() == ErrorKind::WouldBlock => {
                let remaining = deadline.saturating_duration_since(Instant::now());
                std::thread::sleep(remaining.min(Duration::from_millis(20)));
            }
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(error) => return Err(io_error(error)),
        }
    }
}

fn handshake(stream: TcpStream, secret: &[u8; 32], timeout: Duration) -> Result<RootConnection> {
    stream.set_nonblocking(false)?;
    stream.set_nodelay(true)?;
    stream.set_write_timeout(Some(timeout))?;
    stream.set_read_timeout(Some(timeout))?;
    let mut writer = stream.try_clone()?;
    let nonce = random_bytes::<32>()?;
    let greeting = format!("{PROTOCOL_VERSION}\t{}\n", hex_encode(&nonce));
    writer.write_all(greeting.as_bytes())?;
    writer.flush()?;
    let mut reader = LineReader::new(stream);
    let auth_deadline = Instant::now() + timeout;
    loop {
        let remaining = auth_deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(agent_error("root agent authentication timed out"));
        }
        let line = reader.read_line(MAX_FRAME_BYTES, remaining)?;
        if line.is_empty() {
            continue;
        }
        let payload = verify_frame(&line, secret, &nonce)?;
        // parse_identity enforces the root identity before any command runs.
        parse_identity(&payload)?;
        break;
    }
    writer.set_write_timeout(Some(Duration::from_secs(30)))?;
    writer.set_read_timeout(None)?;
    Ok(RootConnection {
        reader,
        writer,
        secret: *secret,
        nonce,
        sequence: 0,
        late: None,
        dead: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;
    use tizenforge_root_core::agent::hex_decode;

    fn write_frame(stream: &mut TcpStream, payload: &str, secret: &[u8; 32], nonce: &[u8; 32]) {
        let line = encode_frame(payload, secret, nonce).unwrap();
        stream.write_all(&line).unwrap();
        stream.flush().unwrap();
    }

    fn authenticate(stream: &mut TcpStream) -> [u8; 32] {
        let mut line = Vec::new();
        let mut byte = [0u8; 1];
        loop {
            stream.read_exact(&mut byte).unwrap();
            if byte[0] == b'\n' {
                break;
            }
            line.push(byte[0]);
        }
        let greeting = std::str::from_utf8(&line).unwrap();
        let nonce_text = greeting.split('\t').nth(1).unwrap();
        let nonce: [u8; 32] = hex_decode(nonce_text).unwrap().try_into().unwrap();
        write_frame(
            stream,
            "AUTH\t42\t0\t0\t0\t0\t3fffffffff\tVXNlcg==",
            &[3u8; 32],
            &nonce,
        );
        nonce
    }

    fn read_frame_for_test(stream: &mut TcpStream) -> String {
        let mut line = Vec::new();
        let mut byte = [0u8; 1];
        loop {
            stream.read_exact(&mut byte).unwrap();
            if byte[0] == b'\n' {
                break;
            }
            line.push(byte[0]);
        }
        String::from_utf8(line).unwrap()
    }

    #[test]
    fn a_mock_agent_authenticates_executes_and_stops() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let secret = [3u8; 32];
        let agent = thread::spawn(move || {
            let mut stream = TcpStream::connect(address).unwrap();
            let nonce = authenticate(&mut stream);
            let line = read_frame_for_test(&mut stream);
            let payload =
                verify_frame(line.trim_end_matches('\n').as_bytes(), &secret, &nonce).unwrap();
            let fields: Vec<&str> = payload.split('\t').collect();
            assert_eq!(fields[0], "EXEC");
            let sequence = fields[1];
            write_frame(
                &mut stream,
                &format!("RESULT\t{sequence}\t7\t0\tb2s=\tZXJy"),
                &secret,
                &nonce,
            );

            let line = read_frame_for_test(&mut stream);
            let payload =
                verify_frame(line.trim_end_matches('\n').as_bytes(), &secret, &nonce).unwrap();
            let fields: Vec<&str> = payload.split('\t').collect();
            assert_eq!(fields[0], "SHUTDOWN");
            assert_eq!(fields[1], "2");
            write_frame(&mut stream, &format!("BYE\t{}", fields[1]), &secret, &nonce);
        });
        let mut connection = accept_agent(&listener, &secret, Duration::from_secs(60)).unwrap();
        let output = connection.execute("id", 1000).unwrap();
        assert_eq!(output.exit_code, 7);
        assert_eq!(output.stdout, b"ok");
        assert_eq!(output.stderr, b"err");
        connection.shutdown().unwrap();
        agent.join().unwrap();
    }
}
