//! Put a clip on the clipboard.
use std::path::Path;
use windows::Win32::Foundation::*;
use windows::Win32::System::DataExchange::*;
use windows::Win32::System::Memory::*;
use windows::Win32::System::Ole::CF_HDROP;
use windows::Win32::UI::Shell::*;
use windows::core::*;

/// Put a file on the clipboard, exactly like Ctrl+C in Explorer.
pub fn put(h: HWND, path: &Path) -> Result<()> {
    let text: Vec<u16> = path.to_string_lossy().encode_utf16().chain([0, 0]).collect();
    unsafe {
        let header = size_of::<DROPFILES>();
        let g = GlobalAlloc(GMEM_MOVEABLE, header + text.len() * 2)?;
        let p = GlobalLock(g) as *mut u8;
        let d = DROPFILES { pFiles: header as u32, fWide: true.into(), ..Default::default() };
        std::ptr::copy_nonoverlapping(&d as *const _ as *const u8, p, header);
        std::ptr::copy_nonoverlapping(text.as_ptr() as *const u8, p.add(header), text.len() * 2);
        _ = GlobalUnlock(g);
        // Another program can hold the clipboard for a moment.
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
