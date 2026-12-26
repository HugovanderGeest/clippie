//! The settings window: everything in `settings.txt`. On the left what the video looks like, on the
//! right what goes in it and where it ends up.
//!
//! Every click is saved right away. It also says how big a clip will get, and warns when that is too
//! big for Discord without Nitro or too small to look good.
use crate::audio::{self, Sound};
use crate::capture::{Format, target_size};
use crate::clip::{self, DISCORD};
use crate::draw::*;
use crate::settings::{self, Settings, log};
use crate::window::{self, Rect, SCALE, in_rect};
use crate::{game, library, settings_changed};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::time::SystemTime;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree};
use windows::Win32::UI::Controls::Dialogs::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

const CLASS: PCWSTR = w!("ClipperSettings");
const MARGIN: f32 = 40.0;
const GAP: f32 = 8.0;
/// Two columns, this wide.
const COLUMN: f32 = 500.0;
const LEFT: f32 = MARGIN;
const RIGHT: f32 = LEFT + COLUMN + 56.0;
const W: f32 = RIGHT + COLUMN + MARGIN;

/// A setting is a name with the buttons below it.
const NAME_H: f32 = 26.0;
const BUTTON_H: f32 = 40.0;
const ROW: f32 = NAME_H + BUTTON_H + 16.0;
/// Or a name, the value below it and a button on the right.
const VALUE_ROW: f32 = 64.0;
/// A line of explanation below the buttons.
const HINT_H: f32 = 24.0;

const KEY_Y: f32 = 24.0;
const LENGTH_Y: f32 = KEY_Y + ROW;
const HEIGHT_Y: f32 = LENGTH_Y + ROW;
const FPS_Y: f32 = HEIGHT_Y + ROW;
const LIMIT_Y: f32 = FPS_Y + ROW;
const COLOR_Y: f32 = LIMIT_Y + ROW + 2.0 * HINT_H;

const SOUND_Y: f32 = KEY_Y;
const MICROPHONE_Y: f32 = SOUND_Y + ROW + HINT_H;
const FOLDER_Y: f32 = MICROPHONE_Y + ROW;
const DELETE_Y: f32 = FOLDER_Y + VALUE_ROW;
const EXTRA_Y: f32 = DELETE_Y + ROW + HINT_H;
const NEVER_Y: f32 = EXTRA_Y + VALUE_ROW;

const FOOT_Y: f32 = COLOR_Y + ROW;
const H: f32 = FOOT_Y + 44.0;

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
    Color(u32),
    OtherColor,
    Sound(Sound),
    Microphone(&'static str),
    MicrophoneMenu,
    Folder,
    DeleteAfter(u32),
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
    /// What the watcher knows about.
    passed_on: Settings,
    /// Size of the screen, for the shape of the video.
    screen: (i32, i32),
    /// How many clips are too old with these settings.
    old_clips: usize,
    waiting_for_key: bool,
    error: Option<&'static str>,
}

thread_local!(static WINDOW: RefCell<Option<Window>> = const { RefCell::new(None) });

/// Buttons next to each other, over the full width of a column. A longer label gets a wider button if
/// they would not fit otherwise.
fn buttons(x: f32, y: f32, options: Vec<(String, bool, Action)>) -> Vec<Item> {
    let room = COLUMN - GAP * (options.len() - 1) as f32;
    let longest = options.iter().map(|o| o.0.chars().count()).max().unwrap_or(0) as f32;
    let even = longest * 9.0 + 16.0 < room / options.len() as f32;
    let share = |label: &str| if even { 1.0 } else { label.chars().count() as f32 + 5.0 };
    let total: f32 = options.iter().map(|o| share(&o.0)).sum();
    let mut x = x;
    let place = |(label, on, action): (String, bool, Action)| {
        let rect = (x, y + NAME_H, room * share(&label) / total, BUTTON_H);
        x += rect.2 + GAP;
        Item { rect, label, on, action }
    };
    options.into_iter().map(place).collect()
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

fn sound_name(sound: Sound) -> &'static str {
    match sound {
        Sound::Everything => "Everything",
        Sound::Game => "Game",
        Sound::GameAndDiscord => "Game + Discord",
        Sound::Discord => "Discord",
        Sound::TwoClips => "Two clips",
    }
}

fn days(n: u32) -> String {
    match n {
        0 => "Never".into(),
        1 => "1 day".into(),
        n => format!("{n} days"),
    }
}

impl Window {
    fn new(settings: Settings, screen: (i32, i32)) -> Self {
        let mut w = Self { passed_on: settings.clone(), settings, screen, old_clips: 0, waiting_for_key: false, error: None };
        w.settings_are_in();
        w
    }

    /// Work out what follows from the settings.
    fn settings_are_in(&mut self) {
        set_color(self.settings.color);
        let s = &self.settings;
        self.old_clips = library::old_clips(&s.folder, s.delete_after_days, SystemTime::now()).len();
    }

    fn items(&self) -> Vec<Item> {
        let s = &self.settings;
        let key = if self.waiting_for_key { "Press a key".into() } else { s.key_name.clone() };
        let rect = (LEFT, KEY_Y + NAME_H, 120.0, BUTTON_H);
        let mut out = vec![Item { rect, label: key, on: self.waiting_for_key, action: Action::Key }];

        let all = choices(&[15, 30, 60, 120], s.seconds).into_iter();
        out.extend(buttons(LEFT, LENGTH_Y, all.map(|v| (duration(v), v == s.seconds, Action::Seconds(v))).collect()));
        let all = choices(&[720, 1080, 1440], s.height).into_iter();
        out.extend(buttons(LEFT, HEIGHT_Y, all.map(|v| (format!("{v}p"), v == s.height, Action::Height(v))).collect()));
        out.extend(buttons(LEFT, FPS_Y, [30, 60].map(|v| (format!("{v} fps"), v == s.fps, Action::Fps(v))).into()));
        let all = choices(&DISCORD.map(|d| d.1), s.max_mb).into_iter();
        out.extend(buttons(LEFT, LIMIT_Y, all.map(|v| (limit(v), v == s.max_mb, Action::Limit(v))).collect()));
        let mut colors: Vec<_> = COLORS.map(|(_, v)| (String::new(), v == s.color, Action::Color(v))).into();
        colors.push(("Other".into(), colors.iter().all(|c| !c.1), Action::OtherColor));
        out.extend(buttons(LEFT, COLOR_Y, colors));

        let all = Sound::ALL.into_iter().map(|(v, _)| (sound_name(v).into(), v == s.sound, Action::Sound(v)));
        out.extend(buttons(RIGHT, SOUND_Y, all.collect()));
        let is = |name: &str| s.microphone.eq_ignore_ascii_case(name);
        let other = !is("auto") && !is("off");
        out.extend(buttons(
            RIGHT,
            MICROPHONE_Y,
            vec![
                ("Automatic".into(), is("auto"), Action::Microphone("auto")),
                ("Off".into(), is("off"), Action::Microphone("off")),
                (if other { s.microphone.clone() } else { "Choose".into() }, other, Action::MicrophoneMenu),
            ],
        ));
        let all = choices(&[0, 7, 30, 90], s.delete_after_days).into_iter();
        out.extend(buttons(RIGHT, DELETE_Y, all.map(|v| (days(v), v == s.delete_after_days, Action::DeleteAfter(v))).collect()));

        let right = |y: f32, from_right: f32, w: f32, label: &str, action: Action| Item {
            rect: (RIGHT + COLUMN - from_right - w, y + 6.0, w, BUTTON_H),
            label: label.into(),
            on: false,
            action,
        };
        out.push(right(FOLDER_Y, 0.0, 100.0, "Change", Action::Folder));
        for (y, list) in [(EXTRA_Y, List::Extra), (NEVER_Y, List::Never)] {
            out.push(right(y, 0.0, 100.0, "Add", Action::Add(list)));
            if !self.list(list).is_empty() {
                out.push(right(y, 100.0 + GAP, 76.0, "Clear", Action::Clear(list)));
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

    /// What you will hear.
    fn sound_hint(&self) -> String {
        let and_you = if self.settings.microphone.eq_ignore_ascii_case("off") { "" } else { " and your microphone" };
        match self.settings.sound {
            Sound::Everything => format!("Everything your PC plays{and_you}."),
            Sound::Game => "Only the game. No voices, no music, no microphone.".into(),
            Sound::GameAndDiscord => format!("The game, Discord{and_you}. No music.").replace(", Discord.", " and Discord."),
            Sound::Discord => format!("Only Discord{and_you}."),
            Sound::TwoClips => format!("One clip with the game, one with Discord{and_you}."),
        }
    }

    /// What happens to old clips, and whether that is happening right now.
    fn delete_hint(&self) -> (String, bool) {
        match (self.settings.delete_after_days, self.old_clips) {
            (0, _) => ("Clips stay until you delete them yourself.".into(), false),
            (_, 0) => ("Then they go to the Recycle Bin. Rename a clip to keep it.".into(), false),
            (_, 1) => ("1 clip goes to the Recycle Bin now. Rename a clip to keep it.".into(), true),
            (_, n) => (format!("{n} clips go to the Recycle Bin now. Rename a clip to keep it."), true),
        }
    }

    fn change(&mut self, f: impl FnOnce(&mut Settings)) {
        let before = self.settings.clone();
        f(&mut self.settings);
        self.waiting_for_key = false;
        self.error = None;
        if self.settings == before {
            return;
        }
        if let Err(e) = self.settings.save() {
            log(format!("could not save settings: {e}"));
            self.error = Some("Could not save settings.txt");
        }
        self.settings_are_in();
    }

    /// Someone may have changed the file by hand.
    fn read_again(&mut self) {
        let s = settings::load();
        if s != self.settings && self.error.is_none() {
            self.settings = s;
        }
        self.settings_are_in();
    }

    /// Tell the watcher, so the game that is running gets recorded with the new settings.
    fn pass_on(&mut self) {
        if self.settings != self.passed_on {
            settings_changed(!self.settings.records_like(&self.passed_on));
            self.passed_on = self.settings.clone();
        }
    }

    fn draw(&self, dc: HDC, w: i32, h: i32) {
        let (v, p) = (Canvas::new(dc, w, h, SCALE.get()), palette());
        v.fill(0.0, 0.0, W + 1.0, H + 1.0, p.back);
        let line = |t: &str, x: f32, y: f32, w: f32, rgb: u32| {
            v.text(t, (x, y, w, HINT_H), 15.0, Font::Regular, rgb, Align::Left);
        };
        for (t, x, y) in [
            ("Clip key", LEFT, KEY_Y),
            ("Clip length", LEFT, LENGTH_Y),
            ("Resolution", LEFT, HEIGHT_Y),
            ("Frame rate", LEFT, FPS_Y),
            ("Discord limit", LEFT, LIMIT_Y),
            ("Color", LEFT, COLOR_Y),
            ("Sound", RIGHT, SOUND_Y),
            ("Microphone", RIGHT, MICROPHONE_Y),
            ("Save clips in", RIGHT, FOLDER_Y),
            ("Delete clips after", RIGHT, DELETE_Y),
            ("Also record", RIGHT, EXTRA_Y),
            ("Never record", RIGHT, NEVER_Y),
        ] {
            line(t, x, y, COLUMN, p.text);
        }
        for i in self.items() {
            let r = i.rect;
            let (back, front) = if i.on { (p.accent, p.on_accent) } else { (p.surface, p.text) };
            v.fill(r.0, r.1, r.2, r.3, back);
            if let Action::Color(rgb) = i.action {
                // The one you picked looks just like the window, so it keeps an edge.
                let edge = if i.on { 3.0 } else { 0.0 };
                v.fill(r.0 + edge, r.1 + edge, r.2 - 2.0 * edge, r.3 - 2.0 * edge, rgb);
                if i.on {
                    v.text("\u{e73e}", r, 18.0, Font::Icon, text_on(rgb), Align::Center);
                }
            }
            v.text(&i.label, (r.0 + 6.0, r.1, r.2 - 12.0, r.3), 15.0, Font::Bold, front, Align::Center);
        }

        // Below or next to the buttons: what it means.
        let below = |y: f32| y + NAME_H + BUTTON_H + 4.0;
        let tone = |warning: bool| if warning { p.warning } else { p.muted };
        let hint = "Any F key, Insert, Home, End, PageUp, PageDown, Pause";
        v.text(hint, (LEFT + 136.0, KEY_Y + NAME_H, COLUMN - 136.0, BUTTON_H), 14.0, Font::Regular, p.muted, Align::Left);
        for (n, (t, warning)) in self.forecast().into_iter().enumerate() {
            line(&t, LEFT, below(LIMIT_Y) + n as f32 * HINT_H, COLUMN, tone(warning));
        }
        line(&self.sound_hint(), RIGHT, below(SOUND_Y), COLUMN, p.muted);
        let (t, warning) = self.delete_hint();
        line(&t, RIGHT, below(DELETE_Y), COLUMN, tone(warning));
        line(&self.settings.folder.display().to_string(), RIGHT, FOLDER_Y + HINT_H, COLUMN - 116.0, p.muted);
        for (y, list, empty) in
            [(EXTRA_Y, List::Extra, "Games Clipper does not recognize"), (NEVER_Y, List::Never, "Programs to leave alone")]
        {
            match self.list(list).join(", ") {
                names if names.is_empty() => line(empty, RIGHT, y + HINT_H, COLUMN - 116.0, p.muted),
                names => line(&names, RIGHT, y + HINT_H, COLUMN - 200.0, p.muted),
            }
        }
        match self.error {
            Some(e) => line(e, LEFT, FOOT_Y, W - 2.0 * MARGIN, p.warning),
            None => {
                line("Saved right away. Counts as soon as you go back to your game.", LEFT, FOOT_Y, W - 2.0 * MARGIN, p.muted)
            }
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

/// The Windows dialog to pick a color.
fn pick_color(h: HWND, now: u32) -> Option<u32> {
    let mut own = [color(palette().surface); 16];
    let mut c = CHOOSECOLORW {
        lStructSize: size_of::<CHOOSECOLORW>() as u32,
        hwndOwner: h,
        rgbResult: color(now),
        lpCustColors: own.as_mut_ptr(),
        Flags: CC_RGBINIT | CC_FULLOPEN,
        ..Default::default()
    };
    // Swapping red and blue works the same in both directions.
    unsafe { ChooseColorW(&mut c) }.as_bool().then(|| color(c.rgbResult.0).0)
}

/// After anything that may have changed: the color counts for the title bar too.
fn refresh(h: HWND) {
    window::color_title_bar(h);
    window::repaint(h);
}

/// Can we put clips here?
fn writable(folder: &Path) -> bool {
    let test = folder.join("clipper-test.tmp");
    let ok = std::fs::write(&test, "").is_ok();
    _ = std::fs::remove_file(test);
    ok
}

/// A menu at the mouse. Returns which of the options it was; `last` goes below a line.
fn choose(h: HWND, options: &[String], none: PCWSTR, last: Option<PCWSTR>) -> Option<usize> {
    unsafe {
        let m = CreatePopupMenu().ok()?;
        for (i, t) in options.iter().enumerate() {
            _ = AppendMenuW(m, MF_STRING, i + 1, &HSTRING::from(t.replace('&', "&&")));
        }
        if options.is_empty() {
            _ = AppendMenuW(m, MF_STRING | MF_GRAYED, 0, none);
        }
        if let Some(t) = last {
            _ = AppendMenuW(m, MF_SEPARATOR, 0, None);
            _ = AppendMenuW(m, MF_STRING, options.len() + 1, t);
        }
        let mut p = POINT::default();
        _ = GetCursorPos(&mut p);
        let k = TrackPopupMenu(m, TPM_RETURNCMD, p.x, p.y, None, h, None).0 as usize;
        _ = DestroyMenu(m);
        k.checked_sub(1)
    }
}

/// "Halo - Main menu    halo.exe", as one line in a menu.
fn menu_line(title: &str, exe: &str) -> String {
    let short: String = title.chars().map(|c| if c.is_control() { ' ' } else { c }).take(48).collect();
    let more = if title.chars().count() > 48 { "..." } else { "" };
    format!("{}{more}\t{exe}", short.trim_end())
}

/// Pick a program: one that is running now, or browse for it.
fn pick_program(h: HWND, known: &[String]) -> Option<String> {
    let running: Vec<_> = game::running().into_iter().filter(|p| !known.contains(&p.1)).collect();
    let lines: Vec<_> = running.iter().map(|(title, exe)| menu_line(title, exe)).collect();
    let n = choose(h, &lines, w!("Nothing else is running"), Some(w!("Browse...")))?;
    match running.into_iter().nth(n) {
        Some((_, exe)) => Some(exe),
        None => Some(pick(h, false, Path::new(""))?.file_name()?.to_string_lossy().to_lowercase()),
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
        Action::Color(v) => change(&|s| s.color = v),
        Action::OtherColor => {
            if let Some(v) = pick_color(h, palette().back) {
                change(&|s| s.color = v);
            }
        }
        Action::Sound(v) => change(&|s| s.sound = v),
        Action::Microphone(v) => change(&|s| s.microphone = v.into()),
        Action::MicrophoneMenu => {
            let names = audio::microphones();
            if let Some(name) = choose(h, &names, w!("No microphone found"), None).and_then(|n| names.get(n)) {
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
        Action::DeleteAfter(v) => change(&|s| s.delete_after_days = v),
        Action::Add(list) => {
            let known = with_window(|w| w.list(list).clone()).unwrap_or_default();
            let Some(name) = pick_program(h, &known) else { return };
            change(&|s| {
                s.extra.retain(|n| *n != name);
                s.never.retain(|n| *n != name);
                if list == List::Extra { &mut s.extra } else { &mut s.never }.push(name.clone());
            });
        }
        Action::Clear(list) => change(&|s| if list == List::Extra { &mut s.extra } else { &mut s.never }.clear()),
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
                refresh(h);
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
            WM_ACTIVATE => {
                let away = w.0 & 0xffff == 0;
                with_window(|w| if away { w.pass_on() } else { w.read_again() });
                refresh(h);
            }
            WM_DESTROY => {
                with_window(Window::pass_on);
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
    let r = window::screen_of(h).rcMonitor;
    WINDOW.set(Some(Window::new(settings::load(), (r.right - r.left, r.bottom - r.top))));
    window::color_title_bar(h);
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
        Window::new(settings, (1920, 1080))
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
    fn says_what_you_will_hear() {
        let hint = |sound, mic: &str| window(|s| (s.sound, s.microphone) = (sound, mic.into())).sound_hint();
        assert_eq!(hint(Sound::GameAndDiscord, "auto"), "The game, Discord and your microphone. No music.");
        assert_eq!(hint(Sound::GameAndDiscord, "off"), "The game and Discord. No music.");
        assert_eq!(hint(Sound::TwoClips, "auto"), "One clip with the game, one with Discord and your microphone.");
        assert_eq!(hint(Sound::Everything, "off"), "Everything your PC plays.");
    }
    #[test]
    fn a_program_fits_on_one_line() {
        assert_eq!(menu_line("Halo", "halo.exe"), "Halo\thalo.exe");
        assert_eq!(menu_line("a\tb", "a.exe"), "a b\ta.exe");
        assert_eq!(menu_line(&"x".repeat(60), "a.exe"), format!("{}...\ta.exe", "x".repeat(48)));
    }
    #[test]
    fn exactly_one_choice_is_on_and_nothing_overlaps() {
        let odd = |s: &mut Settings| {
            (s.seconds, s.height, s.max_mb, s.color, s.delete_after_days) = (45, 900, 100.0, 0x123456, 14);
            (s.extra, s.never) = (vec!["a.exe".into()], vec!["b.exe".into()]);
            s.microphone = "Chat Mic (TC-HELICON GoXLR Mini)".into();
        };
        for w in [window(|_| {}), window(odd)] {
            let items = w.items();
            let on = |f: fn(&Action) -> bool| items.iter().filter(|i| i.on && f(&i.action)).count();
            assert_eq!(on(|a| matches!(a, Action::Seconds(_))), 1);
            assert_eq!(on(|a| matches!(a, Action::Height(_))), 1);
            assert_eq!(on(|a| matches!(a, Action::Limit(_))), 1);
            assert_eq!(on(|a| matches!(a, Action::Sound(_))), 1);
            assert_eq!(on(|a| matches!(a, Action::DeleteAfter(_))), 1);
            assert_eq!(on(|a| matches!(a, Action::Color(_) | Action::OtherColor)), 1);
            for (n, a) in items.iter().enumerate() {
                let column = if a.rect.0 < RIGHT { LEFT } else { RIGHT };
                assert!(a.rect.0 >= column && a.rect.0 + a.rect.2 <= column + COLUMN + 0.1, "{:?}", a.action);
                assert!(a.rect.1 + a.rect.3 <= FOOT_Y, "{:?}", a.action);
                for b in &items[n + 1..] {
                    let (a, b) = (a.rect, b.rect);
                    assert!(a.0 + a.2 <= b.0 || b.0 + b.2 <= a.0 || a.1 + a.3 <= b.1 || b.1 + b.3 <= a.1);
                }
            }
        }
    }
}
