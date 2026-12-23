//! Bounded child output capture and process group control for the Samsung Tizen root helpers.
//!
//! [`Capture`] reads one pipe on a thread and keeps up to the byte limit that the caller gives. [`drain`] waits for
//! a set of captures with one shared deadline, so two pipes never add their timeouts.

use std::io::{self, Read};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

/// The default time that the root helpers wait for child output after the child ends.
pub const CAPTURE_DRAIN_TIMEOUT: Duration = Duration::from_secs(2);

/// The captured bytes of a stream and whether the stream had more data.
#[derive(Clone, Debug, Default)]
pub struct Captured {
    /// The first bytes of the stream, up to the capture limit.
    pub data: Vec<u8>,
    /// True when bytes after the capture limit were dropped.
    pub truncated: bool,
}

impl Captured {
    /// Appends `chunk` up to `limit` bytes in total and sets [`Captured::truncated`] on overflow.
    pub fn append(&mut self, chunk: &[u8], limit: usize) {
        let remaining = limit.saturating_sub(self.data.len());
        let take = chunk.len().min(remaining);
        self.data.extend_from_slice(&chunk[..take]);
        if take < chunk.len() {
            self.truncated = true;
        }
    }
}

/// One pipe reader thread and its bounded output.
pub struct Capture {
    state: Arc<Mutex<Captured>>,
    done: mpsc::Receiver<()>,
}

impl Capture {
    /// Starts reading `stream` on a thread and keeps at most `limit` bytes.
    pub fn start(mut stream: impl Read + Send + 'static, limit: usize) -> Capture {
        let state = Arc::new(Mutex::new(Captured::default()));
        let shared = Arc::clone(&state);
        let (sender, done) = mpsc::channel();
        thread::spawn(move || {
            let mut chunk = [0u8; 8192];
            loop {
                let count = match stream.read(&mut chunk) {
                    Ok(0) => break,
                    Ok(count) => count,
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                    Err(_) => break,
                };
                let mut captured = shared.lock().unwrap_or_else(|error| error.into_inner());
                captured.append(&chunk[..count], limit);
            }
            let _ = sender.send(());
        });
        Capture { state, done }
    }

    /// Gives a copy of the captured bytes and the truncation flag.
    pub fn snapshot(&self) -> Captured {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone()
    }

    /// Waits until the reader thread ends or `deadline` passes and returns whether the thread ended.
    pub fn wait_until(&self, deadline: Instant) -> bool {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            match self.done.try_recv() {
                Ok(()) | Err(mpsc::TryRecvError::Disconnected) => true,
                Err(mpsc::TryRecvError::Empty) => false,
            }
        } else {
            match self.done.recv_timeout(remaining) {
                Ok(()) | Err(mpsc::RecvTimeoutError::Disconnected) => true,
                Err(mpsc::RecvTimeoutError::Timeout) => false,
            }
        }
    }
}

/// Waits for all `captures` with one deadline of `timeout` and returns whether all readers ended.
pub fn drain(captures: &[&Capture], timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    let mut drained = true;
    for capture in captures {
        drained &= capture.wait_until(deadline);
    }
    drained
}

// A child can leave the process group with setsid, so a group kill is no containment boundary. The commands come
// from the host tools of the project, so the group is enough to stop a command after its timeout.
/// Sends `SIGKILL` to the process group that `process_id` leads.
pub fn kill_group(process_id: u32) {
    // SAFETY: the process group id is the pid of a child that the caller started as a group leader.
    let _ = unsafe { libc::kill(-(process_id as libc::pid_t), libc::SIGKILL) };
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn capture_truncates_at_the_limit_and_marks_it() {
        let data = vec![b'a'; 100];
        let capture = Capture::start(Cursor::new(data), 32);
        assert!(drain(&[&capture], Duration::from_secs(60)));
        let captured = capture.snapshot();
        assert_eq!(captured.data, vec![b'a'; 32]);
        assert!(captured.truncated);

        let capture = Capture::start(Cursor::new(b"short".to_vec()), 32);
        assert!(drain(&[&capture], Duration::from_secs(60)));
        let captured = capture.snapshot();
        assert_eq!(captured.data, b"short");
        assert!(!captured.truncated);
    }

    #[test]
    fn drain_uses_one_deadline_for_all_captures() {
        struct Never;
        impl Read for Never {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                thread::sleep(Duration::from_secs(30));
                Ok(0)
            }
        }
        let first = Capture::start(Never, 32);
        let second = Capture::start(Never, 32);
        let started = Instant::now();
        assert!(!drain(&[&first, &second], Duration::from_millis(50)));
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "drain took {:?}",
            started.elapsed()
        );
    }
}
