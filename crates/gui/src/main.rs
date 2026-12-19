//! Starts the Ferrodisk window.
#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
fn main() {
    // Reading raw disks needs administrator rights. Ask for them by starting
    // again elevated; if the user says no, the window explains why the list
    // is empty.
    let elevated = ferrodisk_win::elevation::is_elevated().unwrap_or(false);
    if !elevated
        && std::env::var_os("FERRODISK_NO_ELEVATE").is_none()
        && ferrodisk_win::elevation::relaunch_elevated()
    {
        return;
    }
    ferrodisk_gui::app::run();
}

#[cfg(not(windows))]
fn main() {
    eprintln!(
        "The Ferrodisk window runs on Windows 10 and 11. On other systems, try `ferrodisk list --image`."
    );
    std::process::exit(2);
}
