//! The settings, behind the gear: everything in `settings.txt`, as one list. Every row has a name, one
//! bar with the choices, and next to that what it means. All bars are the same size.
//!
//! Every click is saved right away. It also says how big a clip will get, and warns when that is too
//! big for Discord without Nitro or too small to look good.
use crate::audio::{self, Sound};
use crate::capture::{Format, target_size};
use crate::clip::{self, DISCORD};
use crate::draw::*;
use crate::pages::{self, ICON, LEFT, MARGIN, Page, RIGHT, START, TOP, TOP_H, UPDATE_W, W};
use crate::settings::{self, Settings, log};
use crate::window::{self, Rect, SCALE, in_rect};
use crate::{NAME, game, library, settings_changed, update};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::time::SystemTime;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree};
use windows::Win32::UI::Controls::Dialogs::*;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

pub const CLASS: PCWSTR = w!("ClippieSettings");

/// The bars, and the text on the right of them.
const BAR: f32 = LEFT + 172.0;
const BAR_W: f32 = 460.0;
const BAR_H: f32 = 36.0;
const HINT: f32 = BAR + BAR_W + 24.0;
/// An icon at the end of a bar.
const CELL: f32 = 48.0;
/// From one row to the next, and the extra room between two groups.
const ROW_H: f32 = 44.0;
const GROUP: f32 = 16.0;

/// The arrow back to your clips, and the title next to it.
const BACK: Rect = (MARGIN - 8.0, TOP, 130.0, TOP_H);
/// The button for a new version, if there is one.
const UPDATE: Rect = (RIGHT - UPDATE_W, TOP, UPDATE_W, TOP_H);

#[derive(Clone, Copy, Debug, PartialEq)]
enum Row {
    Key,
    Length,
    Sound,
    Microphone,
    Height,
    Fps,
    Interpolate,
    MotionBlur,
    Limit,
    Folder,
    Delete,
    Extra,
    Never,
    Color,
}

/// What belongs together, from top to bottom: a clip, the picture, the files, the programs, the window.
const GROUPS: [&[(Row, &str, &str)]; 5] = [
    &[
        (Row::Key, "\u{e765}", "Clip key"),
        (Row::Length, "\u{e916}", "Clip length"),
        (Row::Sound, "\u{e767}", "Sound"),
        (Row::Microphone, "\u{e720}", "Microphone"),
    ],
    &[
        (Row::Height, "\u{e7f4}", "Resolution"),
        (Row::Fps, "\u{e714}", "Frame rate"),
        (Row::Interpolate, "\u{e768}", "Interpolate"),
        (Row::MotionBlur, "\u{e790}", "Motion blur"),
        (Row::Limit, "\u{e898}", "Discord limit"),
    ],
    &[(Row::Folder, "\u{e8b7}", "Save clips in"), (Row::Delete, "\u{e74d}", "Delete clips after")],
    &[(Row::Extra, "\u{e7c8}", "Also record"), (Row::Never, "\u{e733}", "Never record")],
    &[(Row::Color, "\u{e790}", "Color")],
];

/// Every row with its icon, its name and where it starts.
fn rows() -> impl Iterator<Item = (Row, &'static str, &'static str, f32)> {
    let all = GROUPS.iter().enumerate().flat_map(|(n, group)| group.iter().map(move |r| (n, r)));
    all.enumerate().map(|(i, (n, r))| (r.0, r.1, r.2, START + i as f32 * ROW_H + n as f32 * GROUP))
}

fn y_of(row: Row) -> f32 {
    rows().find(|r| r.0 == row).map_or(START, |r| r.3)
}

fn height() -> f32 {
    y_of(Row::Color) + BAR_H + MARGIN
}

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
    Interpolate(bool),
    MotionBlur(u8),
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

impl Action {
    fn row(self) -> Row {
        match self {
            Self::Key => Row::Key,
            Self::Seconds(_) => Row::Length,
            Self::Height(_) => Row::Height,
            Self::Fps(_) => Row::Fps,
            Self::Interpolate(_) => Row::Interpolate,
            Self::MotionBlur(_) => Row::MotionBlur,
            Self::Limit(_) => Row::Limit,
            Self::Color(_) | Self::OtherColor => Row::Color,
            Self::Sound(_) => Row::Sound,
            Self::Microphone(_) | Self::MicrophoneMenu => Row::Microphone,
            Self::Folder => Row::Folder,
            Self::DeleteAfter(_) => Row::Delete,
            Self::Add(List::Extra) | Self::Clear(List::Extra) => Row::Extra,
            Self::Add(List::Never) | Self::Clear(List::Never) => Row::Never,
        }
    }
}

/// What is on a part of a bar.
#[derive(Clone, Debug, PartialEq)]
enum Face {
    Text(String),
    Icon(&'static str),
    /// Something you filled in, from the left like in a text box.
    Value(String),
}

struct Item {
    rect: Rect,
    face: Face,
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
    /// The button the mouse is on.
    spot: Option<Action>,
    error: Option<&'static str>,
}

thread_local!(static WINDOW: RefCell<Option<Window>> = const { RefCell::new(None) });

/// A bar with the choices next to each other, all just as wide.
fn choice(options: Vec<(Face, bool, Action)>) -> Vec<Item> {
    let w = BAR_W / options.len() as f32;
    let place = |(n, (face, on, action)): (usize, (Face, bool, Action))| Item {
        rect: (BAR + n as f32 * w, y_of(action.row()), w, BAR_H),
        face,
        on,
        action,
    };
    options.into_iter().enumerate().map(place).collect()
}

/// A bar with a value, and icons at the end to change it. The value itself does the same as the last one.
fn value(text: String, icons: &[(&'static str, Action)]) -> Vec<Item> {
    let Some(&(_, last)) = icons.last() else { return vec![] };
    let y = y_of(last.row());
    let room = BAR_W - CELL * icons.len() as f32;
    let cell = |(n, &(icon, action)): (usize, &(&'static str, Action))| Item {
        rect: (BAR + room + n as f32 * CELL, y, CELL, BAR_H),
        face: Face::Icon(icon),
        on: false,
        action,
    };
    let text = Item { rect: (BAR, y, room, BAR_H), face: Face::Value(text), on: false, action: last };
    std::iter::once(text).chain(icons.iter().enumerate().map(cell)).collect()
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

/// "Nitro Basic, 50 MB", or only the size if there is no room for the name.
fn limit(mb: f64, room: bool) -> Face {
    let name = DISCORD.iter().find(|d| d.1 == mb && room).map(|d| format!("{}, ", d.0)).unwrap_or_default();
    Face::Text(format!("{name}{mb} MB"))
}

/// A screen, a controller, a headset and pieces of film.
fn sound_icon(sound: Sound) -> Face {
    Face::Icon(match sound {
        Sound::Everything => "\u{e7f4}",
        Sound::Game => "\u{e7fc}",
        Sound::GameAndDiscord => "\u{e7fc} \u{e95b}",
        Sound::Discord => "\u{e95b}",
        Sound::TwoClips => "\u{e8b2} \u{e8b2}",
    })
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
        let mut w =
            Self { passed_on: settings.clone(), settings, screen, old_clips: 0, waiting_for_key: false, spot: None, error: None };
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
        let text = |t: String| Face::Text(t);
        let key = if self.waiting_for_key { "Press a key".into() } else { s.key_name.clone() };
        let mut out = value(key, &[("\u{e70f}", Action::Key)]);

        let all = choices(&[15, 30, 60, 120], s.seconds).into_iter();
        out.extend(choice(all.map(|v| (text(duration(v)), v == s.seconds, Action::Seconds(v))).collect()));
        let all = Sound::ALL.into_iter().map(|(v, _)| (sound_icon(v), v == s.sound, Action::Sound(v)));
        out.extend(choice(all.collect()));
        let is = |name: &str| s.microphone.eq_ignore_ascii_case(name);
        let other = !is("auto") && !is("off");
        out.extend(choice(vec![
            (Face::Icon("\u{e720}"), is("auto"), Action::Microphone("auto")),
            (Face::Icon("\u{f781}"), is("off"), Action::Microphone("off")),
            (if other { text(s.microphone.clone()) } else { Face::Icon("\u{e70d}") }, other, Action::MicrophoneMenu),
        ]));

        let all = choices(&[720, 1080, 1440], s.height).into_iter();
        out.extend(choice(all.map(|v| (text(format!("{v}p")), v == s.height, Action::Height(v))).collect()));
        let all = choices(&[30, 60, 144], s.fps).into_iter();
        out.extend(choice(all.map(|v| (text(format!("{v} fps")), v == s.fps, Action::Fps(v))).collect()));
        out.extend(choice(vec![
            (text("Off".into()), !s.interpolate, Action::Interpolate(false)),
            (text("60 \u{2192} 144 fps".into()), s.interpolate, Action::Interpolate(true)),
        ]));
        let blur = (0u8..=5).map(|v| {
            let label = if v == 0 { "Off".into() } else { v.to_string() };
            (text(label), v == s.motion_blur, Action::MotionBlur(v))
        });
        out.extend(choice(blur.collect()));
        let all = choices(&DISCORD.map(|d| d.1), s.max_mb);
        let room = all.len() == DISCORD.len();
        out.extend(choice(all.into_iter().map(|v| (limit(v, room), v == s.max_mb, Action::Limit(v))).collect()));

        out.extend(value(s.folder.display().to_string(), &[("\u{e838}", Action::Folder)]));
        let all = choices(&[0, 7, 30, 90], s.delete_after_days).into_iter();
        out.extend(choice(all.map(|v| (text(days(v)), v == s.delete_after_days, Action::DeleteAfter(v))).collect()));
        for list in [List::Extra, List::Never] {
            let (clear, add) = (("\u{e74d}", Action::Clear(list)), ("\u{e710}", Action::Add(list)));
            match self.list(list).join(", ") {
                none if none.is_empty() => out.extend(value(none, &[add])),
                names => out.extend(value(names, &[clear, add])),
            }
        }

        let mut colors: Vec<_> = COLORS.map(|(_, v)| (Face::Icon(""), v == s.color, Action::Color(v))).into();
        colors.push((Face::Icon("\u{e710}"), colors.iter().all(|c| !c.1), Action::OtherColor));
        out.extend(choice(colors));
        out
    }

    /// What to say next to a row, and whether it is a warning. If you point at an icon, it is about that.
    fn hint(&self, row: Row) -> (String, bool) {
        let s = &self.settings;
        let spot = self.spot.filter(|a| a.row() == row);
        let [size, quality] = self.forecast();
        let t = match (row, spot) {
            (Row::Key, _) if self.waiting_for_key => "Any F key, Insert, Home, End, PageUp, PageDown or Pause",
            (Row::Sound, Some(Action::Sound(v))) => return (self.sound_hint(v), false),
            (Row::Sound, _) => return (self.sound_hint(s.sound), false),
            (Row::Microphone, Some(Action::MicrophoneMenu)) => "Choose a microphone",
            (Row::Microphone, spot) => {
                let now = if let Some(Action::Microphone(v)) = spot { v } else { &s.microphone };
                match now.to_lowercase().as_str() {
                    "auto" => "Automatic",
                    "off" => "Off",
                    _ => now,
                }
            }
            (Row::Height, _) => return quality,
            (Row::Interpolate, _) => "Lightweight local GPU blend: 60 fps \u{2192} 144 fps",
            (Row::MotionBlur, Some(Action::MotionBlur(0))) | (Row::MotionBlur, None) if s.motion_blur == 0 => {
                "Off. Pick 1 (light) to 5 (heaviest)"
            }
            (Row::MotionBlur, Some(Action::MotionBlur(v))) => match v {
                1 => "Level 1: subtle motion blur",
                2 => "Level 2: light motion blur",
                3 => "Level 3: medium motion blur",
                4 => "Level 4: strong motion blur",
                _ => "Level 5: heaviest motion blur",
            },
            (Row::MotionBlur, _) => match s.motion_blur {
                1 => "Level 1: subtle motion blur",
                2 => "Level 2: light motion blur",
                3 => "Level 3: medium motion blur",
                4 => "Level 4: strong motion blur",
                _ => "Level 5: heaviest motion blur",
            },
            (Row::Limit, _) => return size,
            (Row::Folder, Some(_)) => "Choose another folder",
            (Row::Delete, _) => return self.delete_hint(),
            (Row::Extra | Row::Never, Some(Action::Clear(_))) => "Clear the list",
            (Row::Extra, Some(_)) => "Add a program that is not seen as a game",
            (Row::Never, Some(_)) => "Add a program to leave alone",
            (Row::Color, Some(Action::OtherColor)) => "Choose your own color",
            (Row::Color, spot) => {
                let now = if let Some(Action::Color(v)) = spot { v } else { s.color };
                let Some((name, _)) = COLORS.iter().find(|c| c.1 == now) else { return ("Your own color".into(), false) };
                return (name[..1].to_uppercase() + &name[1..], false);
            }
            _ => "",
        };
        (t.into(), false)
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
        let f = clip::forecast(s.max_mb, s.seconds, s.sound.bps(), Format { width, height, fps: s.fps, bitrate: 0 });
        let size = match clip::needs_nitro(f.mb) {
            None => (format!("About {:.0} MB per clip", f.mb), false),
            Some("Nitro") => (format!("About {:.0} MB per clip. Too big for Discord without full Nitro.", f.mb), true),
            Some(_) => (format!("About {:.0} MB per clip. Too big for Discord without Nitro.", f.mb), true),
        };
        let quality = if f.blurry {
            (format!("Blurry in fast scenes. Try {}.", self.sharper().join(" or ")), true)
        } else {
            (format!("{width} x {height}"), false)
        };
        [size, quality]
    }

    /// What helps against a blurry picture.
    fn sharper(&self) -> Vec<&'static str> {
        let s = &self.settings;
        let tips = [
            (s.height > 720, "720p"),
            (s.fps > 60, "60 fps"),
            (s.fps > 30 && s.fps <= 60, "30 fps"),
            (s.seconds > 15, "a shorter clip"),
            (s.max_mb < DISCORD[0].1, "a higher limit"),
        ];
        tips.into_iter().filter(|t| t.0).map(|t| t.1).take(2).collect()
    }

    /// What you will hear with this choice.
    fn sound_hint(&self, sound: Sound) -> String {
        let and_you = if self.settings.microphone.eq_ignore_ascii_case("off") { "" } else { " and your microphone" };
        match sound {
            Sound::Everything => format!("Everything your PC plays{and_you}"),
            Sound::Game => "Only the game. No voices, no music, no microphone.".into(),
            Sound::GameAndDiscord => format!("The game, Discord{and_you}. No music.").replace(", Discord.", " and Discord."),
            Sound::Discord => format!("Only Discord{and_you}"),
            Sound::TwoClips => format!("One clip with the game, one with Discord{and_you}"),
        }
    }

    /// What happens to old clips, and whether that is happening right now.
    fn delete_hint(&self) -> (String, bool) {
        match (self.settings.delete_after_days, self.old_clips) {
            (0, _) => (String::new(), false),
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

    /// The mouse is here, or gone. Returns whether that changes what you see.
    fn point_at(&mut self, p: Option<(f32, f32)>) -> bool {
        let spot = p.and_then(|p| self.items().into_iter().find(|i| in_rect(p, i.rect))).map(|i| i.action);
        std::mem::replace(&mut self.spot, spot) != spot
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
        v.fill(0.0, 0.0, W + 1.0, h as f32 / SCALE.get() + 1.0, p.back);
        v.text("\u{e72b}", (MARGIN, TOP, 24.0, TOP_H), ICON, Font::Icon, p.text, Align::Left);
        v.text("Settings", (LEFT, TOP, 200.0, TOP_H), 17.0, Font::Bold, p.text, Align::Left);
        let update = update::button();
        let room = if update.is_some() { UPDATE.0 - 16.0 } else { RIGHT } - HINT;
        let (t, rgb) = match (self.error, &update) {
            (Some(e), _) => (e, p.warning),
            (_, Some((_, about))) => (about.as_str(), p.text),
            _ => (concat!("Version ", env!("CARGO_PKG_VERSION")), p.muted),
        };
        v.text(t, (HINT, TOP, room, TOP_H), 14.0, Font::Regular, rgb, Align::Left);
        if let Some((label, _)) = &update {
            v.fill_round(UPDATE.0, UPDATE.1, UPDATE.2, UPDATE.3, 6.0, p.accent);
            v.text(label, UPDATE, 15.0, Font::Bold, p.on_accent, Align::Center);
        }
        for (row, icon, name, y) in rows() {
            v.text(icon, (MARGIN, y, 24.0, BAR_H), ICON, Font::Icon, p.muted, Align::Left);
            v.text(name, (LEFT, y, BAR - LEFT - 12.0, BAR_H), 15.0, Font::Regular, p.text, Align::Left);
            v.fill_round(BAR, y, BAR_W, BAR_H, 6.0, p.surface);
            let (t, warning) = self.hint(row);
            v.lines(&t, (HINT, y, RIGHT - HINT, BAR_H), 14.0, if warning { p.warning } else { p.muted });
        }
        for i in self.items() {
            let (x, y, w, h) = i.rect;
            let hovered = self.spot == Some(i.action);
            if i.on {
                v.fill_round(x, y, w, h, 6.0, p.accent);
            } else if hovered {
                v.fill_round(x, y, w, h, 6.0, mix(p.surface, p.text, 0.10));
            }
            let front = if i.on { p.on_accent } else { p.text };
            let inside = (x + 14.0, y, w - 28.0, h);
            match (&i.face, i.action) {
                (_, Action::Color(rgb)) => {
                    // The one you picked looks just like the window, so it keeps an edge.
                    let edge = if i.on { 3.0 } else { 0.0 };
                    v.fill(x + edge, y + edge, w - 2.0 * edge, h - 2.0 * edge, rgb);
                    v.text(if i.on { "\u{e73e}" } else { "" }, i.rect, ICON, Font::Icon, text_on(rgb), Align::Center);
                }
                (Face::Icon(t), _) => v.text(t, i.rect, ICON, Font::Icon, front, Align::Center),
                (Face::Text(t), _) => {
                    let font = if i.on { Font::Bold } else { Font::Regular };
                    v.text(t, (x + 6.0, y, w - 12.0, h), 15.0, font, front, Align::Center);
                }
                (Face::Value(t), _) if t.is_empty() => v.text("None", inside, 15.0, Font::Regular, p.muted, Align::Left),
                (Face::Value(t), _) => v.text(t, inside, 15.0, Font::Regular, front, Align::Left),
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
    let test = folder.join("clippie-test.tmp");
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
        Action::Interpolate(v) => change(&|s| s.interpolate = v),
        Action::MotionBlur(v) => change(&|s| s.motion_blur = v),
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
                Some(_) => _ = with_window(|w| w.error = Some("Clippie is not allowed to save in that folder")),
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

/// To your clips.
fn back() {
    with_window(|w| w.point_at(None));
    if let Err(e) = pages::show(Page::Clips) {
        log(format!("could not show the clips: {e}"));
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
                    _ if in_rect(p, BACK) => back(),
                    _ if in_rect(p, UPDATE) => update::install(h),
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
                    back();
                } else if m == WM_SYSKEYDOWN {
                    return DefWindowProcW(h, m, w, l);
                }
            }
            WM_MOUSEMOVE | WM_MOUSELEAVE => {
                let p = (m == WM_MOUSEMOVE).then(|| window::point(l));
                if p.is_some() {
                    window::tell_when_mouse_leaves(h);
                }
                if with_window(|w| w.point_at(p)) == Some(true) {
                    window::repaint(h);
                }
            }
            WM_SETCURSOR if l.0 & 0xffff == HTCLIENT as isize => {
                let p = window::cursor(h);
                let hand = in_rect(p, BACK)
                    || (update::button().is_some() && in_rect(p, UPDATE))
                    || with_window(|w| w.items().iter().any(|i| in_rect(p, i.rect))) == Some(true);
                SetCursor(LoadCursorW(None, if hand { IDC_HAND } else { IDC_ARROW }).ok());
                return LRESULT(1);
            }
            WM_DPICHANGED => {
                window::dpi_changed(h, w, l);
                arrange(h);
                window::repaint(h);
            }
            pages::M_SHOW => return pages::answer(w),
            pages::M_UPDATE => pages::update_is_in(),
            WM_ACTIVATE => {
                let away = w.0 & 0xffff == 0;
                with_window(|w| {
                    if away {
                        w.waiting_for_key = false;
                        w.pass_on();
                    } else {
                        w.read_again();
                    }
                });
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

pub fn arrange(h: HWND) {
    window::resize(h, W, height());
}

pub fn create() -> Result<HWND> {
    let h = window::create(CLASS, NAME, proc)?;
    let r = window::screen_of(h).rcMonitor;
    WINDOW.set(Some(Window::new(settings::load(), (r.right - r.left, r.bottom - r.top))));
    window::color_title_bar(h);
    arrange(h);
    Ok(h)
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
        let hint = |sound, mic: &str| window(|s| s.microphone = mic.into()).sound_hint(sound);
        assert_eq!(hint(Sound::GameAndDiscord, "auto"), "The game, Discord and your microphone. No music.");
        assert_eq!(hint(Sound::GameAndDiscord, "off"), "The game and Discord. No music.");
        assert_eq!(hint(Sound::TwoClips, "auto"), "One clip with the game, one with Discord and your microphone");
        assert_eq!(hint(Sound::Everything, "off"), "Everything your PC plays");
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
            assert_eq!(on(|a| matches!(a, Action::Interpolate(_))), 1);
            assert_eq!(on(|a| matches!(a, Action::MotionBlur(_))), 1);
            assert_eq!(on(|a| matches!(a, Action::Limit(_))), 1);
            assert_eq!(on(|a| matches!(a, Action::Sound(_))), 1);
            assert_eq!(on(|a| matches!(a, Action::DeleteAfter(_))), 1);
            assert_eq!(on(|a| matches!(a, Action::Color(_) | Action::OtherColor)), 1);
            for (n, a) in items.iter().enumerate() {
                assert!(a.rect.0 >= BAR && a.rect.0 + a.rect.2 <= BAR + BAR_W + 0.1, "{:?}", a.action);
                assert_eq!((a.rect.1, a.rect.3), (y_of(a.action.row()), BAR_H), "{:?}", a.action);
                for b in &items[n + 1..] {
                    let (a, b) = (a.rect, b.rect);
                    assert!(a.0 + a.2 <= b.0 + 0.1 || b.0 + b.2 <= a.0 + 0.1 || a.1 + a.3 <= b.1 || b.1 + b.3 <= a.1);
                }
            }
        }
    }
}
