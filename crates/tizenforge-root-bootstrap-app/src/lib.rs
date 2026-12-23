//! The hidden owner entry that installs the boot hook when the host CLI asks.

use std::error::Error;
use tizenforge_app::Application;
use tizenforge_root_bootstrap::{Paths, run_bootstrap};

tizenforge_app::app_main!(main);

fn main(app: &Application) -> Result<(), Box<dyn Error>> {
    let data_dir = app.directory_info().data;
    let paths = Paths::tv(app.package_id(), data_dir);
    match run_bootstrap(&paths) {
        Ok(report) => log::info!(
            "root bootstrap: wrote the hook in {} attempts with {} cycles",
            report.attempts,
            report.cycles
        ),
        Err(error) => log::error!("root bootstrap: {error}"),
    }
    Ok(())
}
