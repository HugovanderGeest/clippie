pub mod audio;
pub mod capture;
pub mod clip;
pub mod clipboard;
pub mod clock;
pub mod convert;
pub mod draw;
pub mod edit;
pub mod game;
pub mod hdr;
pub mod library;
pub mod mixer;
pub mod mp4;
pub mod pages;
pub mod popup;
pub mod settings;
pub mod settings_window;
pub mod trash;
pub mod trim_window;
pub mod update;
pub mod window;

use windows::Win32::Foundation::{LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, PostMessageW, WM_APP};
use windows::core::{PCWSTR, w};

/// The name as you see it. Files and folders can't have the colon, so those are just `clippie`.
pub const NAME: PCWSTR = w!("Clippie :)");

/// Message to the watcher: the settings are different now. WPARAM 1: for the recording too.
pub const M_SETTINGS: u32 = WM_APP + 3;

pub fn settings_changed(recording: bool) {
    unsafe {
        if let Ok(h) = FindWindowW(w!("ClippieWatcher"), None) {
            _ = PostMessageW(Some(h), M_SETTINGS, WPARAM(recording as usize), LPARAM(0));
        }
    }
}
