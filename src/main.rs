//! Clipper: F2 bewaart de laatste 30 seconden van je spel.
//!
//! clipper.exe                 de wacht: slaapt tot er een spel start, icoontje bij de klok
//! clipper.exe --neem-op HWND  de opname van één spel; stopt vanzelf met het spel
//! clipper.exe --knip [clip]   het venster om een clip in te korten en in te zoomen
#![windows_subsystem = "windows"]
use clipper::{instel, knipvenster};
use windows::Win32::UI::HiDpi::*;

mod opnemer;
mod wacht;

fn main() {
    _ = windows::core::init_mta();
    unsafe { _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    std::panic::set_hook(Box::new(|p| instel::log(format!("PANIEK: {p}"))));
    let a: Vec<String> = std::env::args().skip(1).collect();
    let r = match a.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["--neem-op", h] => opnemer::draai(h.parse().unwrap_or(0)),
        ["--knip"] => knipvenster::draai(None),
        ["--knip", pad] | [pad] => knipvenster::draai(Some(pad.into())),
        _ => wacht::draai(),
    };
    if let Err(e) = r {
        instel::log(format!("gestopt met fout: {e}"));
        std::process::exit(2);
    }
}
