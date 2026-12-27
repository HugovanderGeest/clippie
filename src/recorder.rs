//! Records one game until it closes. Runs as its own process: when the game is done all memory is
//! free again, and if something goes wrong the game does not notice.
use clippie::audio::{Audio, Tracks, is_silent};
use clippie::capture::{Recording, Request, Snapshot};
use clippie::clock::{MS, SEC, now};
use clippie::popup::Popup;
use clippie::settings::{self, Settings, log};
use clippie::{clip, game, library, window};
use std::cell::{Cell, RefCell};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use windows::Win32::Foundation::*;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

const M_SAVED: u32 = WM_APP + 1;
const KEY: i32 = 1;

struct Recorder {
    game: HWND,
    name: String,
    settings: Settings,
    capture: Recording,
    audio: Audio,
    popup: Popup,
    busy: Arc<AtomicBool>,
    announced: bool,
}

thread_local! {
    static REC: RefCell<Option<Recorder>> = const { RefCell::new(None) };
    static WINDOW: Cell<HWND> = const { Cell::new(HWND(std::ptr::null_mut())) };
    static CODE: Cell<i32> = const { Cell::new(0) };
}

pub fn run(hwnd: isize) -> Result<()> {
    unsafe {
        let h = HWND(hwnd as _);
        let Some(path) = game::path_of(h) else { return Ok(()) };
        let mut t = [0u16; 256];
        let n = GetWindowTextW(h, &mut t).max(0) as usize;
        let mut pid = 0;
        GetWindowThreadProcessId(h, Some(&mut pid));
        let name = game::name_of(&path, &String::from_utf16_lossy(&t[..n]));
        MFStartup(MF_VERSION, MFSTARTUP_LITE)?;
        let settings = settings::load();
        let window = window::create_hidden(w!("ClippieRecorder"), proc)?;
        WINDOW.set(window);
        let request = Request {
            length: settings.seconds * SEC,
            height: settings.height,
            fps: settings.fps,
            motion_blur: settings.motion_blur,
            interpolate: settings.interpolate,
            bitrate: clip::video_budget(settings.max_mb, settings.seconds, settings.sound.bps()),
            via_screen: false,
        };
        let o = Recorder {
            audio: Audio::start(settings.sound, pid, settings.seconds + 6, &settings.microphone, log),
            capture: Recording::start(h, request, log),
            popup: Popup::new()?,
            game: h,
            name,
            settings,
            busy: Default::default(),
            announced: false,
        };
        REC.set(Some(o));
        SetWinEventHook(EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND, None, Some(in_front), 0, 0, WINEVENT_OUTOFCONTEXT);
        update_key();
        SetTimer(Some(window), 1, 1000, None);
        let mut m = MSG::default();
        while GetMessageW(&mut m, None, 0, 0).as_bool() {
            DispatchMessageW(&m);
        }
        // Still writing a clip? Finish that first.
        let o = REC.take();
        for _ in 0..200 {
            if !o.as_ref().is_some_and(|o| o.busy.load(Ordering::Acquire)) {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        drop(o);
        std::process::exit(CODE.get());
    }
}

extern "system" fn in_front(_: HWINEVENTHOOK, _: u32, _: HWND, _: i32, _: i32, _: u32, _: u32) {
    update_key();
}

/// The key is only ours while the game is in front; anywhere else F2 is just F2.
fn update_key() {
    let Some((h, key, name)) =
        REC.with(|o| o.try_borrow().ok()?.as_ref().map(|o| (o.game, o.settings.key, o.settings.key_name.clone())))
    else {
        return;
    };
    let v = WINDOW.get();
    unsafe {
        _ = UnregisterHotKey(Some(v), KEY);
        if GetForegroundWindow() == h && RegisterHotKey(Some(v), KEY, MOD_NOREPEAT, key).is_err() {
            log(format!("key {name} is taken by another program"));
            with_recorder(|o| {
                o.popup.show(o.game, &format!("{name} does not work"), "Another program already uses this key", false);
            });
        }
    }
}

fn with_recorder(f: impl FnOnce(&mut Recorder)) {
    REC.with(|o| {
        if let Ok(mut o) = o.try_borrow_mut()
            && let Some(o) = o.as_mut()
        {
            f(o);
        }
    });
}

/// What came of it.
struct Saved {
    seconds: i64,
    clips: usize,
    /// Of the largest clip.
    mb: f64,
}

fn save_clip(o: &mut Recorder) {
    if o.busy.swap(true, Ordering::AcqRel) {
        return;
    }
    let end = now();
    let (buffer, tracks, busy) = (o.capture.buffer.clone(), o.audio.tracks.clone(), o.busy.clone());
    let (settings, name) = (o.settings.clone(), o.name.clone());
    let v = WINDOW.get().0 as isize;
    std::thread::spawn(move || {
        // Wait a moment, so the picture and audio of right now are included.
        std::thread::sleep(Duration::from_millis(150));
        let bytes = clip::video_bytes(settings.max_mb, settings.seconds, settings.sound.bps());
        let video = buffer.lock().unwrap().grab(end - settings.seconds * SEC, bytes);
        let saved = write_clips(&video, end, &tracks, &settings, &name).inspect_err(|e| log(format!("clip failed: {e}"))).ok();
        busy.store(false, Ordering::Release);
        let p = Box::into_raw(Box::new(saved)) as usize;
        unsafe { _ = PostMessageW(Some(HWND(v as _)), M_SAVED, WPARAM(p), LPARAM(0)) };
    });
}

/// One clip, or two of the same moment with different sound.
fn write_clips(video: &Snapshot, end: i64, tracks: &Tracks, settings: &Settings, game: &str) -> Result<Saved> {
    let (Some(first), Some(last)) = (video.packets.first(), video.packets.last()) else {
        return Err(Error::new(E_FAIL, "no picture yet"));
    };
    let (from, to) = (first.time, (last.time + video.format.slot()).max(end));
    let (folder, name) = (settings.folder.join(game), library::new_name(game));
    std::fs::create_dir_all(&folder)?;
    let mut saved = Saved { seconds: (to - from + SEC / 2) / SEC, clips: 0, mb: 0.0 };
    // The first one last: then it is the newest, and the first you see in the clip window.
    for (n, (addition, parts)) in settings.sound.clips().iter().enumerate().rev() {
        let t = now();
        let sound = tracks.layers(parts, from, to);
        if n > 0 && is_silent(&sound[0].pcm) {
            log(format!("no clip{addition}: there was nothing to hear"));
            continue;
        }
        let target = folder.join(format!("{name}{addition}.mp4"));
        clip::write(&target, video, clip::Audio::Pcm(sound))?;
        let mb = library::megabytes(&target);
        (saved.clips, saved.mb) = (saved.clips + 1, saved.mb.max(mb));
        let (sec, ms) = ((to - from) as f64 / SEC as f64, (now() - t) / MS);
        log(format!("clip: {} ({sec:.1} s, {mb:.1} MB, {ms} ms)", target.display()));
    }
    Ok(saved)
}

fn show_result(o: &mut Recorder, saved: Option<Saved>) {
    let Some(Saved { seconds, clips, mb }) = saved else {
        return o.popup.show(o.game, "Could not save the clip", "See clippie.log for what went wrong", false);
    };
    let title = if clips == 1 { "Clip saved".into() } else { format!("{clips} clips saved") };
    let sub = match clip::needs_nitro(mb) {
        None => format!("{seconds} seconds, ready to share"),
        Some(nitro) => format!("{seconds} seconds, {mb:.0} MB: needs {nitro}"),
    };
    o.popup.show(o.game, &title, &sub, true);
}

extern "system" fn proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe {
        match m {
            WM_HOTKEY => with_recorder(save_clip),
            M_SAVED => {
                let saved = *Box::from_raw(w.0 as *mut Option<Saved>);
                with_recorder(|o| show_result(o, saved));
            }
            WM_TIMER => {
                let mut stop = false;
                with_recorder(|o| {
                    if !IsWindow(Some(o.game)).as_bool() {
                        stop = true;
                    } else if let Some(r) = o.capture.done() {
                        if let Err(e) = r {
                            log(format!("video stopped: {e}"));
                            CODE.set(3);
                        }
                        stop = true;
                    } else if !o.announced && o.capture.buffer.lock().unwrap().count() > 0 {
                        o.announced = true;
                        o.popup.show(
                            o.game,
                            &format!("{} to clip", o.settings.key_name),
                            &format!("Saves the last {} seconds", o.settings.seconds),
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
