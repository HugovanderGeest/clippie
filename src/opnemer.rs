//! Neemt één spel op tot het sluit. Draait als eigen proces: is het spel klaar, dan is al het
//! geheugen weer vrij, en als er iets misgaat merkt het spel daar niets van.
use clipper::geluid::Geluid;
use clipper::instel::{self, log};
use clipper::opname::{Opname, Wens};
use clipper::popup::Popup;
use clipper::tijd::{MS, SEC, nu};
use clipper::{clip, spel};
use std::cell::{Cell, RefCell};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use windows::Win32::Foundation::*;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

const M_BEWAARD: u32 = WM_APP + 1;
const TOETS: i32 = 1;

struct Opnemer {
    spel: HWND,
    naam: String,
    i: instel::Instellingen,
    opname: Opname,
    geluid: Geluid,
    popup: Popup,
    bezig: Arc<AtomicBool>,
    begonnen: bool,
}

thread_local! {
    static O: RefCell<Option<Opnemer>> = const { RefCell::new(None) };
    static VENSTER: Cell<HWND> = const { Cell::new(HWND(std::ptr::null_mut())) };
    static CODE: Cell<i32> = const { Cell::new(0) };
}

pub fn draai(hwnd: isize) -> Result<()> {
    unsafe {
        let h = HWND(hwnd as _);
        let Some(pad) = spel::pad_van(h) else { return Ok(()) };
        let mut t = [0u16; 256];
        let n = GetWindowTextW(h, &mut t).max(0) as usize;
        let naam = spel::naam_van(&pad, &String::from_utf16_lossy(&t[..n]));
        MFStartup(MF_VERSION, MFSTARTUP_LITE)?;
        let i = instel::lees();
        let k = WNDCLASSW {
            lpfnWndProc: Some(proc),
            hInstance: GetModuleHandleW(None)?.into(),
            lpszClassName: w!("ClipperOpnemer"),
            ..Default::default()
        };
        RegisterClassW(&k);
        let v = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            k.lpszClassName,
            w!("Clipper opname"),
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
        VENSTER.set(v);
        let wens = Wens {
            lengte: i.seconden * SEC,
            lijnen: i.beeldlijnen,
            bitrate: clip::beeld_budget(i.max_mb, i.seconden),
            via_scherm: false,
        };
        let o = Opnemer {
            geluid: Geluid::start(i.seconden + 6, &i.microfoon, log),
            opname: Opname::start(h, wens, log),
            popup: Popup::nieuw()?,
            spel: h,
            naam,
            i,
            bezig: Default::default(),
            begonnen: false,
        };
        O.set(Some(o));
        SetWinEventHook(EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND, None, Some(vooraan), 0, 0, WINEVENT_OUTOFCONTEXT);
        toets_bijwerken();
        SetTimer(Some(v), 1, 1000, None);
        let mut m = MSG::default();
        while GetMessageW(&mut m, None, 0, 0).as_bool() {
            DispatchMessageW(&m);
        }
        // Nog een clip aan het wegschrijven? Maak die eerst af.
        let o = O.take();
        for _ in 0..200 {
            if !o.as_ref().is_some_and(|o| o.bezig.load(Ordering::Acquire)) {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        drop(o);
        std::process::exit(CODE.get());
    }
}

extern "system" fn vooraan(_: HWINEVENTHOOK, _: u32, _: HWND, _: i32, _: i32, _: u32, _: u32) {
    toets_bijwerken();
}

/// De toets is alleen van ons zolang het spel vooraan staat; daarbuiten blijft F2 gewoon F2.
fn toets_bijwerken() {
    let Some((h, toets, naam)) = O.with(|o| o.try_borrow().ok()?.as_ref().map(|o| (o.spel, o.i.toets, o.i.toets_naam.clone())))
    else {
        return;
    };
    let v = VENSTER.get();
    unsafe {
        _ = UnregisterHotKey(Some(v), TOETS);
        if GetForegroundWindow() == h && RegisterHotKey(Some(v), TOETS, MOD_NOREPEAT, toets).is_err() {
            log(format!("toets {naam} is al van een ander programma"));
            met(|o| o.popup.toon(o.spel, &format!("{naam} doet het niet"), "Een ander programma gebruikt deze toets al", false));
        }
    }
}

fn met(f: impl FnOnce(&mut Opnemer)) {
    O.with(|o| {
        if let Ok(mut o) = o.try_borrow_mut()
            && let Some(o) = o.as_mut()
        {
            f(o)
        }
    })
}

fn clippen(o: &mut Opnemer) {
    if o.bezig.swap(true, Ordering::AcqRel) {
        return;
    }
    let eind = nu();
    let (band, pc, mic) = (o.opname.band.clone(), o.geluid.systeem.clone(), o.geluid.mic.clone());
    let (max_mb, sec, bezig) = (o.i.max_mb, o.i.seconden, o.bezig.clone());
    let doel = instel::clip_pad(&o.i.map, &o.naam);
    let v = VENSTER.get().0 as isize;
    std::thread::spawn(move || {
        // Heel even wachten, zodat het beeld en geluid van dit moment er ook in zitten.
        std::thread::sleep(Duration::from_millis(150));
        let g = band.lock().unwrap().grijp(eind - sec * SEC, clip::beeld_bytes(max_mb, sec));
        let r = (|| -> Result<i64> {
            let (Some(a), Some(z)) = (g.pakketten.first(), g.pakketten.last()) else {
                return Err(Error::new(E_FAIL, "nog geen beeld"));
            };
            let (van, tot) = (a.tijd, (z.tijd + SEC / 60).max(eind));
            let pcm = clip::meng(&pc.lock().unwrap().knip(van, tot), &mic.lock().unwrap().knip(van, tot));
            std::fs::create_dir_all(doel.parent().unwrap())?;
            let t = nu();
            clip::schrijf(&doel, &g, clip::Klank::Pcm(&pcm))?;
            log(format!(
                "clip: {} ({:.1} s, {:.1} MB, {} ms)",
                doel.display(),
                (tot - van) as f64 / SEC as f64,
                std::fs::metadata(&doel).map_or(0, |m| m.len()) as f64 / 1e6,
                (nu() - t) / MS
            ));
            Ok((tot - van + SEC / 2) / SEC)
        })();
        let s = match r {
            Ok(s) => s as isize,
            Err(e) => {
                log(format!("clip mislukt: {e}"));
                -1
            }
        };
        bezig.store(false, Ordering::Release);
        unsafe { _ = PostMessageW(Some(HWND(v as _)), M_BEWAARD, WPARAM(0), LPARAM(s)) };
    });
}

extern "system" fn proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe {
        match m {
            WM_HOTKEY => met(clippen),
            M_BEWAARD => met(|o| match l.0 {
                -1 => o.popup.toon(o.spel, "Clippen lukte niet", "Kijk in clipper.log wat er misging", false),
                s => o.popup.toon(o.spel, "Clip opgeslagen", &format!("{s} seconden, klaar om te delen"), true),
            }),
            WM_TIMER => {
                let mut stop = false;
                met(|o| {
                    if !IsWindow(Some(o.spel)).as_bool() {
                        stop = true;
                    } else if let Some(r) = o.opname.klaar() {
                        if let Err(e) = r {
                            log(format!("beeld gestopt: {e}"));
                            CODE.set(3);
                        }
                        stop = true;
                    } else if !o.begonnen && o.opname.band.lock().unwrap().aantal() > 0 {
                        o.begonnen = true;
                        o.popup.toon(
                            o.spel,
                            &format!("{} om te clippen", o.i.toets_naam),
                            &format!("Bewaart de laatste {} seconden", o.i.seconden),
                            true,
                        );
                    }
                });
                if stop {
                    PostQuitMessage(0);
                }
            }
            WM_CLOSE => PostQuitMessage(0),
            _ => return DefWindowProcW(h, m, w, l),
        }
    }
    LRESULT(0)
}
