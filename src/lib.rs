pub mod audio;
pub mod capture;
pub mod clip;
pub mod clipboard;
pub mod clock;
pub mod draw;
pub mod edit;
pub mod game;
pub mod hdr;
pub mod popup;
pub mod settings;
pub mod settings_window;
pub mod trash;
pub mod trim_window;
pub mod window;

use windows::Win32::Foundation::{LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, PostMessageW, WM_APP};
use windows::core::w;

/// Message to the watcher: the settings are different now.
pub const M_SETTINGS: u32 = WM_APP + 3;

pub fn recording_changed() {
    unsafe {
        if let Ok(h) = FindWindowW(w!("ClipperWatcher"), None) {
            _ = PostMessageW(Some(h), M_SETTINGS, WPARAM(0), LPARAM(0));
        }
    }
}
