//! File transfer and file queries over the appcmd owner shell.

use crate::encode::{base36, chunk_decoded_len, encoded_chunks, md5_hex};
use crate::{
    PUSH_CHUNK_CHARS, PUSH_PAUSE_EVERY, Tizen3, first_u64, scaled_delay, shell_quote, sleep,
};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const PUSH_ATTEMPTS: usize = 4;
const STAT_ATTEMPTS: usize = 5;
const PULL_CHUNK: usize = 4096;
const PULL_TIMEOUT: Duration = Duration::from_secs(60);

/// The result of an upload that skips an unchanged file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PushOutcome {
    /// The remote file already has the same MD5 digest.
    Unchanged,
    /// The file was uploaded with this many bytes.
    Written(u64),
}

/// Metadata of a remote file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RemoteStat {
    /// The file size in bytes.
    pub size: u64,
    /// The file mode bits, when the remote `stat` command gave them.
    pub mode: Option<u32>,
}

impl Tizen3 {
    /// Uploads `data` to `remote` and gives the byte count.
    ///
    /// The data goes in base64 chunks of [`PUSH_CHUNK_CHARS`] characters into a
    /// unique `/tmp/.push...` folder. Each chunk is verified by size, then the
    /// chunks are joined with `cat` and the final size is verified. An optional
    /// `mode` is applied with `chmod`.
    pub fn push(&self, data: &[u8], remote: &str, mode: Option<u32>) -> Result<u64, String> {
        if data.is_empty() {
            let result = self.shell(&format!("printf '' > {}", shell_quote(remote)))?;
            if !result.success() {
                return Err(format!("cannot create {remote}: {}", result.output.trim()));
            }
            if let Some(mode) = mode {
                self.chmod(remote, mode)?;
            }
            return Ok(0);
        }
        let chunks = encoded_chunks(data, PUSH_CHUNK_CHARS);
        let dir = self.push_dir();
        let created = self.shell(&format!("mkdir -p {}", shell_quote(&dir)))?;
        if !created.success() {
            return Err(format!("cannot create {dir}: {}", created.output.trim()));
        }
        for (index, part) in chunks.iter().enumerate() {
            let name = format!("{dir}/p{index:05}");
            let want = chunk_decoded_len(part) as u64;
            let mut uploaded = false;
            let mut last_error = String::new();
            for attempt in 0..PUSH_ATTEMPTS {
                if attempt > 0 {
                    sleep(scaled_delay(self.config.retry_delay, attempt));
                }
                let command = format!(
                    "printf '%s' {} | base64 -d > {}",
                    shell_quote(part),
                    shell_quote(&name)
                );
                let result = self.shell(&command)?;
                if !result.success() {
                    last_error = result.output.trim().to_string();
                    continue;
                }
                if self.stat_size_once(&name)? == Some(want) {
                    uploaded = true;
                    break;
                }
                last_error = format!("size mismatch for {name}");
            }
            if !uploaded {
                return Err(format!("push chunk failed at {name}: {last_error}"));
            }
            if index % PUSH_PAUSE_EVERY == PUSH_PAUSE_EVERY - 1 {
                sleep(self.config.chunk_pause);
            }
        }
        let mut joined = false;
        let mut last_error = String::new();
        for attempt in 0..PUSH_ATTEMPTS {
            if attempt > 0 {
                sleep(scaled_delay(self.config.retry_delay, attempt));
            }
            let command = format!(
                "cat {}/p* > {}; rc=$?; [ $rc -eq 0 ] && rm -rf {}; [ $rc -eq 0 ]",
                shell_quote(&dir),
                shell_quote(remote),
                shell_quote(&dir),
            );
            let result = self.shell(&command)?;
            if result.success() {
                joined = true;
                break;
            }
            last_error = result.output.trim().to_string();
        }
        if !joined {
            return Err(format!("cannot write {remote}: {last_error}"));
        }
        match self.stat_size_retry(remote) {
            Some(size) if size == data.len() as u64 => {}
            other => {
                return Err(format!(
                    "push size mismatch {remote}: {other:?} != {}",
                    data.len()
                ));
            }
        }
        if let Some(mode) = mode {
            self.chmod(remote, mode)?;
        }
        Ok(data.len() as u64)
    }

    /// Uploads `data` only when the remote MD5 differs.
    pub fn push_if_changed(
        &self,
        data: &[u8],
        remote: &str,
        mode: Option<u32>,
    ) -> Result<PushOutcome, String> {
        let expected = md5_hex(data);
        let result = self.shell(&format!(
            "md5sum {} 2>/dev/null || true",
            shell_quote(remote)
        ))?;
        if let Some(found) = first_hex32(&result.output)
            && found.eq_ignore_ascii_case(&expected)
        {
            return Ok(PushOutcome::Unchanged);
        }
        self.push(data, remote, mode).map(PushOutcome::Written)
    }

    /// Reads `remote` in `dd` chunks and decodes the base64 output.
    pub fn pull(&self, remote: &str, chunk: Option<usize>) -> Result<Vec<u8>, String> {
        let chunk = chunk.unwrap_or(PULL_CHUNK);
        if chunk == 0 {
            return Err("pull chunk size must be positive".to_string());
        }
        let size = self
            .stat_size_retry(remote)
            .ok_or_else(|| format!("cannot stat {remote}"))?;
        let capacity = usize::try_from(size).unwrap_or(0);
        let mut data = Vec::with_capacity(capacity);
        let mut skip = 0u64;
        while skip * (chunk as u64) < size {
            let command = format!(
                "dd if={} bs={chunk} skip={skip} count=1 2>/dev/null | base64",
                shell_quote(remote)
            );
            let result = self.shell_timeout(&command, PULL_TIMEOUT)?;
            if !result.success() && result.output.trim().is_empty() {
                return Err(format!("cannot read {remote} at chunk {skip}"));
            }
            let part = crate::base64_decode(&result.output).map_err(|error| {
                format!("invalid base64 from {remote} at chunk {skip}: {error}")
            })?;
            data.extend_from_slice(&part);
            skip += 1;
        }
        if data.len() as u64 != size {
            return Err(format!("pull size mismatch: {} != {size}", data.len()));
        }
        Ok(data)
    }

    /// Pulls `remote` and writes it to `local`.
    pub fn pull_to_file(
        &self,
        remote: &str,
        local: &Path,
        chunk: Option<usize>,
    ) -> Result<u64, String> {
        let data = self.pull(remote, chunk)?;
        std::fs::write(local, &data)
            .map_err(|error| format!("cannot write {}: {error}", local.display()))?;
        Ok(data.len() as u64)
    }

    /// Tests whether `remote` exists.
    pub fn exists(&self, remote: &str) -> Result<bool, String> {
        let result = self.shell(&format!(
            "[ -e {} ] && echo yes || echo no",
            shell_quote(remote)
        ))?;
        Ok(result.output.trim() == "yes")
    }

    /// Reads the size and mode of `remote`.
    pub fn stat(&self, remote: &str) -> Result<Option<RemoteStat>, String> {
        let result = self.shell(&format!(
            "stat -c '%s %a' {} 2>/dev/null || true",
            shell_quote(remote)
        ))?;
        let Some(line) = result
            .output
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
        else {
            return Ok(None);
        };
        let mut words = line.split_whitespace();
        let Some(size) = words.next().and_then(|word| word.parse::<u64>().ok()) else {
            return Ok(None);
        };
        let mode = words
            .next()
            .and_then(|word| u32::from_str_radix(word, 8).ok());
        Ok(Some(RemoteStat { size, mode }))
    }

    /// Lists the names in `remote_dir`. A missing folder gives an empty list.
    pub fn list(&self, remote_dir: &str) -> Result<Vec<String>, String> {
        let result = self.shell(&format!(
            "ls -1 {} 2>/dev/null || true",
            shell_quote(remote_dir)
        ))?;
        let mut names = Vec::new();
        for line in result.output.lines() {
            let name = line.trim_end_matches('\r').trim();
            if !name.is_empty() {
                names.push(name.to_string());
            }
        }
        Ok(names)
    }

    pub(crate) fn chmod(&self, remote: &str, mode: u32) -> Result<(), String> {
        let result = self.shell(&format!("chmod {:o} {}", mode, shell_quote(remote)))?;
        if result.success() {
            Ok(())
        } else {
            Err(format!("cannot chmod {remote}: {}", result.output.trim()))
        }
    }

    pub(crate) fn stat_size_retry(&self, remote: &str) -> Option<u64> {
        for attempt in 0..STAT_ATTEMPTS {
            if attempt > 0 {
                sleep(self.config.retry_delay);
            }
            if let Ok(Some(size)) = self.stat_size_once(remote) {
                return Some(size);
            }
        }
        None
    }

    pub(crate) fn stat_size_once(&self, remote: &str) -> Result<Option<u64>, String> {
        let result = self.shell(&format!(
            "stat -c %s {} 2>/dev/null || true",
            shell_quote(remote)
        ))?;
        if !result.success() && result.output.trim().is_empty() {
            return Ok(None);
        }
        Ok(first_u64(&result.output))
    }

    fn push_dir(&self) -> String {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let millis = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_millis())
            .unwrap_or(0);
        let counter = COUNTER.fetch_add(1, Ordering::Relaxed);
        format!(
            "/tmp/.push{}{}{}",
            std::process::id(),
            base36(millis),
            base36(counter as u128)
        )
    }
}

pub(crate) fn first_hex32(text: &str) -> Option<&str> {
    let bytes = text.as_bytes();
    if bytes.len() < 32 {
        return None;
    }
    for start in 0..=bytes.len() - 32 {
        if bytes[start..start + 32].iter().all(u8::is_ascii_hexdigit) {
            return text.get(start..start + 32);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_md5_digest_of_an_output_is_found() {
        let line = "900150983cd24fb0d6963f7d28e17f72  /tmp/file\n";
        assert_eq!(first_hex32(line), Some("900150983cd24fb0d6963f7d28e17f72"));
        assert_eq!(first_hex32("no digest here"), None);
        assert_eq!(first_hex32("short 1234"), None);
    }
}
