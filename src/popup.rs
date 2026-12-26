//! Het berichtje in beeld. Pakt nooit de focus en laat muisklikken door, dus het spel merkt er niets van.
use crate::teken::*;
use std::cell::RefCell;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

const B: f32 = 340.0;
const H: f32 = 76.0;
const WEG: usize = 7;

thread_local!(static INHOUD: RefCell<(String, String, bool)> = const { RefCell::new((String::new(), String::new(), true)) });

extern "system" fn proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe {
        match m {
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let dc = BeginPaint(h, &mut ps);
                let mut r = RECT::default();
                _ = GetClientRect(h, &mut r);
                let v = Vel::nieuw(dc, r.right, r.bottom, r.bottom as f32 / H);
                INHOUD.with_borrow(|(kop, sub, goed)| {
                    v.vlak(0.0, 0.0, B, H, WIT);
                    v.vlak(0.0, 0.0, H, H, if *goed { KOBALT } else { ROOD });
                    v.tekst(
                        if *goed { "\u{e73e}" } else { "\u{e711}" },
                        (0.0, 0.0, H, H),
                        28.0,
                        Letter::Icoon,
                        WIT,
                        Lijn::Midden,
                    );
                    v.tekst(kop, (H + 18.0, 13.0, B - H - 28.0, 26.0), 18.0, Letter::Vet, INKT, Lijn::Links);
                    v.tekst(sub, (H + 18.0, 39.0, B - H - 28.0, 22.0), 14.0, Letter::Gewoon, GRIJS, Lijn::Links);
                });
                v.klaar();
                _ = EndPaint(h, &ps);
                LRESULT(0)
            }
            WM_TIMER if w.0 == WEG => {
                _ = KillTimer(Some(h), WEG);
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
    pub fn nieuw() -> Result<Self> {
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
            // Nooit zelf in de clip, ook niet als we het hele scherm opnemen.
            _ = SetWindowDisplayAffinity(h, WDA_EXCLUDEFROMCAPTURE);
            Ok(Self(h))
        }
    }

    /// Rechtsboven op het scherm waar het spel op staat.
    pub fn toon(&self, bij: HWND, kop: &str, sub: &str, goed: bool) {
        INHOUD.set((kop.into(), sub.into(), goed));
        unsafe {
            let mon = MonitorFromWindow(bij, MONITOR_DEFAULTTOPRIMARY);
            let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
            _ = GetMonitorInfoW(mon, &mut mi);
            let (mut dx, mut dy) = (96, 96);
            _ = GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
            let s = dx as f32 / 96.0;
            let (b, h, rand) = ((B * s) as i32, (H * s) as i32, (32.0 * s) as i32);
            _ = SetWindowPos(
                self.0,
                Some(HWND_TOPMOST),
                mi.rcMonitor.right - b - rand,
                mi.rcMonitor.top + rand,
                b,
                h,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
            _ = InvalidateRect(Some(self.0), None, false);
            _ = UpdateWindow(self.0);
            SetTimer(Some(self.0), WEG, 2500, None);
        }
    }
}
