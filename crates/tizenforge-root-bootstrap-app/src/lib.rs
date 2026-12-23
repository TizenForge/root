//! The hidden owner entry that installs the boot hook when the host CLI asks.

use std::error::Error;
use tizenforge_app::Application;
use tizenforge_packages::HomeApp;
use tizenforge_root_bootstrap::{
    Paths, RaceReport, hook_installed, run_bootstrap_with, try_sdb_race,
};
use tizenforge_root_physmap::{monitor_only_firmware, root_current_process_for};
use tizenforge_root_shell::shell::{RootBackend, install_boot_hook_loopback, selected_backend};

tizenforge_app::app_main!(main);

/// Makes the app the boot Home app without root. The Home key still needs root in the second stage.
fn set_boot_home(target: &str) -> Result<(), String> {
    HomeApp::set_boot_keys(target)
        .map_err(|error| format!("cannot set the boot Home app to {target}: {error}"))
}

fn install_physmap(paths: &Paths) -> Result<String, String> {
    let report = root_current_process_for(paths).map_err(|error| {
        log::warn!(
            "root bootstrap: physmap failed: {}\n{}",
            error.message(),
            error.report()
        );
        format!("physmap failed: {}", error.message())
    })?;
    if monitor_only_firmware() {
        log::warn!("root bootstrap: monitor-only firmware; physmap skipped the hook: {report}");
        return Err("monitor-only firmware; physmap skipped the boot hook".into());
    }
    if !hook_installed(paths) {
        log::warn!("root bootstrap: physmap did not install the hook: {report}");
        return Err("physmap did not install the boot hook".into());
    }
    Ok(report)
}

fn install_legacy(paths: &Paths) -> Result<(), String> {
    install_boot_hook_loopback(paths, &|message| log::warn!("root bootstrap: {message}"))?;
    if !hook_installed(paths) {
        return Err("the legacy root route did not install the boot hook".into());
    }
    Ok(())
}

fn install_hook(paths: &Paths) -> Result<RaceReport, String> {
    match selected_backend() {
        RootBackend::Physmap => match install_physmap(paths) {
            Ok(report) => {
                log::info!("root bootstrap: physmap: {report}");
                return Ok(RaceReport::default());
            }
            Err(error) => log::warn!("root bootstrap: trying the SDB sync race after {error}"),
        },
        RootBackend::Archive | RootBackend::VddebugMenu => match install_legacy(paths) {
            Ok(()) => {
                log::info!("root bootstrap: the legacy root route installed the hook");
                return Ok(RaceReport::default());
            }
            Err(error) => log::warn!("root bootstrap: trying the SDB sync race after {error}"),
        },
        RootBackend::SdbSyncRace => {}
    }
    try_sdb_race(paths)
}

fn main(app: &Application) -> Result<(), Box<dyn Error>> {
    let data_dir = app.directory_info().data;
    let paths = Paths::tv(app.package_id(), data_dir);
    match run_bootstrap_with(&paths, install_hook, |request| {
        match request.home.as_deref() {
            Some(home) => set_boot_home(home),
            None => Ok(()),
        }
    }) {
        Ok(report) => log::info!(
            "root bootstrap: wrote the hook in {} attempts with {} cycles",
            report.attempts,
            report.cycles
        ),
        Err(error) => log::error!("root bootstrap: {error}"),
    }
    Ok(())
}
