//! The app has two pages: your clips, and the settings behind the gear. Each is a window of its own and
//! only one of them is visible, in the same place. So what you were doing with a clip is still there
//! when you come back.
use crate::window::{self, SCALE};
use crate::{settings_window, trim_window, update};
use std::cell::Cell;
use std::path::PathBuf;
use windows::Win32::Foundation::*;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Page {
    Clips,
    Settings,
}

/// Message to one of the two windows: show this page. The answer is the window you see after that.
pub const M_SHOW: u32 = WM_APP + 9;
/// There is news about an update.
pub const M_UPDATE: u32 = WM_APP + 10;

// The grid both pages are on. On the left a narrow column with only icons, and everything else starts
// to the right of that.
pub const W: f32 = 1136.0;
pub const MARGIN: f32 = 32.0;
pub const GUTTER: f32 = 44.0;
pub const LEFT: f32 = MARGIN + GUTTER;
pub const RIGHT: f32 = W - MARGIN;
/// The size of an icon.
pub const ICON: f32 = 18.0;
/// The row on top, and where the page itself starts.
pub const TOP: f32 = 16.0;
pub const TOP_H: f32 = 36.0;
pub const START: f32 = TOP + TOP_H + 16.0;
/// The button for an update, in that row.
pub const UPDATE_W: f32 = 96.0;

thread_local!(static WINDOWS: Cell<[HWND; 2]> = const { Cell::new([HWND(std::ptr::null_mut()); 2]) });

fn create(page: Page, clip: Option<PathBuf>) -> Result<HWND> {
    let h = match page {
        Page::Clips => trim_window::create(clip)?,
        Page::Settings => settings_window::create()?,
    };
    let mut all = WINDOWS.get();
    all[page as usize] = h;
    WINDOWS.set(all);
    Ok(h)
}

/// Show this page, in the place of the other one.
pub fn show(page: Page) -> Result<HWND> {
    let (now, other) = (WINDOWS.get()[page as usize], WINDOWS.get()[1 - page as usize]);
    let h = if now.is_invalid() { create(page, None)? } else { now };
    unsafe {
        if IsWindowVisible(h).as_bool() || other.is_invalid() {
            return Ok(h);
        }
        let (mut r, mut size) = (RECT::default(), RECT::default());
        _ = GetWindowRect(other, &mut r);
        // First to the same screen, because that decides how big everything is.
        _ = SetWindowPos(h, None, r.left, r.top, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
        SCALE.set(GetDpiForWindow(h) as f32 / 96.0);
        match page {
            Page::Clips => trim_window::arrange(h),
            Page::Settings => settings_window::arrange(h),
        }
        _ = GetWindowRect(h, &mut size);
        // The settings leave the window as high as it was, so it does not jump.
        let (width, own) = (size.right - size.left, size.bottom - size.top);
        let height = if page == Page::Settings { own.max(r.bottom - r.top) } else { own };
        let work = window::screen_of(h).rcWork;
        let y = r.top.min(work.bottom - height).max(work.top);
        _ = SetWindowPos(h, None, r.left, y, width, height, SWP_NOZORDER | SWP_NOACTIVATE);
        _ = ShowWindow(h, SW_SHOW);
        _ = SetForegroundWindow(h);
        _ = ShowWindow(other, SW_HIDE);
    }
    Ok(h)
}

/// Is Clippie open already? Then show this page there.
fn show_existing(page: Page) -> bool {
    unsafe {
        let Ok(h) = FindWindowW(trim_window::CLASS, None).or_else(|_| FindWindowW(settings_window::CLASS, None)) else {
            return false;
        };
        let mut shown = 0;
        SendMessageTimeoutW(h, M_SHOW, WPARAM(page as usize), LPARAM(0), SMTO_ABORTIFHUNG, 5000, Some(&mut shown));
        let h = if shown == 0 { h } else { HWND(shown as _) };
        _ = ShowWindow(h, if IsIconic(h).as_bool() { SW_RESTORE } else { SW_SHOW });
        _ = SetForegroundWindow(h);
        true
    }
}

/// What a window does with `M_SHOW`.
pub fn answer(w: WPARAM) -> LRESULT {
    LRESULT(show(if w.0 == 0 { Page::Clips } else { Page::Settings }).map_or(0, |h| h.0 as isize))
}

/// Show the news about an update. If the new version is in place, make room for it. That waits until your
/// clip is saved, and then this gets called again.
pub fn update_is_in() {
    let all = WINDOWS.get().into_iter().filter(|h| !h.is_invalid());
    if update::ready() && !trim_window::busy() {
        for h in all {
            unsafe { _ = DestroyWindow(h) };
        }
    } else {
        all.for_each(window::repaint);
    }
}

/// Open the window, with this clip if you say so, and stay until it is closed.
pub fn run(page: Page, clip: Option<PathBuf>) -> Result<()> {
    if clip.is_none() && show_existing(page) {
        return Ok(());
    }
    let _sta = init_sta()?;
    window::dark_menus();
    let h = create(page, clip)?;
    window::show_centered(h);
    update::look(h);
    window::handle_messages();
    trim_window::close();
    if update::ready() {
        update::restart();
    }
    Ok(())
}
