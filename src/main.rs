//! Clipper: F2 saves the last 30 seconds of your game.
//!
//! clipper.exe                 the watcher: sleeps until a game starts, icon next to the clock
//! clipper.exe --record HWND   records one game; stops by itself together with the game
//! clipper.exe --trim [clip]   the window to shorten a clip and zoom in
//! clipper.exe --settings      the window with the settings
#![windows_subsystem = "windows"]
use clipper::{settings, settings_window, trim_window};
use windows::Win32::UI::HiDpi::*;

mod recorder;
mod watcher;

fn main() {
    _ = windows::core::init_mta();
    unsafe { _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    std::panic::set_hook(Box::new(|p| settings::log(format!("PANIC: {p}"))));
    let a: Vec<String> = std::env::args().skip(1).collect();
    let r = match a.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["--record", h] => recorder::run(h.parse().unwrap_or(0)),
        ["--settings"] => settings_window::run(),
        ["--trim"] => trim_window::run(None),
        ["--trim", path] | [path] => trim_window::run(Some(path.into())),
        _ => watcher::run(),
    };
    if let Err(e) = r {
        settings::log(format!("stopped with an error: {e}"));
        std::process::exit(2);
    }
}
