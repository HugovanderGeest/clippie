//! The settings window: everything in `settings.txt`, one row per setting.
//!
//! Every click is saved right away. It also says how big a clip will get, and warns when that is too
//! big for Discord without Nitro or too small to look good.
use crate::capture::{Format, target_size};
use crate::clip::{self, DISCORD};
use crate::draw::*;
use crate::settings::{self, Settings, log};
use crate::window::{self, Rect, SCALE, in_rect};
use crate::{audio, recording_changed};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

const CLASS: PCWSTR = w!("ClipperSettings");
const W: f32 = 740.0;
const H: f32 = 668.0;
const MARGIN: f32 = 40.0;
const ROW: f32 = 56.0;
const ITEM_H: f32 = 40.0;
/// Where the buttons start.
const X: f32 = 200.0;
const FULL: f32 = W - X - MARGIN;
const GAP: f32 = 8.0;
const FORECAST_Y: f32 = 28.0 + 5.0 * ROW;
/// Rows below the forecast start here.
const LOWER_Y: f32 = FORECAST_Y + 66.0;

#[derive(Clone, Copy, Debug, PartialEq)]
enum List {
    Extra,
    Never,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Action {
    Key,
    Seconds(i64),
    Height(u32),
    Fps(u32),
    Limit(f64),
    Microphone(&'static str),
    MicrophoneMenu,
    Folder,
    Add(List),
    Clear(List),
}

struct Item {
    rect: Rect,
    label: String,
    on: bool,
    action: Action,
}

struct Window {
    settings: Settings,
    /// Size of the screen, for the shape of the video.
    screen: (i32, i32),
    waiting_for_key: bool,
    changed: bool,
    error: Option<&'static str>,
}

thread_local!(static WINDOW: RefCell<Option<Window>> = const { RefCell::new(None) });

/// Buttons next to each other, over the full width.
fn buttons(y: f32, options: Vec<(String, bool, Action)>) -> impl Iterator<Item = Item> {
    let n = options.len() as f32;
    let w = (FULL - GAP * (n - 1.0)) / n;
    options.into_iter().enumerate().map(move |(i, (label, on, action))| Item {
        rect: (X + i as f32 * (w + GAP), y, w, ITEM_H),
        label,
        on,
        action,
    })
}

/// The usual choices, plus whatever else someone wrote in the file.
fn choices<T: PartialEq + PartialOrd + Copy>(usual: &[T], now: T) -> Vec<T> {
    let mut all = usual.to_vec();
    if !all.contains(&now) {
        all.push(now);
        all.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    }
    all
}

fn duration(seconds: i64) -> String {
    if seconds >= 60 && seconds % 60 == 0 { format!("{} min", seconds / 60) } else { format!("{seconds} sec") }
}

fn limit(mb: f64) -> String {
    match DISCORD.iter().find(|d| d.1 == mb) {
        Some((name, _)) => format!("{name}, {mb} MB"),
        None => format!("{mb} MB"),
    }
}

impl Window {
    fn items(&self) -> Vec<Item> {
        let s = &self.settings;
        let row = |n: usize| 28.0 + n as f32 * ROW;
        let lower = |n: usize| LOWER_Y + n as f32 * ROW;
        let key = if self.waiting_for_key { "Press a key".into() } else { s.key_name.clone() };
        let mut out = vec![Item { rect: (X, row(0), 120.0, ITEM_H), label: key, on: self.waiting_for_key, action: Action::Key }];

        let all = choices(&[15, 30, 60, 120], s.seconds).into_iter();
        out.extend(buttons(row(1), all.map(|v| (duration(v), v == s.seconds, Action::Seconds(v))).collect()));
        let all = choices(&[720, 1080, 1440], s.height).into_iter();
        out.extend(buttons(row(2), all.map(|v| (format!("{v}p"), v == s.height, Action::Height(v))).collect()));
        out.extend(buttons(row(3), [30, 60].map(|v| (format!("{v} fps"), v == s.fps, Action::Fps(v))).into()));
        let all = choices(&DISCORD.map(|d| d.1), s.max_mb).into_iter();
        out.extend(buttons(row(4), all.map(|v| (limit(v), v == s.max_mb, Action::Limit(v))).collect()));

        let is = |name: &str| s.microphone.eq_ignore_ascii_case(name);
        let other = !is("auto") && !is("off");
        out.extend(buttons(
            lower(0),
            vec![
                ("Automatic".into(), is("auto"), Action::Microphone("auto")),
                ("Off".into(), is("off"), Action::Microphone("off")),
                (if other { s.microphone.clone() } else { "Choose".into() }, other, Action::MicrophoneMenu),
            ],
        ));
        let right = |y: f32, from_right: f32, w: f32, label: &str, action: Action| Item {
            rect: (W - MARGIN - from_right - w, y, w, ITEM_H),
            label: label.into(),
            on: false,
            action,
        };
        out.push(right(lower(1), 0.0, 100.0, "Change", Action::Folder));
        for (n, list) in [(2, List::Extra), (3, List::Never)] {
            out.push(right(lower(n), 0.0, 100.0, "Add", Action::Add(list)));
            if !self.list(list).is_empty() {
                out.push(right(lower(n), 100.0 + GAP, 76.0, "Clear", Action::Clear(list)));
            }
        }
        out
    }

    fn list(&self, list: List) -> &Vec<String> {
        match list {
            List::Extra => &self.settings.extra,
            List::Never => &self.settings.never,
        }
    }

    /// How big a clip gets and what that means, and whether it is a warning.
    fn forecast(&self) -> [(String, bool); 2] {
        let s = &self.settings;
        let (width, height) = target_size(self.screen.0, self.screen.1, s.height);
        let f = clip::forecast(s.max_mb, s.seconds, Format { width, height, fps: s.fps, bitrate: 0 });
        let size = match clip::needs_nitro(f.mb) {
            None => (format!("About {:.0} MB per clip. Fits in Discord without Nitro.", f.mb), false),
            Some("Nitro") => (format!("About {:.0} MB per clip. Too big for Discord without full Nitro.", f.mb), true),
            Some(_) => (format!("About {:.0} MB per clip. Too big for Discord without Nitro.", f.mb), true),
        };
        let quality = if f.blurry {
            (format!("Blurry in fast scenes. Try {}.", self.sharper().join(" or ")), true)
        } else {
            (format!("{width}x{height} on this screen, sharp enough for fast scenes."), false)
        };
        [size, quality]
    }

    /// What helps against a blurry picture.
    fn sharper(&self) -> Vec<&'static str> {
        let s = &self.settings;
        let tips = [
            (s.height > 720, "720p"),
            (s.fps > 30, "30 fps"),
            (s.seconds > 15, "a shorter clip"),
            (s.max_mb < DISCORD[0].1, "a higher limit"),
        ];
        tips.into_iter().filter(|t| t.0).map(|t| t.1).take(2).collect()
    }

    fn change(&mut self, f: impl FnOnce(&mut Settings)) {
        let before = self.settings.clone();
        f(&mut self.settings);
        self.waiting_for_key = false;
        self.error = None;
        if self.settings == before {
            return;
        }
        self.changed = true;
        if let Err(e) = self.settings.save() {
            log(format!("could not save settings: {e}"));
            self.error = Some("Could not save settings.txt");
        }
    }

    fn draw(&self, dc: HDC, w: i32, h: i32) {
        let v = Canvas::new(dc, w, h, SCALE.get());
        v.fill(0.0, 0.0, W + 1.0, H + 1.0, BACK);
        let label = |y: f32, t: &str| v.text(t, (MARGIN, y, X - MARGIN - GAP, ITEM_H), 16.0, Font::Regular, TEXT, Align::Left);
        for (n, t) in ["Clip key", "Clip length", "Resolution", "Frame rate", "Discord limit"].into_iter().enumerate() {
            label(28.0 + n as f32 * ROW, t);
        }
        for (n, t) in ["Microphone", "Save clips in", "Also record", "Never record"].into_iter().enumerate() {
            label(LOWER_Y + n as f32 * ROW, t);
        }
        for i in self.items() {
            let r = i.rect;
            v.fill(r.0, r.1, r.2, r.3, if i.on { ACCENT } else { SURFACE });
            let inner = (r.0 + 8.0, r.1, r.2 - 16.0, r.3);
            v.text(&i.label, inner, 15.0, Font::Bold, if i.on { WHITE } else { TEXT }, Align::Center);
        }
        let hint = "F1 to F24, Insert, Home, End, PageUp, PageDown or Pause";
        v.text(hint, (X + 136.0, 28.0, FULL - 136.0, ITEM_H), 14.0, Font::Regular, MUTED, Align::Left);

        for (n, (t, warning)) in self.forecast().into_iter().enumerate() {
            let y = FORECAST_Y - 6.0 + n as f32 * 24.0;
            v.text(&t, (X, y, FULL, 24.0), 15.0, Font::Regular, if warning { WARNING } else { MUTED }, Align::Left);
        }
        let value = |n: f32, t: &str, w: f32| {
            v.text(t, (X, LOWER_Y + n * ROW, w, ITEM_H), 15.0, Font::Regular, MUTED, Align::Left);
        };
        value(1.0, &self.settings.folder.display().to_string(), FULL - 116.0);
        for (n, list, empty) in
            [(2.0, List::Extra, "Games Clipper does not recognize"), (3.0, List::Never, "Programs to leave alone")]
        {
            let names = self.list(list);
            if names.is_empty() {
                value(n, empty, FULL - 116.0);
            } else {
                value(n, &names.join(", "), FULL - 116.0 - 84.0);
            }
        }
        let foot = (MARGIN, H - 50.0, W - 2.0 * MARGIN, 24.0);
        match self.error {
            Some(e) => v.text(e, foot, 14.0, Font::Regular, WARNING, Align::Left),
            None => v.text(
                "Saved right away. Counts as soon as you go back to your game.",
                foot,
                14.0,
                Font::Regular,
                MUTED,
                Align::Left,
            ),
        }
        v.done();
    }
}

fn with_window<T>(f: impl FnOnce(&mut Window) -> T) -> Option<T> {
    WINDOW.with(|w| w.try_borrow_mut().ok()?.as_mut().map(f))
}

/// The Windows dialog to pick a folder or a program.
fn pick(h: HWND, folder: bool, start: &Path) -> Option<PathBuf> {
    unsafe {
        let d: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        if folder {
            d.SetOptions(d.GetOptions().ok()? | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM).ok()?;
        } else {
            _ = d.SetFileTypes(&[COMDLG_FILTERSPEC { pszName: w!("Programs"), pszSpec: w!("*.exe") }]);
        }
        if let Ok(i) = SHCreateItemFromParsingName::<_, _, IShellItem>(&HSTRING::from(start), None) {
            _ = d.SetFolder(&i);
        }
        d.Show(Some(h)).ok()?;
        let name = d.GetResult().ok()?.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let path = name.to_string().ok().map(PathBuf::from);
        CoTaskMemFree(Some(name.0 as _));
        path
    }
}

/// Can we put clips here?
fn writable(folder: &Path) -> bool {
    let test = folder.join("clipper-test.tmp");
    let ok = std::fs::write(&test, "").is_ok();
    _ = std::fs::remove_file(test);
    ok
}

fn microphone_menu(h: HWND) -> Option<String> {
    let names = audio::microphones();
    unsafe {
        let m = CreatePopupMenu().ok()?;
        for (i, n) in names.iter().enumerate() {
            _ = AppendMenuW(m, MF_STRING, i + 1, &HSTRING::from(n));
        }
        if names.is_empty() {
            _ = AppendMenuW(m, MF_STRING | MF_GRAYED, 0, w!("No microphone found"));
        }
        let mut p = POINT::default();
        _ = GetCursorPos(&mut p);
        let k = TrackPopupMenu(m, TPM_RETURNCMD, p.x, p.y, None, h, None).0 as usize;
        _ = DestroyMenu(m);
        names.into_iter().nth(k.checked_sub(1)?)
    }
}

/// Dialogs and menus run outside `with_window`: the window has to be able to paint meanwhile.
fn act(h: HWND, action: Action) {
    let change = |f: &dyn Fn(&mut Settings)| _ = with_window(|w| w.change(f));
    match action {
        Action::Key => _ = with_window(|w| w.waiting_for_key = !w.waiting_for_key),
        Action::Seconds(v) => change(&|s| s.seconds = v),
        Action::Height(v) => change(&|s| s.height = v),
        Action::Fps(v) => change(&|s| s.fps = v),
        Action::Limit(v) => change(&|s| s.max_mb = v),
        Action::Microphone(v) => change(&|s| s.microphone = v.into()),
        Action::MicrophoneMenu => {
            if let Some(name) = microphone_menu(h) {
                change(&|s| s.microphone = name.clone());
            }
        }
        Action::Folder => {
            let now = with_window(|w| w.settings.folder.clone()).unwrap_or_default();
            match pick(h, true, &now) {
                Some(p) if writable(&p) => change(&|s| s.folder = p.clone()),
                Some(_) => _ = with_window(|w| w.error = Some("Clipper is not allowed to save in that folder")),
                None => {}
            }
        }
        Action::Add(list) => {
            let Some(p) = pick(h, false, Path::new("")) else { return };
            let name = p.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
            change(&|s| {
                s.extra.retain(|n| *n != name);
                s.never.retain(|n| *n != name);
                if list == List::Extra { &mut s.extra } else { &mut s.never }.push(name.clone());
            });
        }
        Action::Clear(list) => change(&|s| if list == List::Extra { &mut s.extra } else { &mut s.never }.clear()),
    }
}

/// Tell the watcher, so the game that is running gets recorded with the new settings.
fn pass_on() {
    if with_window(|w| std::mem::take(&mut w.changed)) == Some(true) {
        recording_changed();
    }
}

extern "system" fn proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe {
        match m {
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let dc = BeginPaint(h, &mut ps);
                let mut r = RECT::default();
                _ = GetClientRect(h, &mut r);
                with_window(|w| w.draw(dc, r.right, r.bottom));
                _ = EndPaint(h, &ps);
            }
            WM_ERASEBKGND => return LRESULT(1),
            WM_LBUTTONDOWN => {
                let p = window::point(l);
                let hit = with_window(|w| w.items().into_iter().find(|i| in_rect(p, i.rect)).map(|i| i.action)).flatten();
                match hit {
                    Some(a) => act(h, a),
                    None => _ = with_window(|w| w.waiting_for_key = false),
                }
                window::repaint(h);
            }
            WM_KEYDOWN | WM_SYSKEYDOWN => {
                let code = w.0 as u32;
                if with_window(|w| w.waiting_for_key) == Some(true) {
                    if let Some(name) = settings::key_name(code) {
                        with_window(|w| w.change(|s| (s.key, s.key_name) = (code, name)));
                    } else if code == VK_ESCAPE.0 as u32 {
                        with_window(|w| w.waiting_for_key = false);
                    }
                    window::repaint(h);
                } else if code == VK_ESCAPE.0 as u32 {
                    _ = DestroyWindow(h);
                } else if m == WM_SYSKEYDOWN {
                    return DefWindowProcW(h, m, w, l);
                }
            }
            WM_SETCURSOR if l.0 & 0xffff == HTCLIENT as isize => {
                let p = window::cursor(h);
                let hand = with_window(|w| w.items().iter().any(|i| in_rect(p, i.rect))) == Some(true);
                SetCursor(LoadCursorW(None, if hand { IDC_HAND } else { IDC_ARROW }).ok());
                return LRESULT(1);
            }
            WM_DPICHANGED => {
                window::dpi_changed(h, w, l);
                window::resize(h, W, H);
                window::repaint(h);
            }
            WM_ACTIVATE if w.0 & 0xffff == 0 => pass_on(),
            WM_DESTROY => {
                pass_on();
                PostQuitMessage(0);
            }
            _ => return DefWindowProcW(h, m, w, l),
        }
    }
    LRESULT(0)
}

pub fn run() -> Result<()> {
    if window::show_existing(CLASS) {
        return Ok(());
    }
    let _sta = init_sta()?;
    window::dark_menus();
    let h = window::create(CLASS, w!("Clipper settings"), proc)?;
    let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    unsafe { _ = GetMonitorInfoW(MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST), &mut mi) };
    let r = mi.rcMonitor;
    WINDOW.set(Some(Window {
        settings: settings::load(),
        screen: (r.right - r.left, r.bottom - r.top),
        waiting_for_key: false,
        changed: false,
        error: None,
    }));
    window::resize(h, W, H);
    window::show_centered(h);
    window::handle_messages();
    Ok(())
}

#[cfg(test)]
mod test {
    use super::*;
    fn window(text: impl FnOnce(&mut Settings)) -> Window {
        let mut settings = settings::defaults();
        text(&mut settings);
        Window { settings, screen: (1920, 1080), waiting_for_key: false, changed: false, error: None }
    }
    #[test]
    fn warns_when_it_does_not_fit_without_nitro() {
        let [size, quality] = window(|_| {}).forecast();
        assert!(!size.1 && !quality.1, "{size:?} {quality:?}");
        let [size, quality] = window(|s| (s.height, s.max_mb) = (1080, 500.0)).forecast();
        assert!(size.1 && !quality.1, "{size:?} {quality:?}");
        let [size, quality] = window(|s| s.height = 1080).forecast();
        assert!(!size.1 && quality.1, "{size:?} {quality:?}");
        assert_eq!(quality.0, "Blurry in fast scenes. Try 720p or 30 fps.");
    }
    #[test]
    fn exactly_one_choice_is_on_and_nothing_overlaps() {
        for w in [window(|_| {}), window(|s| (s.seconds, s.height, s.max_mb) = (45, 900, 100.0))] {
            let items = w.items();
            let on = |f: fn(&Action) -> bool| items.iter().filter(|i| i.on && f(&i.action)).count();
            assert_eq!(on(|a| matches!(a, Action::Seconds(_))), 1);
            assert_eq!(on(|a| matches!(a, Action::Height(_))), 1);
            assert_eq!(on(|a| matches!(a, Action::Limit(_))), 1);
            for (n, a) in items.iter().enumerate() {
                assert!(a.rect.0 >= X && a.rect.0 + a.rect.2 <= W - MARGIN + 0.1, "{:?}", a.action);
                for b in &items[n + 1..] {
                    let (a, b) = (a.rect, b.rect);
                    assert!(a.0 + a.2 <= b.0 || b.0 + b.2 <= a.0 || a.1 + a.3 <= b.1 || b.1 + b.3 <= a.1);
                }
            }
        }
    }
}
