//! The little message on screen. Never takes focus and lets clicks through, so the game does not notice.
use crate::draw::*;
use crate::{settings, window};
use std::cell::RefCell;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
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
                let p = palette();
                CONTENT.with_borrow(|(title, sub, ok)| {
                    let (mark, square, front) =
                        if *ok { ("\u{e73e}", p.accent, p.on_accent) } else { ("\u{e711}", p.warning, text_on(p.warning)) };
                    v.fill(0.0, 0.0, W, H, p.back);
                    v.fill(0.0, 0.0, H, H, square);
                    v.text(mark, (0.0, 0.0, H, H), 28.0, Font::Icon, front, Align::Center);
                    v.text(title, (H + 18.0, 13.0, W - H - 28.0, 26.0), 18.0, Font::Bold, p.text, Align::Left);
                    v.text(sub, (H + 18.0, 39.0, W - H - 28.0, 22.0), 14.0, Font::Regular, p.muted, Align::Left);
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
            let class = w!("ClippiePopup");
            let inst = window::register(class, proc, HBRUSH::default())?;
            let h = CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TRANSPARENT | WS_EX_LAYERED,
                class,
                crate::NAME,
                WS_POPUP,
                0,
                0,
                10,
                10,
                None,
                None,
                Some(inst),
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
        set_color(settings::load().color); // you may have picked another one by now
        unsafe {
            let mon = MonitorFromWindow(near, MONITOR_DEFAULTTONEAREST);
            let screen = window::screen_of(near).rcMonitor;
            let (mut dx, mut dy) = (96, 96);
            _ = GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
            let s = dx as f32 / 96.0;
            let (w, h, margin) = ((W * s) as i32, (H * s) as i32, (32.0 * s) as i32);
            _ = SetWindowPos(
                self.0,
                Some(HWND_TOPMOST),
                screen.right - w - margin,
                screen.top + margin,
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
