//! The state of the window and the background install and removal tasks.

use crate::{AppWindow, controls};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tizenforge_app::{AppControl, Application};
use tizenforge_root_bootstrap::{
    InstallStatus, Paths, RaceReport, hook_current, read_install_status, restore_command,
    try_sdb_race, write_install_request,
};
use tizenforge_root_client::Client;
use tizenforge_root_core::service::{STATUS_VERSION, ServiceStatus, status_path};
use tizenforge_system::UiSound;

pub const STEP: Duration = Duration::from_millis(250);
const CHECK: Duration = Duration::from_secs(2);
const FALLBACK_TIMEOUT: Duration = Duration::from_secs(150);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Up,
    Down,
    Left,
    Right,
    Ok,
    Back,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Checking,
    Off,
    ConfirmInstall,
    Installing,
    PendingReboot,
    Active,
    Failed,
    ConfirmRemove,
    Removing,
    PendingRemove,
    Unavailable,
}

impl Phase {
    fn after_check(origin: Option<Phase>, active: bool, hook: bool) -> Phase {
        match (origin, active, hook) {
            (Some(Phase::PendingRemove), _, false) => Phase::PendingRemove,
            (_, true, _) => Phase::Active,
            (_, false, false) => Phase::Off,
            (Some(Phase::Active | Phase::Unavailable), false, true) => Phase::Unavailable,
            (_, false, true) => Phase::PendingReboot,
        }
    }

    fn value(self) -> i32 {
        match self {
            Phase::Checking => 0,
            Phase::Off => 1,
            Phase::ConfirmInstall => 2,
            Phase::Installing => 3,
            Phase::PendingReboot => 4,
            Phase::Active => 5,
            Phase::Failed => 6,
            Phase::ConfirmRemove => 7,
            Phase::Removing => 8,
            Phase::PendingRemove => 9,
            Phase::Unavailable => 10,
        }
    }
}

enum Task {
    Install(Result<RaceReport, String>),
    Remove(Result<(), String>),
}

struct Fallback {
    id: u64,
    started: Instant,
    sdb_error: String,
}

pub struct Screen {
    ui: AppWindow,
    app: Option<Application>,
    package: String,
    paths: Paths,
    phase: Phase,
    focus: usize,
    confirm_yes: bool,
    failed_remove: bool,
    error: String,
    method_sdb: String,
    method_loader: String,
    status: Option<ServiceStatus>,
    checking_origin: Option<Phase>,
    sender: Sender<Task>,
    receiver: Receiver<Task>,
    fallback: Option<Fallback>,
    next_id: u64,
    last_check: Instant,
}

impl Screen {
    pub fn new(ui: AppWindow, app: Application) -> Screen {
        let package = app.package_id().to_string();
        let paths = Paths::tv(&package, app.directory_info().data);
        Screen::with_paths(ui, package, paths, Some(app))
    }

    /// Creates a screen with its own paths for the desktop preview.
    #[allow(dead_code)]
    pub fn preview(ui: AppWindow, package: &str, root: &Path) -> Screen {
        let data_dir = root.join("data");
        let paths = Paths::in_root(
            root,
            PathBuf::from(format!("/opt/usr/apps/{package}")),
            data_dir,
        );
        Screen::with_paths(ui, package.to_string(), paths, None)
    }

    fn with_paths(
        ui: AppWindow,
        package: String,
        paths: Paths,
        app: Option<Application>,
    ) -> Screen {
        let (sender, receiver) = mpsc::channel();
        let next_id = read_install_status(&paths.data_dir)
            .map(|status| status.done.saturating_add(1))
            .unwrap_or(1);
        let screen = Screen {
            ui,
            app,
            package,
            paths,
            phase: Phase::Checking,
            focus: 0,
            confirm_yes: false,
            failed_remove: false,
            error: String::new(),
            method_sdb: String::new(),
            method_loader: String::new(),
            status: None,
            checking_origin: None,
            sender,
            receiver,
            fallback: None,
            next_id,
            last_check: Instant::now() - CHECK,
        };
        screen.show();
        screen
    }

    /// Sets a screen state for the desktop preview. The TV app does not call this function.
    #[allow(dead_code)]
    pub fn preview_state(
        &mut self,
        phase: &str,
        error: &str,
        sdb: &str,
        loader: &str,
        confirm_yes: bool,
    ) {
        self.failed_remove = false;
        self.phase = match phase {
            "checking" => Phase::Checking,
            "off" => Phase::Off,
            "confirm-install" => Phase::ConfirmInstall,
            "installing" => Phase::Installing,
            "pending-reboot" => Phase::PendingReboot,
            "active" => Phase::Active,
            "failed" => Phase::Failed,
            "failed-remove" => {
                self.failed_remove = true;
                Phase::Failed
            }
            "confirm-remove" => Phase::ConfirmRemove,
            "removing" => Phase::Removing,
            "pending-remove" => Phase::PendingRemove,
            "unavailable" => Phase::Unavailable,
            _ => panic!("unknown preview phase {phase}"),
        };
        // A directly previewed removal dialog must return to the same button as a real one.
        self.focus = usize::from(self.phase == Phase::ConfirmRemove);
        self.confirm_yes = confirm_yes;
        self.error = error.to_string();
        self.method_sdb = sdb.to_string();
        self.method_loader = loader.to_string();
        let now = now_seconds();
        self.status = match self.phase {
            Phase::Active | Phase::Removing | Phase::ConfirmRemove => {
                fixture_status(now, 2, 3 * 3600 + 24 * 60)
            }
            Phase::PendingRemove => fixture_status(now, 2, 3 * 3600 + 25 * 60),
            Phase::Unavailable => fixture_status(now, 42, 3 * 3600 + 24 * 60),
            Phase::Failed => fixture_status(now, 21, 3 * 3600 + 24 * 60),
            _ => None,
        };
        self.show();
    }

    fn action() -> bool {
        Client::new().available()
    }

    pub fn refresh(&mut self) {
        self.last_check = Instant::now() - CHECK;
    }

    pub fn tick(&mut self) {
        self.poll();
        let now = Instant::now();
        if now.saturating_duration_since(self.last_check) >= CHECK {
            self.last_check = now;
            self.check();
        }
        self.show();
    }

    fn poll(&mut self) {
        while let Ok(task) = self.receiver.try_recv() {
            match task {
                Task::Install(result) => self.install_result(result),
                Task::Remove(result) => self.remove_result(result),
            }
        }
        if self.phase == Phase::Installing
            && let Some(fallback) = &self.fallback
        {
            if let Some(status) = read_install_status(&self.paths.data_dir)
                && status.done == fallback.id
            {
                self.finish_fallback(status);
            } else if fallback.started.elapsed() >= FALLBACK_TIMEOUT {
                let message = format!(
                    "The loader method did not start. The SDB method failed: {}. The loader log is tizenforge-loader.log in the data folder.",
                    fallback.sdb_error
                );
                self.fallback = None;
                self.fail(message);
            }
        }
    }

    fn check(&mut self) {
        let previous = self.phase;
        let active = Self::action();
        self.status = read_status();
        let hook = hook_current(&self.paths);
        match self.phase {
            Phase::Checking => {
                self.phase = Phase::after_check(self.checking_origin.take(), active, hook);
            }
            Phase::Off => {
                if active {
                    self.phase = Phase::Active;
                } else if hook {
                    self.phase = Phase::PendingReboot;
                }
            }
            Phase::PendingReboot => {
                if active {
                    self.phase = Phase::Active;
                } else if !hook {
                    self.phase = Phase::Off;
                }
            }
            Phase::Active if !active => {
                self.phase = if hook { Phase::Unavailable } else { Phase::Off };
            }
            Phase::Unavailable if !active => {
                if !hook {
                    self.phase = Phase::Off;
                }
            }
            Phase::Unavailable => self.phase = Phase::Active,
            _ => {}
        }
        // The second button can disappear or change meaning on a background refresh.
        if self.phase != previous {
            self.focus = 0;
        }
    }

    fn fail(&mut self, message: String) {
        log::error!("root: {message}");
        self.failed_remove = false;
        self.error = message;
        self.focus = 0;
        self.phase = Phase::Failed;
    }

    fn fail_remove(&mut self, message: String) {
        log::error!("root: cannot remove root: {message}");
        self.failed_remove = true;
        self.error = message;
        self.focus = 0;
        self.phase = Phase::Failed;
    }

    fn start_check(&mut self) {
        self.checking_origin = Some(self.phase);
        self.phase = Phase::Checking;
        self.focus = 0;
        self.last_check = Instant::now() - CHECK;
    }

    fn install_result(&mut self, result: Result<RaceReport, String>) {
        match result {
            Ok(report) => {
                log::info!(
                    "root: SDB race wrote the hook in {} attempts with {} cycles",
                    report.attempts,
                    report.cycles
                );
                self.method_sdb = "Done".into();
                self.method_loader = "Not needed".into();
                self.phase = Phase::PendingReboot;
            }
            Err(error) => {
                log::warn!("root: SDB race failed: {error}");
                self.method_sdb = "Failed".into();
                self.start_fallback(error);
            }
        }
    }

    fn start_fallback(&mut self, sdb_error: String) {
        self.method_loader = "Starting".into();
        let id = self.next_id;
        self.next_id += 1;
        if let Err(error) = write_install_request(&self.paths.data_dir, id) {
            self.fail(format!("{sdb_error}. {error}"));
            return;
        }
        let Some(app) = &self.app else {
            self.fail(format!(
                "{sdb_error}. The loader method is not available in the preview"
            ));
            return;
        };
        let id_name = format!("{}.install", self.package);
        match AppControl::new(id_name).send_launch_request_async(app) {
            Ok(_) => {
                self.fallback = Some(Fallback {
                    id,
                    started: Instant::now(),
                    sdb_error,
                });
            }
            Err(error) => {
                self.fail(format!(
                    "{sdb_error}. The loader method could not start: {error}"
                ));
            }
        }
    }

    fn finish_fallback(&mut self, status: InstallStatus) {
        self.fallback = None;
        if status.ok {
            self.method_loader = "Done".into();
            self.phase = Phase::PendingReboot;
        } else {
            self.method_loader = "Failed".into();
            self.fail(if status.error.is_empty() {
                "The loader method failed.".into()
            } else {
                status.error
            });
        }
    }

    fn remove_result(&mut self, result: Result<(), String>) {
        match result {
            Ok(()) => {
                self.status = read_status();
                self.focus = 0;
                self.phase = Phase::PendingRemove;
            }
            Err(error) => self.fail_remove(error),
        }
    }

    fn start_install(&mut self) {
        self.error.clear();
        self.failed_remove = false;
        self.focus = 0;
        self.method_sdb = "Trying".into();
        self.method_loader = "Waiting".into();
        self.fallback = None;
        self.phase = Phase::Installing;
        let paths = self.paths.clone();
        let sender = self.sender.clone();
        std::thread::spawn(move || {
            let result = try_sdb_race(&paths);
            let _ = sender.send(Task::Install(result));
        });
    }

    fn start_remove(&mut self) {
        self.error.clear();
        self.failed_remove = false;
        self.focus = 0;
        self.phase = Phase::Removing;
        let paths = self.paths.clone();
        let sender = self.sender.clone();
        std::thread::spawn(move || {
            let command = restore_command(&paths);
            let result = match Client::new().execute(&command, Duration::from_secs(10)) {
                Ok(output) if output.exit_code == 0 => Ok(()),
                Ok(output) => Err(format!(
                    "The command exited with code {}: {}",
                    output.exit_code,
                    output.stderr_text().trim()
                )),
                Err(error) => Err(error.to_string()),
            };
            let _ = sender.send(Task::Remove(result));
        });
    }

    pub fn key(&mut self, key: Key, repeat: bool) {
        if repeat && matches!(key, Key::Ok | Key::Back) {
            return;
        }
        let before = (self.phase, self.focus, self.confirm_yes);
        match self.phase {
            Phase::Off => match key {
                Key::Left | Key::Up => self.focus = 0,
                Key::Right | Key::Down => self.focus = 1,
                Key::Ok => {
                    if self.focus == 0 {
                        self.confirm_yes = false;
                        self.phase = Phase::ConfirmInstall;
                    } else {
                        self.start_check();
                    }
                }
                Key::Back => _ = slint::quit_event_loop(),
            },
            Phase::Active => match key {
                Key::Left | Key::Up => self.focus = 0,
                Key::Right | Key::Down => self.focus = 1,
                Key::Ok => {
                    if self.focus == 0 {
                        self.start_check();
                    } else {
                        self.confirm_yes = false;
                        self.phase = Phase::ConfirmRemove;
                    }
                }
                Key::Back => _ = slint::quit_event_loop(),
            },
            Phase::ConfirmInstall => match key {
                Key::Left => self.confirm_yes = false,
                Key::Right => self.confirm_yes = true,
                Key::Back => self.phase = Phase::Off,
                Key::Ok => {
                    if self.confirm_yes {
                        self.start_install();
                    } else {
                        self.phase = Phase::Off;
                    }
                }
                _ => {}
            },
            Phase::ConfirmRemove => match key {
                Key::Left => self.confirm_yes = false,
                Key::Right => self.confirm_yes = true,
                Key::Back => self.phase = Phase::Active,
                Key::Ok => {
                    if self.confirm_yes {
                        self.start_remove();
                    } else {
                        self.phase = Phase::Active;
                    }
                }
                _ => {}
            },
            Phase::Failed => match key {
                Key::Left | Key::Up => self.focus = 0,
                Key::Right | Key::Down => self.focus = 1,
                Key::Back => _ = slint::quit_event_loop(),
                Key::Ok => {
                    if self.focus == 0 {
                        if self.failed_remove {
                            self.start_check();
                        } else {
                            self.confirm_yes = false;
                            self.focus = 0;
                            self.phase = Phase::ConfirmInstall;
                        }
                    } else {
                        _ = slint::quit_event_loop();
                    }
                }
            },
            Phase::PendingReboot | Phase::PendingRemove | Phase::Unavailable => match key {
                Key::Ok => self.start_check(),
                Key::Back => _ = slint::quit_event_loop(),
                _ => {}
            },
            Phase::Checking | Phase::Installing | Phase::Removing => {
                if key == Key::Back {
                    _ = slint::quit_event_loop();
                }
            }
        }
        controls::play(match key {
            Key::Back => UiSound::Back,
            Key::Ok => UiSound::Select,
            _ if before != (self.phase, self.focus, self.confirm_yes) => UiSound::Move,
            _ => UiSound::Blocked,
        });
        self.show();
    }

    fn show(&self) {
        let ui = &self.ui;
        ui.set_phase(self.phase.value());
        ui.set_error(self.error.as_str().into());
        ui.set_method_sdb(self.method_sdb.as_str().into());
        ui.set_method_loader(self.method_loader.as_str().into());
        ui.set_confirm_yes(self.confirm_yes);
        ui.set_failed_remove(self.failed_remove);
        let focus = self.focus;
        ui.set_install_focused(self.phase == Phase::Off && focus == 0);
        ui.set_check_focused(
            (self.phase == Phase::Off && focus == 1)
                || (self.phase == Phase::Active && focus == 0)
                || (matches!(
                    self.phase,
                    Phase::PendingReboot | Phase::PendingRemove | Phase::Unavailable
                ) && focus == 0),
        );
        ui.set_remove_focused(self.phase == Phase::Active && focus == 1);
        ui.set_retry_focused(self.phase == Phase::Failed && focus == 0);
        ui.set_close_focused(self.phase == Phase::Failed && focus == 1);
        let (last_update, uptime) = self.panel_values();
        ui.set_last_update(last_update.into());
        ui.set_uptime(uptime.into());
    }

    fn panel_values(&self) -> (String, String) {
        let view = match self.phase {
            Phase::ConfirmInstall => Phase::Off,
            Phase::ConfirmRemove => Phase::Active,
            phase => phase,
        };
        let age = self.status.and_then(format_age);
        let uptime = self.status.and_then(format_uptime);
        match view {
            Phase::Checking => ("Checking".into(), "—".into()),
            Phase::Off | Phase::PendingReboot => ("None".into(), "—".into()),
            Phase::Installing => ("Waiting".into(), "—".into()),
            Phase::Active | Phase::Removing | Phase::PendingRemove => (
                age.unwrap_or_else(|| "Unknown".into()),
                uptime.unwrap_or_else(|| "Unknown".into()),
            ),
            Phase::Unavailable | Phase::Failed => {
                (age.unwrap_or_else(|| "Unknown".into()), "Unknown".into())
            }
            Phase::ConfirmInstall | Phase::ConfirmRemove => unreachable!(),
        }
    }
}

fn now_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

fn fixture_status(now: u64, heartbeat_ago: u64, uptime: u64) -> Option<ServiceStatus> {
    Some(ServiceStatus {
        version: STATUS_VERSION,
        uid: 0,
        pid: 1234,
        started: now.saturating_sub(uptime),
        heartbeat: now.saturating_sub(heartbeat_ago),
    })
}

fn read_status() -> Option<ServiceStatus> {
    let text = std::fs::read_to_string(status_path()).ok()?;
    ServiceStatus::parse(&text).ok()
}

fn format_age(status: ServiceStatus) -> Option<String> {
    let now = now_seconds();
    if status.heartbeat > now.saturating_add(2) {
        return None;
    }
    let age = now.saturating_sub(status.heartbeat);
    Some(match age {
        0 => "Just now".into(),
        1 => "1 second ago".into(),
        2..=59 => format!("{age} seconds ago"),
        60..=3599 => {
            let minutes = age / 60;
            if minutes == 1 {
                "1 minute ago".into()
            } else {
                format!("{minutes} minutes ago")
            }
        }
        3600..=86399 => {
            let hours = age / 3600;
            let minutes = (age % 3600) / 60;
            format!("{hours} h {minutes} min ago")
        }
        86400..=172799 => "1 day ago".into(),
        _ => format!("{} days ago", age / 86400),
    })
}

fn format_uptime(status: ServiceStatus) -> Option<String> {
    let now = now_seconds();
    if status.started > now.saturating_add(2) {
        return None;
    }
    let seconds = now.saturating_sub(status.started);
    Some(if seconds < 60 {
        "Less than a minute".into()
    } else if seconds < 3600 {
        format!("{} min", seconds / 60)
    } else if seconds < 86400 {
        let hours = seconds / 3600;
        let minutes = (seconds % 3600) / 60;
        if minutes == 0 {
            format!("{hours} h")
        } else {
            format!("{hours} h {minutes} min")
        }
    } else {
        format!("{} d {} h", seconds / 86400, (seconds % 86400) / 3600)
    })
}

#[cfg(test)]
mod tests {
    use super::Phase;

    #[test]
    fn manual_check_preserves_a_lost_response_until_recovery() {
        for origin in [Phase::Active, Phase::Unavailable] {
            assert_eq!(
                Phase::after_check(Some(origin), false, true),
                Phase::Unavailable
            );
            assert_eq!(Phase::after_check(Some(origin), true, true), Phase::Active);
            assert_eq!(Phase::after_check(Some(origin), false, false), Phase::Off);
        }
        assert_eq!(Phase::after_check(None, false, true), Phase::PendingReboot);
    }

    #[test]
    fn pending_removal_survives_a_check_while_the_hook_is_absent() {
        for active in [true, false] {
            assert_eq!(
                Phase::after_check(Some(Phase::PendingRemove), active, false),
                Phase::PendingRemove
            );
        }
    }
}
