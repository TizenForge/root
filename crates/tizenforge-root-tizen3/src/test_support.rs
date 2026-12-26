//! A fake shell transport with an in-memory remote file system.

use crate::{
    Config, JOB_CMD_PATH, JOB_NEW_PATH, ROOT_SERVICE_SOCKET, ROOT_SERVICE_STATUS, Transport,
};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::time::Duration;

pub(crate) const FAKE_ROOTD_PID: u32 = 4242;

#[derive(Default)]
pub(crate) struct FakeState {
    pub files: BTreeMap<String, Vec<u8>>,
    pub calls: Vec<String>,
    pub root_owned: BTreeSet<String>,
    pub links: BTreeMap<String, String>,
    pub sockets: BTreeSet<String>,
    pub rootd_running: bool,
    pub unit_active: bool,
    pub tfr1_ready: bool,
    pub root_out: String,
    pub job_scripts: Vec<String>,
}

impl FakeState {
    fn execute(&mut self, command: &str) -> (String, i32) {
        let text = command.trim();
        if text.starts_with("id; printf \"smack: \"") {
            return (
                "uid=5001(owner) gid=500(users) groups=500(users)\nsmack: System \nuptime: 1234\n"
                    .to_string(),
                0,
            );
        }
        if text == "id" {
            return (
                "uid=5001(owner) gid=500(users) groups=500(users)\n".to_string(),
                0,
            );
        }
        if text.starts_with("stat -c %s /tmp/root.out") {
            return (self.root_out.len().to_string(), 0);
        }
        if text.starts_with("tail -c +") && text.contains("/tmp/root.out") {
            let rest = text.strip_prefix("tail -c +").unwrap_or("1");
            let digits: String = rest.chars().take_while(|ch| ch.is_ascii_digit()).collect();
            let start = digits.parse::<usize>().unwrap_or(1).saturating_sub(1);
            let output = if start >= self.root_out.len() {
                String::new()
            } else {
                self.root_out[start..].to_string()
            };
            return (output, 0);
        }
        if text.starts_with("systemctl --user daemon-reload") {
            return (String::new(), 0);
        }
        if text.starts_with("systemctl --user is-active") {
            let active = self.unit_active;
            return (
                format!("{}\n", if active { "active" } else { "inactive" }),
                if active { 0 } else { 3 },
            );
        }
        if text.starts_with("systemctl --user start rootinject.service") {
            self.unit_active = true;
            self.rootd_running = true;
            self.files.insert(
                "/tmp/rootd.pid".to_string(),
                format!("{FAKE_ROOTD_PID}\n").into_bytes(),
            );
            return (String::new(), 0);
        }
        if text.starts_with("systemctl --user stop rootinject.service")
            || text.starts_with("systemctl --user disable --now rootinject.service")
        {
            self.unit_active = false;
            return (String::new(), 0);
        }
        if text.starts_with("mkdir -p ") {
            return (String::new(), 0);
        }
        if text.contains("/proc/[0-9]*/fd/0") {
            return (String::new(), 0);
        }
        if text.starts_with("printf '' > ") {
            let dest = unquote(text.strip_prefix("printf '' > ").unwrap_or(""));
            self.files.insert(dest, Vec::new());
            return (String::new(), 0);
        }
        if let Some(rest) = text.strip_prefix("printf '%s' '")
            && let Some((b64, after)) = rest.split_once("' | base64 -d > ")
        {
            let dest = unquote(after);
            match crate::base64_decode(b64) {
                Ok(data) => {
                    self.files.insert(dest, data);
                    return (String::new(), 0);
                }
                Err(error) => return (format!("bad base64: {error}"), 1),
            }
        }
        if text.starts_with("stat -c '%s %a' ") {
            let path = path_argument(text, "stat -c '%s %a' ");
            if let Some(data) = self.files.get(&path) {
                return (format!("{} 755\n", data.len()), 0);
            }
            return (String::new(), 0);
        }
        if let Some(rest) = text.strip_prefix("stat -c %s ") {
            let raw_path = rest.split(" 2>/dev/null").next().unwrap_or(rest);
            let path = unquote(raw_path);
            let output = self
                .files
                .get(&path)
                .map(|data| format!("{}\n", data.len()))
                .unwrap_or_default();
            return (output, 0);
        }
        if let Some(rest) = text.strip_prefix("md5sum ") {
            let raw_path = rest.split(" 2>/dev/null").next().unwrap_or(rest);
            let path = unquote(raw_path);
            if let Some(data) = self.files.get(&path) {
                return (format!("{}  {path}\n", crate::encode::md5_hex(data)), 0);
            }
            return (String::new(), 0);
        }
        if text.starts_with("cat ") && text.contains("/p* > ") {
            return self.concatenate_chunks(text);
        }
        if text.starts_with("cat ") && text.contains(" 2>/dev/null || true") {
            let raw_path = text
                .strip_prefix("cat ")
                .unwrap_or("")
                .split(" 2>/dev/null")
                .next()
                .unwrap_or("");
            let path = unquote(raw_path);
            let output = self
                .files
                .get(&path)
                .map(|data| String::from_utf8_lossy(data).into_owned())
                .unwrap_or_default();
            return (output, 0);
        }
        if let Some((left, right)) = text.split_once(" && ")
            && left.starts_with("chmod ")
            && right.starts_with("mv -f ")
        {
            let left_words = split_shell_words(left);
            let right_words = split_shell_words(right);
            if left_words.len() == 3 && right_words.len() == 4 {
                let new_path = &right_words[2];
                let dest = &right_words[3];
                if self.root_owned.contains(dest) {
                    return ("Permission denied\n".to_string(), 1);
                }
                if let Some(data) = self.files.remove(new_path) {
                    self.files.insert(dest.clone(), data);
                    return (String::new(), 0);
                }
                return (format!("No such file: {new_path}\n"), 1);
            }
        }
        if text.starts_with("chmod ") {
            let words = split_shell_words(text);
            if words.len() == 3 && self.root_owned.contains(&words[2]) {
                return ("Operation not permitted\n".to_string(), 1);
            }
            return (String::new(), 0);
        }
        if let Some(rest) = text.strip_prefix("mv -f ") {
            let words = split_shell_words(&format!("mv -f {rest}"));
            if words.len() == 4 {
                let source = &words[2];
                let dest = &words[3];
                if source == JOB_NEW_PATH && dest == JOB_CMD_PATH {
                    return self.publish_job();
                }
                if self.root_owned.contains(dest) {
                    return ("Operation not permitted\n".to_string(), 1);
                }
                if let Some(data) = self.files.remove(source) {
                    self.files.insert(dest.clone(), data);
                    return (String::new(), 0);
                }
                return (format!("mv: cannot stat {source}\n"), 1);
            }
        }
        if text.starts_with("ln -sf ") {
            let words = split_shell_words(text);
            if words.len() == 4 {
                self.links.insert(words[3].clone(), words[2].clone());
            }
            return (String::new(), 0);
        }
        if text.starts_with("ls -1 ") {
            let raw_dir = text
                .strip_prefix("ls -1 ")
                .unwrap_or("")
                .split(" 2>/dev/null")
                .next()
                .unwrap_or("");
            let dir = unquote(raw_dir);
            let prefix = format!("{dir}/");
            let mut names: Vec<String> = self
                .files
                .keys()
                .filter_map(|key| key.strip_prefix(&prefix))
                .filter(|rest| !rest.contains('/'))
                .map(str::to_string)
                .collect();
            names.sort();
            let output = if names.is_empty() {
                String::new()
            } else {
                format!("{}\n", names.join("\n"))
            };
            return (output, 0);
        }
        if text.starts_with("tail -3 ") {
            return (String::new(), 0);
        }
        if text.contains("/tmp/rootd.pid") && text.contains("cat /tmp/rootd.pid") {
            let output = if self.rootd_running {
                format!("{FAKE_ROOTD_PID}\n")
            } else {
                String::new()
            };
            return (output, 0);
        }
        if text.contains("/rootinject.pid") && text.contains("&& echo") {
            return (String::new(), 0);
        }
        if text.contains("chsmack -a User") && text.contains("rootd.beat") {
            if let Some(pos) = text.find("echo 0 > ") {
                let rest = &text[pos + "echo 0 > ".len()..];
                let end = rest.find(';').unwrap_or(rest.len());
                let path = unquote(&rest[..end]);
                self.files.entry(path).or_insert_with(|| b"0\n".to_vec());
            }
            return (String::new(), 0);
        }
        if text.starts_with("if [ -S ") {
            return self.read_service_status(text);
        }
        if text.starts_with("[ -e ") {
            let path = text
                .strip_prefix("[ -e ")
                .and_then(|rest| rest.split(" ]").next())
                .map(unquote)
                .unwrap_or_default();
            return (
                if self.files.contains_key(&path) {
                    "yes\n".to_string()
                } else {
                    "no\n".to_string()
                },
                0,
            );
        }
        if let Some(rest) = text.strip_prefix("dd if=") {
            return self.read_dd(rest);
        }
        if text.starts_with("umount ") {
            self.apply_rm(text);
            return (String::new(), 0);
        }
        if text.starts_with("rm -f ") {
            self.apply_rm(text);
            return (String::new(), 0);
        }
        (format!("unhandled command: {text}\n"), 1)
    }

    fn concatenate_chunks(&mut self, text: &str) -> (String, i32) {
        let rest = text.strip_prefix("cat ").unwrap_or(text);
        let Some((source, after)) = rest.split_once(" > ") else {
            return ("bad cat command\n".to_string(), 1);
        };
        let source = source.trim();
        let Some(dir_part) = source.strip_suffix("/p*") else {
            return ("bad cat glob\n".to_string(), 1);
        };
        let dir = unquote(dir_part);
        let dest = unquote(after.split(';').next().unwrap_or(after).trim());
        let prefix = format!("{dir}/p");
        let mut keys: Vec<String> = self
            .files
            .keys()
            .filter(|key| key.starts_with(&prefix))
            .cloned()
            .collect();
        keys.sort();
        let mut data = Vec::new();
        for key in keys {
            if let Some(part) = self.files.remove(&key) {
                data.extend_from_slice(&part);
            }
        }
        self.files.insert(dest, data);
        (String::new(), 0)
    }

    fn read_dd(&self, rest: &str) -> (String, i32) {
        let Some((source, after)) = rest.split_once(" bs=") else {
            return ("bad dd command\n".to_string(), 1);
        };
        let path = unquote(source);
        let number = |prefix: &str| -> usize {
            after
                .strip_prefix(prefix)
                .and_then(|value| value.split_whitespace().next())
                .and_then(|value| value.parse().ok())
                .unwrap_or(0)
        };
        let bs = number("").max(1);
        let skip = after
            .split_once(" skip=")
            .and_then(|(_, value)| value.split_whitespace().next())
            .and_then(|value| value.parse::<usize>().ok())
            .unwrap_or(0);
        let Some(data) = self.files.get(&path) else {
            return (String::new(), 1);
        };
        let start = skip.saturating_mul(bs);
        if start >= data.len() {
            return (String::new(), 0);
        }
        let end = (start + bs).min(data.len());
        (format!("{}\n", crate::base64_encode(&data[start..end])), 0)
    }

    fn read_service_status(&self, text: &str) -> (String, i32) {
        let socket = text
            .strip_prefix("if [ -S ")
            .and_then(|rest| rest.split(" ];").next())
            .map(unquote)
            .unwrap_or_default();
        let socket_present = self.sockets.contains(&socket);
        let status = self
            .files
            .get(ROOT_SERVICE_STATUS)
            .map(|data| String::from_utf8_lossy(data).into_owned())
            .unwrap_or_default();
        (
            format!(
                "socket={}\n{status}",
                if socket_present { "yes" } else { "no" }
            ),
            0,
        )
    }

    fn publish_job(&mut self) -> (String, i32) {
        let Some(data) = self.files.remove(JOB_NEW_PATH) else {
            return ("cannot publish job\n".to_string(), 1);
        };
        let script = String::from_utf8_lossy(&data).into_owned();
        self.job_scripts.push(script.clone());
        let nonce = extract_nonce(&script).unwrap_or_else(|| "unknown".to_string());
        let marker = format!("__done_{nonce}__");
        let (stdout, code) = if script.contains("echo swapped") {
            self.execute_swap(&script);
            ("swapped\n".to_string(), 0)
        } else if script.contains("echo tidied") {
            self.rootd_running = false;
            self.unit_active = false;
            ("tidied\n".to_string(), 0)
        } else if script.contains("echo killed") {
            self.rootd_running = false;
            self.files.remove("/tmp/rootd.pid");
            ("killed\n".to_string(), 0)
        } else if script.contains("echo ready") {
            if self.tfr1_ready {
                self.sockets.insert(ROOT_SERVICE_SOCKET.to_string());
                self.files.insert(
                    ROOT_SERVICE_STATUS.to_string(),
                    b"version 1\nuid 0\npid 5151\nstarted 100\nheartbeat 105\n".to_vec(),
                );
                ("ready\n".to_string(), 0)
            } else {
                ("timeout\n".to_string(), 1)
            }
        } else if script.contains("echo socket=yes") {
            self.read_service_status(&script)
        } else {
            (String::new(), 0)
        };
        self.root_out
            .push_str(&format!("{stdout}{marker}\n__rc={code}\n"));
        (String::new(), 0)
    }

    fn execute_swap(&mut self, script: &str) {
        for line in script.lines() {
            let line = line.trim();
            let Some(rest) = line.strip_prefix("mv -f ") else {
                continue;
            };
            let words = split_shell_words(&format!("mv -f {rest}"));
            if words.len() == 4 {
                let source = &words[2];
                let dest = &words[3];
                self.root_owned.remove(dest);
                if let Some(data) = self.files.remove(source) {
                    self.files.insert(dest.clone(), data);
                }
            }
        }
    }

    fn apply_rm(&mut self, text: &str) {
        if let Some(index) = text.find("rm -rf ") {
            let rest = &text[index + "rm -rf ".len()..];
            let end = rest.find(';').unwrap_or(rest.len());
            let path = unquote(rest[..end].trim());
            let prefix = format!("{path}/");
            self.files
                .retain(|key, _| key != &path && !key.starts_with(&prefix));
        }
        if let Some(index) = text.find("rm -f ") {
            let rest = &text[index + "rm -f ".len()..];
            let end = rest.find(';').unwrap_or(rest.len());
            for word in split_shell_words(&rest[..end]) {
                if word.starts_with('/') {
                    self.files.remove(&word);
                }
            }
        }
    }
}

#[derive(Clone)]
pub(crate) struct FakeTransport {
    pub(crate) state: Rc<RefCell<FakeState>>,
}

impl FakeTransport {
    pub(crate) fn new() -> FakeTransport {
        FakeTransport {
            state: Rc::new(RefCell::new(FakeState {
                tfr1_ready: true,
                ..FakeState::default()
            })),
        }
    }

    pub(crate) fn with_config(&self, config: Config) -> crate::Tizen3 {
        crate::Tizen3::with_transport(self.clone(), config)
    }

    pub(crate) fn calls(&self) -> Vec<String> {
        self.state.borrow().calls.clone()
    }

    pub(crate) fn files(&self) -> BTreeMap<String, Vec<u8>> {
        self.state.borrow().files.clone()
    }

    pub(crate) fn set_rootd_running(&self, running: bool) {
        self.state.borrow_mut().rootd_running = running;
    }

    pub(crate) fn mark_root_owned(&self, path: &str) {
        self.state.borrow_mut().root_owned.insert(path.to_string());
    }

    pub(crate) fn job_scripts(&self) -> Vec<String> {
        self.state.borrow().job_scripts.clone()
    }
}

impl Transport for FakeTransport {
    fn appcmd(&self, command: &str, _timeout: Duration) -> Result<String, String> {
        let mut state = self.state.borrow_mut();
        state.calls.push(command.to_string());
        let (output, code) = state.execute(command);
        Ok(format!(
            "OKAYThe app with ID: fake\0{output}\0appcmd_exitcode:{code}\n"
        ))
    }
}

pub(crate) fn fast_config() -> Config {
    Config {
        retry_delay: Duration::ZERO,
        chunk_pause: Duration::ZERO,
        poll_delay: Duration::ZERO,
        job_poll_delay: Duration::ZERO,
        step_delay: Duration::ZERO,
        rootd_timeout: Duration::from_millis(200),
        service_timeout: Some(Duration::from_secs(1)),
        ..Config::default()
    }
}

fn unquote(text: &str) -> String {
    text.trim().trim_matches('\'').to_string()
}

fn path_argument(text: &str, prefix: &str) -> String {
    let rest = text.strip_prefix(prefix).unwrap_or(text);
    let raw = rest.split(" 2>/dev/null").next().unwrap_or(rest);
    unquote(raw)
}

fn extract_nonce(script: &str) -> Option<String> {
    let start = script.find("__done_")? + "__done_".len();
    let rest = &script[start..];
    let end = rest.find("__")?;
    Some(rest[..end].to_string())
}

fn split_shell_words(input: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut current = String::new();
    let mut quote = None;
    for ch in input.chars() {
        match quote {
            Some(delimiter) => {
                if ch == delimiter {
                    quote = None;
                } else {
                    current.push(ch);
                }
            }
            None => match ch {
                '\'' | '"' => quote = Some(ch),
                value if value.is_whitespace() => {
                    if !current.is_empty() {
                        words.push(std::mem::take(&mut current));
                    }
                }
                value => current.push(value),
            },
        }
    }
    if !current.is_empty() {
        words.push(current);
    }
    words
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_words_split_quotes() {
        assert_eq!(
            split_shell_words("mv -f '/tmp/a b' \"/tmp/c\""),
            vec!["mv", "-f", "/tmp/a b", "/tmp/c"]
        );
    }
}
