//! The little message on screen. Never takes focus and lets clicks through, so the game does not notice.
use crate::draw::*;
use std::cell::RefCell;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

const W: f32 = 340.0;
const H: f32 = 76.0;
const HIDE: usize = 7;

thread_local!(static CONTENT: RefCell<(String, String, bool)> = const { RefCell::new((String::new(), String::new(), true)) });

extern "system" fn proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe {
        match m {
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let dc = BeginPaint(h, &mut ps);
                let mut r = RECT::default();
                _ = GetClientRect(h, &mut r);
                let v = Canvas::new(dc, r.right, r.bottom, r.bottom as f32 / H);
                CONTENT.with_borrow(|(title, sub, ok)| {
                    v.fill(0.0, 0.0, W, H, BACK);
                    v.fill(0.0, 0.0, H, H, if *ok { ACCENT } else { RED });
                    v.text(if *ok { "\u{e73e}" } else { "\u{e711}" }, (0.0, 0.0, H, H), 28.0, Font::Icon, WHITE, Align::Center);
                    v.text(title, (H + 18.0, 13.0, W - H - 28.0, 26.0), 18.0, Font::Bold, TEXT, Align::Left);
                    v.text(sub, (H + 18.0, 39.0, W - H - 28.0, 22.0), 14.0, Font::Regular, MUTED, Align::Left);
                });
                v.done();
                _ = EndPaint(h, &ps);
                LRESULT(0)
            }
            WM_TIMER if w.0 == HIDE => {
                _ = KillTimer(Some(h), HIDE);
                _ = ShowWindow(h, SW_HIDE);
                LRESULT(0)
            }
            WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
            _ => DefWindowProcW(h, m, w, l),
        }
    }
}

pub struct Popup(HWND);

impl Popup {
    pub fn new() -> Result<Self> {
        unsafe {
            let k = WNDCLASSW {
                lpfnWndProc: Some(proc),
                hInstance: GetModuleHandleW(None)?.into(),
                lpszClassName: w!("ClipperPopup"),
                ..Default::default()
            };
            RegisterClassW(&k);
            let h = CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TRANSPARENT | WS_EX_LAYERED,
                k.lpszClassName,
                w!("Clipper"),
                WS_POPUP,
                0,
                0,
                10,
                10,
                None,
                None,
                Some(k.hInstance),
                None,
            )?;
            _ = SetLayeredWindowAttributes(h, COLORREF(0), 255, LWA_ALPHA);
            // Never in the clip itself, not even when we record the whole screen.
            _ = SetWindowDisplayAffinity(h, WDA_EXCLUDEFROMCAPTURE);
            Ok(Self(h))
        }
    }

    /// Top right of the screen the game is on.
    pub fn show(&self, near: HWND, title: &str, sub: &str, ok: bool) {
        CONTENT.set((title.into(), sub.into(), ok));
        unsafe {
            let mon = MonitorFromWindow(near, MONITOR_DEFAULTTOPRIMARY);
            let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
            _ = GetMonitorInfoW(mon, &mut mi);
            let (mut dx, mut dy) = (96, 96);
            _ = GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
            let s = dx as f32 / 96.0;
            let (w, h, margin) = ((W * s) as i32, (H * s) as i32, (32.0 * s) as i32);
            _ = SetWindowPos(
                self.0,
                Some(HWND_TOPMOST),
                mi.rcMonitor.right - w - margin,
                mi.rcMonitor.top + margin,
                w,
                h,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
            _ = InvalidateRect(Some(self.0), None, false);
            _ = UpdateWindow(self.0);
            SetTimer(Some(self.0), HIDE, 2500, None);
        }
    }
}
