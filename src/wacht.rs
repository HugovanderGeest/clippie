//! De wacht. Doet niets tot Windows meldt dat er een ander venster vooraan staat.
use clipper::instel::{self, Instellingen, log};
use clipper::knipvenster;
use clipper::spel::{Oordeel, beoordeel};
use std::cell::RefCell;
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::process::Command;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::*;
use windows::Win32::System::JobObjects::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

const KIJK: usize = 1;
const M_ICOON: u32 = WM_APP + 1;
const M_KLAAR: u32 = WM_APP + 2;
const KNIP: usize = 10;
const MAP: usize = 11;
const INSTEL: usize = 12;
const STOP: usize = 13;

struct Wacht {
    venster: HWND,
    klus: HANDLE,
    /// Het spelvenster dat nu wordt opgenomen.
    spel: Option<HWND>,
    /// Hoe vaak de opname van dit venster al omviel, en wanneer.
    fouten: (isize, u32, Instant),
}

thread_local!(static W: RefCell<Option<Wacht>> = const { RefCell::new(None) });

pub fn draai() -> Result<()> {
    unsafe {
        let _slot = CreateMutexW(None, false, w!("ClipperWacht"))?;
        if GetLastError() == ERROR_ALREADY_EXISTS {
            // Hij draait al; wie dan dubbelklikt wil zijn clips zien.
            return knipvenster::draai(None);
        }
        let inst = GetModuleHandleW(None)?;
        let k = WNDCLASSW {
            lpfnWndProc: Some(proc),
            hInstance: inst.into(),
            lpszClassName: w!("ClipperWacht"),
            ..Default::default()
        };
        RegisterClassW(&k);
        let h = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            k.lpszClassName,
            w!("Clipper"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(k.hInstance),
            None,
        )?;
        // Stopt de wacht, dan stopt ook de opname.
        let klus = CreateJobObjectW(None, None)?;
        let mut j = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        j.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        _ = SetInformationJobObject(klus, JobObjectExtendedLimitInformation, &j as *const _ as _, size_of_val(&j) as u32);
        W.set(Some(Wacht { venster: h, klus, spel: None, fouten: (0, 0, Instant::now()) }));
        let i = instel::lees();
        log(format!("wacht gestart, toets {}, clips in {}", i.toets_naam, i.map.display()));
        icoon(h, NIM_ADD);
        SetWinEventHook(
            EVENT_SYSTEM_FOREGROUND,
            EVENT_SYSTEM_FOREGROUND,
            None,
            Some(vooraan),
            0,
            0,
            WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
        );
        SetTimer(Some(h), KIJK, 500, None);
        let mut m = MSG::default();
        while GetMessageW(&mut m, None, 0, 0).as_bool() {
            DispatchMessageW(&m);
        }
        icoon(h, NIM_DELETE);
        Ok(())
    }
}

/// Windows meldt een ander venster vooraan. Geef het spel even de tijd om goed te gaan staan.
extern "system" fn vooraan(_: HWINEVENTHOOK, _: u32, _: HWND, _: i32, _: i32, _: u32, _: u32) {
    if let Some(h) = W.with_borrow(|w| w.as_ref().map(|w| w.venster)) {
        unsafe { SetTimer(Some(h), KIJK, 1200, None) };
    }
}

fn icoon(h: HWND, wat: NOTIFY_ICON_MESSAGE) {
    unsafe {
        let mut d = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: h,
            uID: 1,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
            uCallbackMessage: M_ICOON,
            hIcon: LoadImageW(
                GetModuleHandleW(None).ok().map(Into::into),
                PCWSTR(1 as _),
                IMAGE_ICON,
                GetSystemMetrics(SM_CXSMICON),
                GetSystemMetrics(SM_CYSMICON),
                LR_SHARED,
            )
            .map(|i| HICON(i.0))
            .or_else(|_| LoadIconW(None, IDI_APPLICATION))
            .unwrap_or_default(),
            ..Default::default()
        };
        for (doel, c) in d.szTip.iter_mut().zip("Clipper: klik om je clips te zien\0".encode_utf16()) {
            *doel = c;
        }
        _ = Shell_NotifyIconW(wat, &d);
    }
}

fn start(argumenten: &[&str]) -> std::io::Result<std::process::Child> {
    Command::new(std::env::current_exe()?).args(argumenten).creation_flags(CREATE_NO_WINDOW.0).spawn()
}

fn kijk(w: &mut Wacht) {
    let i: Instellingen = instel::lees();
    unsafe {
        _ = KillTimer(Some(w.venster), KIJK);
        let h = GetForegroundWindow();
        if w.spel == Some(h) {
            return;
        }
        let spel = match beoordeel(h, &i) {
            Oordeel::Nee => return,
            Oordeel::Straks => {
                SetTimer(Some(w.venster), KIJK, 3000, None);
                return;
            }
            Oordeel::Ja(s) => s,
        };
        if w.fouten.0 == h.0 as isize && w.fouten.1 >= 3 && w.fouten.2.elapsed() < Duration::from_secs(300) {
            return; // Drie keer achter elkaar mis: niet eindeloos blijven proberen.
        }
        if w.spel.is_some() {
            // Een ander spel: laat de oude opname netjes stoppen, daarna komen we hier terug.
            if let Ok(o) = FindWindowW(w!("ClipperOpnemer"), None) {
                _ = PostMessageW(Some(o), WM_CLOSE, WPARAM(0), LPARAM(0));
                return;
            }
        }
        match start(&["--neem-op", &(h.0 as isize).to_string()]) {
            Ok(mut kind) => {
                log(format!("spel herkend: {} ({})", spel.naam, spel.exe));
                _ = AssignProcessToJobObject(w.klus, HANDLE(kind.as_raw_handle()));
                w.spel = Some(h);
                let v = w.venster.0 as isize;
                std::thread::spawn(move || {
                    let goed = kind.wait().is_ok_and(|s| s.success());
                    _ = PostMessageW(Some(HWND(v as _)), M_KLAAR, WPARAM(goed as usize), LPARAM(0));
                });
            }
            Err(e) => log(format!("opname starten mislukt: {e}")),
        }
    }
}

fn menu(h: HWND) {
    unsafe {
        let Ok(m) = CreatePopupMenu() else { return };
        for (id, t) in [(KNIP, w!("Clips bekijken en knippen")), (MAP, w!("Map met clips openen")), (INSTEL, w!("Instellingen"))]
        {
            _ = AppendMenuW(m, MF_STRING, id, t);
        }
        _ = AppendMenuW(m, MF_SEPARATOR, 0, None);
        _ = AppendMenuW(m, MF_STRING, STOP, w!("Clipper afsluiten"));
        let mut p = POINT::default();
        _ = GetCursorPos(&mut p);
        _ = SetForegroundWindow(h);
        let k = TrackPopupMenu(m, TPM_RETURNCMD | TPM_RIGHTBUTTON, p.x, p.y, None, h, None).0 as usize;
        _ = DestroyMenu(m);
        kies(h, k);
    }
}

fn kies(h: HWND, k: usize) {
    let open = |pad: &std::path::Path| unsafe {
        ShellExecuteW(None, w!("open"), &HSTRING::from(pad), None, None, SW_SHOWNORMAL);
    };
    match k {
        KNIP => _ = start(&["--knip"]),
        MAP => {
            let map = instel::lees().map;
            _ = std::fs::create_dir_all(&map);
            open(&map);
        }
        INSTEL => {
            instel::lees(); // maakt het bestand als het er nog niet is
            open(&instel::naast_exe("instellingen.txt"));
        }
        STOP => unsafe { _ = DestroyWindow(h) },
        _ => {}
    }
}

extern "system" fn proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    thread_local!(static TAAKBALK: u32 = unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) });
    let met = |f: &mut dyn FnMut(&mut Wacht)| {
        W.with(|c| {
            if let Ok(mut c) = c.try_borrow_mut()
                && let Some(c) = c.as_mut()
            {
                f(c)
            }
        })
    };
    unsafe {
        match m {
            WM_TIMER => met(&mut kijk),
            M_KLAAR => {
                let goed = w.0 == 1;
                met(&mut |w| {
                    let was = w.spel.take().map_or(0, |h| h.0 as isize);
                    log(if goed { "opname gestopt" } else { "opname viel om" });
                    if !goed {
                        let n = if w.fouten.0 == was { w.fouten.1 + 1 } else { 1 };
                        w.fouten = (was, n, Instant::now());
                    }
                    SetTimer(Some(w.venster), KIJK, if goed { 500 } else { 3000 }, None);
                });
            }
            M_ICOON => match l.0 as u32 {
                WM_LBUTTONUP => kies(h, KNIP),
                WM_RBUTTONUP => menu(h),
                _ => {}
            },
            WM_DESTROY => PostQuitMessage(0),
            _ if m == TAAKBALK.with(|t| *t) => icoon(h, NIM_ADD), // Verkenner is herstart
            _ => return DefWindowProcW(h, m, w, l),
        }
    }
    LRESULT(0)
}
