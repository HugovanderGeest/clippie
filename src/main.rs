//! Clippie :) F2 saves the last 30 seconds of your game.
//!
//! clippie.exe                 the watcher: sleeps until a game starts, icon next to the clock
//! clippie.exe --record HWND   records one game; stops by itself together with the game
//! clippie.exe --trim [clip]   the window with your clips, to shorten them and more
//! clippie.exe --settings      the same window, with the settings
#![windows_subsystem = "windows"]
use clippie::pages::{self, Page};
use clippie::settings;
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
        ["--settings"] => pages::run(Page::Settings, None),
        ["--trim"] => pages::run(Page::Clips, None),
        ["--trim", path] | [path] => pages::run(Page::Clips, Some(path.into())),
        _ => watcher::run(),
    };
    if let Err(e) = r {
        settings::log(format!("stopped with an error: {e}"));
        std::process::exit(2);
    }
}
