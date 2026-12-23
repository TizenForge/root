//! The hidden root-context app entry that writes the boot hook after loader obtains root.

use std::error::Error;
use tizenforge_app::Application;
use tizenforge_root_bootstrap::{
    InstallStatus, Paths, install_hook_root, read_install_request, write_install_status,
};

tizenforge_app::app_main!(main);

fn main(app: &Application) -> Result<(), Box<dyn Error>> {
    let data_dir = app.directory_info().data;
    let paths = Paths::tv(app.package_id(), data_dir.clone());
    let id = read_install_request(&data_dir).unwrap_or(0);
    // SAFETY: geteuid has no preconditions.
    let root = unsafe { libc::geteuid() } == 0;
    let result = if root {
        install_hook_root(&paths)
    } else {
        Err("the install app is not root".to_string())
    };
    let status = match result {
        Ok(()) => InstallStatus {
            done: id,
            ok: true,
            error: String::new(),
        },
        Err(error) => InstallStatus {
            done: id,
            ok: false,
            error,
        },
    };
    if let Err(error) = write_install_status(&data_dir, &status) {
        log::error!("root install: {error}");
    }
    Ok(())
}
