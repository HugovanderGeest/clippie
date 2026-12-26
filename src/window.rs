//! What the windows have in common: flat, one color and in the middle of the screen.
use crate::draw::{color, palette};
use std::cell::Cell;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::*;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

pub type Proc = unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT;
/// In points (96 dpi): x, y, width, height.
pub type Rect = (f32, f32, f32, f32);

thread_local! {
    /// Pixels per point on the screen the window is on.
    pub static SCALE: Cell<f32> = const { Cell::new(1.0) };
}

pub fn in_rect(p: (f32, f32), r: Rect) -> bool {
    p.0 >= r.0 && p.0 < r.0 + r.2 && p.1 >= r.1 && p.1 < r.1 + r.3
}

/// Menus are light unless you ask Windows for dark ones. There is no official function for it; this
/// is the one Explorer uses. If it ever disappears, the menu is simply light again.
pub fn dark_menus() {
    unsafe {
        let Ok(lib) = LoadLibraryExW(w!("uxtheme.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32) else { return };
        if let Some(f) = GetProcAddress(lib, PCSTR(135 as _)) {
            let set_preferred_app_mode: extern "system" fn(i32) -> i32 = std::mem::transmute(f);
            set_preferred_app_mode(2);
        }
    }
}

pub fn register(class: PCWSTR, proc: Proc, background: HBRUSH) -> Result<HINSTANCE> {
    unsafe {
        let inst: HINSTANCE = GetModuleHandleW(None)?.into();
        let k = WNDCLASSW {
            lpfnWndProc: Some(proc),
            hInstance: inst,
            lpszClassName: class,
            hIcon: LoadIconW(Some(inst), PCWSTR(1 as _)).unwrap_or_default(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hbrBackground: background,
            ..Default::default()
        };
        RegisterClassW(&k);
        Ok(inst)
    }
}

/// A window nobody sees, only to receive messages.
pub fn create_hidden(class: PCWSTR, proc: Proc) -> Result<HWND> {
    let inst = register(class, proc, HBRUSH::default())?;
    unsafe { CreateWindowExW(WINDOW_EX_STYLE(0), class, w!("Clippie"), WS_POPUP, 0, 0, 0, 0, None, None, Some(inst), None) }
}

/// A normal window that is not visible yet, with a title bar in the color of the window itself.
pub fn create(class: PCWSTR, title: PCWSTR, proc: Proc) -> Result<HWND> {
    unsafe {
        let inst = register(class, proc, HBRUSH::default())?;
        let h = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            class,
            title,
            WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_CLIPCHILDREN,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            800,
            600,
            None,
            None,
            Some(inst),
            None,
        )?;
        SCALE.set(GetDpiForWindow(h) as f32 / 96.0);
        color_title_bar(h);
        Ok(h)
    }
}

/// The title bar in the color of the window.
pub fn color_title_bar(h: HWND) {
    let p = palette();
    unsafe {
        _ = DwmSetWindowAttribute(h, DWMWA_USE_IMMERSIVE_DARK_MODE, &i32::from(p.is_dark()) as *const _ as _, 4);
        _ = DwmSetWindowAttribute(h, DWMWA_CAPTION_COLOR, &color(p.back) as *const _ as _, 4);
        _ = DwmSetWindowAttribute(h, DWMWA_TEXT_COLOR, &color(p.text) as *const _ as _, 4);
    }
}

/// Make the inside of the window this big, in points.
pub fn resize(h: HWND, width: f32, height: f32) {
    let s = SCALE.get();
    unsafe {
        let mut r = RECT { left: 0, top: 0, right: (width * s) as i32, bottom: (height * s) as i32 };
        let style = WINDOW_STYLE(GetWindowLongW(h, GWL_STYLE) as u32);
        _ = AdjustWindowRectExForDpi(&mut r, style, false, WINDOW_EX_STYLE(0), (96.0 * s) as u32);
        _ = SetWindowPos(h, None, 0, 0, r.right - r.left, r.bottom - r.top, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE);
    }
}

/// Size and place of the screen this window is on: all of it, and the part without the taskbar.
pub fn screen_of(h: HWND) -> MONITORINFO {
    let mut m = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    unsafe { _ = GetMonitorInfoW(MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST), &mut m) };
    m
}

pub fn show_centered(h: HWND) {
    unsafe {
        let (mut r, w) = (RECT::default(), screen_of(h).rcWork);
        _ = GetWindowRect(h, &mut r);
        let x = i32::midpoint(w.left + w.right - r.right, r.left);
        let y = i32::midpoint(w.top + w.bottom - r.bottom, r.top).max(w.top);
        _ = SetWindowPos(h, None, x, y, 0, 0, SWP_NOSIZE | SWP_NOZORDER);
        _ = ShowWindow(h, SW_SHOW);
        _ = SetForegroundWindow(h);
    }
}

/// The window moved to a screen with a different scale.
pub fn dpi_changed(h: HWND, w: WPARAM, l: LPARAM) {
    SCALE.set((w.0 & 0xffff) as f32 / 96.0);
    unsafe {
        let r = &*(l.0 as *const RECT);
        _ = SetWindowPos(h, None, r.left, r.top, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
    }
}

pub fn handle_messages() {
    let mut m = MSG::default();
    unsafe {
        while GetMessageW(&mut m, None, 0, 0).as_bool() {
            _ = TranslateMessage(&m);
            DispatchMessageW(&m);
        }
    }
}

/// Where the mouse is, from a mouse message.
pub fn point(l: LPARAM) -> (f32, f32) {
    let s = SCALE.get();
    ((l.0 & 0xffff) as i16 as f32 / s, (l.0 >> 16 & 0xffff) as i16 as f32 / s)
}

/// Where the mouse is now.
pub fn cursor(h: HWND) -> (f32, f32) {
    let mut p = POINT::default();
    unsafe {
        _ = GetCursorPos(&mut p);
        _ = ScreenToClient(h, &mut p);
    }
    let s = SCALE.get();
    (p.x as f32 / s, p.y as f32 / s)
}

/// Send `WM_MOUSELEAVE` once the mouse is somewhere else.
pub fn tell_when_mouse_leaves(h: HWND) {
    let mut t = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: h, dwHoverTime: 0 };
    unsafe { _ = TrackMouseEvent(&mut t) };
}

/// Give a window that is only one color another one.
pub fn set_background(h: HWND, rgb: u32) {
    unsafe {
        let old = SetClassLongPtrW(h, GCLP_HBRBACKGROUND, CreateSolidBrush(color(rgb)).0 as isize);
        _ = DeleteObject(HGDIOBJ(old as _));
        _ = InvalidateRect(Some(h), None, true);
    }
}

pub fn repaint(h: HWND) {
    unsafe { _ = InvalidateRect(Some(h), None, false) };
}
