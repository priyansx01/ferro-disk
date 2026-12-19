//! The Ferrodisk desktop app. `view` works out what to show (tested on any
//! OS); `app` draws it with GPUI on Windows.

pub mod strings;
pub mod view;

#[cfg(windows)]
pub mod app;
