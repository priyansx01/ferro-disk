//! Starts the Ferrodisk window.
#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
fn main() {
    ferrodisk_gui::app::run();
}

#[cfg(not(windows))]
fn main() {
    eprintln!(
        "The Ferrodisk window runs on Windows 10 and 11. On other systems, try `ferrodisk list --image`."
    );
    std::process::exit(2);
}
