//! Een clip op het klembord zetten.
use std::path::Path;
use windows::Win32::Foundation::*;
use windows::Win32::System::DataExchange::*;
use windows::Win32::System::Memory::*;
use windows::Win32::System::Ole::CF_HDROP;
use windows::Win32::UI::Shell::*;
use windows::core::*;

/// Zet een bestand op het klembord, precies zoals Ctrl+C in Verkenner.
pub fn zet(h: HWND, pad: &Path) -> Result<()> {
    let tekst: Vec<u16> = pad.to_string_lossy().encode_utf16().chain([0, 0]).collect();
    unsafe {
        let kop = size_of::<DROPFILES>();
        let g = GlobalAlloc(GMEM_MOVEABLE, kop + tekst.len() * 2)?;
        let p = GlobalLock(g) as *mut u8;
        let d = DROPFILES { pFiles: kop as u32, fWide: true.into(), ..Default::default() };
        std::ptr::copy_nonoverlapping(&d as *const _ as *const u8, p, kop);
        std::ptr::copy_nonoverlapping(tekst.as_ptr() as *const u8, p.add(kop), tekst.len() * 2);
        _ = GlobalUnlock(g);
        // Een ander programma kan het klembord heel even vasthouden.
        for i in 0.. {
            match OpenClipboard(Some(h)) {
                Ok(()) => break,
                Err(e) if i == 20 => return Err(e),
                Err(_) => std::thread::sleep(std::time::Duration::from_millis(20)),
            }
        }
        _ = EmptyClipboard();
        let r = SetClipboardData(CF_HDROP.0 as u32, Some(HANDLE(g.0)));
        _ = CloseClipboard();
        r.map(|_| ())
    }
}
