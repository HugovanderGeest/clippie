//! The watcher. Does nothing until Windows reports that another window is in front.
use clippie::game::{Verdict, judge};
use clippie::pages::{self, Page};
use clippie::settings::{self, Settings, log};
use clippie::{M_SETTINGS, library, trash, window};
use std::cell::RefCell;
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::process::Command;
use std::time::{Duration, Instant, SystemTime};
use windows::Win32::Foundation::*;
use windows::Win32::System::JobObjects::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

const LOOK: usize = 1;
const M_ICON: u32 = WM_APP + 1;
const M_DONE: u32 = WM_APP + 2;
const TRIMMER: usize = 10;
const FOLDER: usize = 11;
const SETTINGS: usize = 12;
const STOP: usize = 13;

struct Watcher {
    window: HWND,
    job: HANDLE,
    /// The game window that is being recorded now.
    game: Option<HWND>,
    /// How often recording this window failed, and when.
    failures: (isize, u32, Instant),
}

thread_local!(static W: RefCell<Option<Watcher>> = const { RefCell::new(None) });

pub fn run() -> Result<()> {
    unsafe {
        let _slot = CreateMutexW(None, false, w!("ClippieWatcher"))?;
        if GetLastError() == ERROR_ALREADY_EXISTS {
            // Already running; whoever double-clicks then wants to see their clips.
            return pages::run(Page::Clips, None);
        }
        let h = window::create_hidden(w!("ClippieWatcher"), proc)?;
        // When the watcher stops, the recording stops too.
        let job = CreateJobObjectW(None, None)?;
        let mut j = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        j.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        _ = SetInformationJobObject(job, JobObjectExtendedLimitInformation, &j as *const _ as _, size_of_val(&j) as u32);
        W.set(Some(Watcher { window: h, job, game: None, failures: (0, 0, Instant::now()) }));
        let s = settings::load();
        log(format!("watcher started, key {}, clips in {}", s.key_name, s.folder.display()));
        clean_up();
        window::dark_menus();
        icon(h, NIM_ADD);
        SetWinEventHook(
            EVENT_SYSTEM_FOREGROUND,
            EVENT_SYSTEM_FOREGROUND,
            None,
            Some(in_front),
            0,
            0,
            WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
        );
        SetTimer(Some(h), LOOK, 500, None);
        let mut m = MSG::default();
        while GetMessageW(&mut m, None, 0, 0).as_bool() {
            DispatchMessageW(&m);
        }
        icon(h, NIM_DELETE);
        Ok(())
    }
}

/// Windows reports another window in front. Give the game a moment to settle.
extern "system" fn in_front(_: HWINEVENTHOOK, _: u32, _: HWND, _: i32, _: i32, _: u32, _: u32) {
    if let Some(h) = W.with_borrow(|w| w.as_ref().map(|w| w.window)) {
        unsafe { SetTimer(Some(h), LOOK, 1200, None) };
    }
}

fn icon(h: HWND, what: NOTIFY_ICON_MESSAGE) {
    unsafe {
        let mut d = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: h,
            uID: 1,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
            uCallbackMessage: M_ICON,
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
        for (target, c) in d.szTip.iter_mut().zip("Clippie :) Click to see your clips\0".encode_utf16()) {
            *target = c;
        }
        _ = Shell_NotifyIconW(what, &d);
    }
}

fn start(arguments: &[&str]) -> std::io::Result<std::process::Child> {
    Command::new(std::env::current_exe()?).args(arguments).creation_flags(CREATE_NO_WINDOW.0).spawn()
}

/// Returns whether there was one. It tells us when it is done.
fn stop_recorder() -> bool {
    unsafe {
        FindWindowW(w!("ClippieRecorder"), None).is_ok_and(|h| PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0)).is_ok())
    }
}

/// Throw away what is too old. In the background, because the Recycle Bin can take its time.
fn clean_up() {
    std::thread::spawn(|| {
        trash::clean_up();
        let Ok(_sta) = init_sta() else { return };
        let s = settings::load();
        for p in library::old_clips(&s.folder, s.delete_after_days, SystemTime::now()) {
            let result = if trash::recycle(&p) { "to the Recycle Bin" } else { "could not throw away" };
            log(format!("older than {} days, {result}: {}", s.delete_after_days, p.display()));
        }
    });
}

fn look(w: &mut Watcher) {
    let settings: Settings = settings::load();
    unsafe {
        _ = KillTimer(Some(w.window), LOOK);
        let h = GetForegroundWindow();
        if w.game == Some(h) {
            return;
        }
        let game = match judge(h, &settings) {
            Verdict::No => return,
            Verdict::Later => {
                SetTimer(Some(w.window), LOOK, 3000, None);
                return;
            }
            Verdict::Yes(game) => game,
        };
        if w.failures.0 == h.0 as isize && w.failures.1 >= 3 && w.failures.2.elapsed() < Duration::from_secs(300) {
            return; // Failed three times in a row: don't keep trying forever.
        }
        if w.game.is_some() {
            // Another game: let the old recording stop cleanly, after that we get back here.
            if stop_recorder() {
                return;
            }
        }
        match start(&["--record", &(h.0 as isize).to_string()]) {
            Ok(mut child) => {
                clean_up();
                log(format!("game found: {} ({})", game.name, game.exe));
                _ = AssignProcessToJobObject(w.job, HANDLE(child.as_raw_handle()));
                w.game = Some(h);
                let v = w.window.0 as isize;
                std::thread::spawn(move || {
                    let ok = child.wait().is_ok_and(|s| s.success());
                    _ = PostMessageW(Some(HWND(v as _)), M_DONE, WPARAM(ok as usize), LPARAM(0));
                });
            }
            Err(e) => log(format!("could not start recording: {e}")),
        }
    }
}

fn menu(h: HWND) {
    unsafe {
        let Ok(m) = CreatePopupMenu() else { return };
        for (id, t) in [(TRIMMER, w!("View and trim clips")), (FOLDER, w!("Open clips folder")), (SETTINGS, w!("Settings"))] {
            _ = AppendMenuW(m, MF_STRING, id, t);
        }
        _ = AppendMenuW(m, MF_SEPARATOR, 0, None);
        _ = AppendMenuW(m, MF_STRING, STOP, w!("Quit Clippie :)"));
        let mut p = POINT::default();
        _ = GetCursorPos(&mut p);
        _ = SetForegroundWindow(h);
        let k = TrackPopupMenu(m, TPM_RETURNCMD | TPM_RIGHTBUTTON, p.x, p.y, None, h, None).0 as usize;
        _ = DestroyMenu(m);
        choose(h, k);
    }
}

fn choose(h: HWND, k: usize) {
    let open = |path: &std::path::Path| unsafe {
        ShellExecuteW(None, w!("open"), &HSTRING::from(path), None, None, SW_SHOWNORMAL);
    };
    match k {
        TRIMMER => _ = start(&["--trim"]),
        FOLDER => {
            let folder = settings::load().folder;
            _ = std::fs::create_dir_all(&folder);
            open(&folder);
        }
        SETTINGS => _ = start(&["--settings"]),
        STOP => unsafe { _ = DestroyWindow(h) },
        _ => {}
    }
}

extern "system" fn proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    thread_local!(static TASKBAR: u32 = unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) });
    let with_watcher = |f: &mut dyn FnMut(&mut Watcher)| {
        W.with(|c| {
            if let Ok(mut c) = c.try_borrow_mut()
                && let Some(c) = c.as_mut()
            {
                f(c);
            }
        });
    };
    unsafe {
        match m {
            WM_TIMER => with_watcher(&mut look),
            M_DONE => {
                let ok = w.0 == 1;
                with_watcher(&mut |w| {
                    let was = w.game.take().map_or(0, |h| h.0 as isize);
                    log(if ok { "recording stopped" } else { "recording crashed" });
                    if !ok {
                        let n = if w.failures.0 == was { w.failures.1 + 1 } else { 1 };
                        w.failures = (was, n, Instant::now());
                    }
                    SetTimer(Some(w.window), LOOK, if ok { 500 } else { 3000 }, None);
                });
            }
            // The recording starts again with the new settings once the game is back in front.
            M_SETTINGS => {
                clean_up();
                if w.0 == 1 && stop_recorder() {
                    log("settings changed, starting the recording again");
                }
            }
            M_ICON => match l.0 as u32 {
                WM_LBUTTONUP => choose(h, TRIMMER),
                WM_RBUTTONUP => menu(h),
                _ => {}
            },
            WM_DESTROY => PostQuitMessage(0),
            _ if m == TASKBAR.with(|t| *t) => icon(h, NIM_ADD), // Explorer was restarted
            _ => return DefWindowProcW(h, m, w, l),
        }
    }
    LRESULT(0)
}
