//! The hidden owner entry that installs the boot hook when the host CLI asks.

use std::error::Error;
use tizenforge_app::Application;
use tizenforge_packages::HomeApp;
use tizenforge_root_bootstrap::{Paths, run_bootstrap};

tizenforge_app::app_main!(main);

/// Makes the app the boot Home app without root. The Home key still needs root in the second stage.
fn set_boot_home(target: &str) -> Result<(), String> {
    HomeApp::set_boot_keys(target)
        .map_err(|error| format!("cannot set the boot Home app to {target}: {error}"))
}

fn main(app: &Application) -> Result<(), Box<dyn Error>> {
    let data_dir = app.directory_info().data;
    let paths = Paths::tv(app.package_id(), data_dir);
    match run_bootstrap(&paths, |request| match request.home.as_deref() {
        Some(home) => set_boot_home(home),
        None => Ok(()),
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
