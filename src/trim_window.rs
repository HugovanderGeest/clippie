//! The window with your clips: shorten one, zoom in, slow it down and change how loud everything is.
//!
//! It works like an editing table. Below the video is a timeline with two grips, and below that a track
//! for zooming and one for slow motion, each with its icon on the left. The bar at the bottom has the
//! sounds on the left and what you get on the right. Point at an icon and it says what it does.
use crate::audio::Part;
use crate::clipboard;
use crate::clock::{MS, SEC};
use crate::draw::*;
use crate::edit::{self, Edit, Info, Slow, Zoom};
use crate::mixer::{self, LOUDEST, Player, Voice};
use crate::pages::{self, GUTTER, ICON, LEFT, MARGIN, Page, RIGHT, START, TOP, TOP_H, UPDATE_W, W};
use crate::settings::{self, log};
use crate::window::{self, Rect, SCALE, in_rect};
use crate::{NAME, clip, library, trash, update};
use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::Arc;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

pub const CLASS: PCWSTR = w!("ClippieTrimmer");
const CROP: PCWSTR = w!("ClippieFrame");
const M_DONE: u32 = WM_APP + 1;
const M_FRAME: u32 = WM_APP + 2;
const M_NOT_DELETED: u32 = WM_APP + 4;
const M_VOICES: u32 = WM_APP + 5;
const TICK: usize = 1;
const COPIED: &str = "Copied";

// Sizes in points (96 dpi).
const FULL: f32 = RIGHT - MARGIN;
/// The timeline and the tracks start to the right of their icons.
const LINE: f32 = RIGHT - LEFT;
const LINE_H: f32 = 44.0;
const TRACK_H: f32 = 24.0;
const TRACK_ROW: f32 = TRACK_H + 8.0;
const GRIP: f32 = 8.0;
const BLOCK_GRIP: f32 = 5.0;
/// The cross that removes a block, and how far it stays away from the ends you can grab.
const CROSS: f32 = 24.0;
const AWAY: f32 = 8.0;
/// The bar at the bottom.
const BAR_H: f32 = 48.0;
const BUTTON_W: f32 = 72.0;
const SOUND_W: f32 = 216.0;
/// The name of what you point at.
const HINT_H: f32 = 20.0;
/// Everything below the video.
const CONTROLS: f32 = 16.0 + LINE_H + 2.0 * TRACK_ROW + 28.0 + BAR_H + MARGIN;

/// The two things that only happen during a part of the clip.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Block {
    Zoom,
    Slow,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Grip {
    Start,
    End,
    /// Distance from the mouse to the start of the block.
    Whole(i64),
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Drag {
    Nothing,
    Start,
    End,
    Header,
    Block(Block, Grip),
    /// Offset between the mouse and the center of the frame.
    Crop(f32, f32),
    Volume(usize),
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Button {
    Play,
    Zoom,
    Slow,
    Copy,
    CopyAndDelete,
    Previous,
    Next,
    Folder,
    Settings,
    /// Only there if there is a new version.
    Update,
    /// The cross next to a block.
    Remove(Block),
}

const BUTTONS: [Button; 12] = [
    Button::Play,
    Button::Zoom,
    Button::Slow,
    Button::CopyAndDelete,
    Button::Copy,
    Button::Previous,
    Button::Next,
    Button::Folder,
    Button::Settings,
    Button::Update,
    Button::Remove(Block::Zoom),
    Button::Remove(Block::Slow),
];

/// Something that tells you what it is when you point at it.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Spot {
    Button(Button),
    Volume(usize),
    Block(Block),
    /// The track, as long as there is nothing on it.
    Track(Block),
}

/// What came of the last thing you did.
struct Notice {
    title: &'static str,
    more: String,
    ok: bool,
}

impl Notice {
    fn new(title: &'static str, more: &str, ok: bool) -> Option<Self> {
        Some(Self { title, more: more.into(), ok })
    }
}

/// What `copy` made, sent back to the window.
struct Copied {
    /// The clip it came from.
    source: PathBuf,
    /// What goes on the clipboard. None: it failed.
    target: Option<PathBuf>,
    /// The clip has to go, and this is how.
    delete: Option<Delete>,
}

#[derive(Clone, Copy, PartialEq)]
enum Delete {
    /// There is a copy of the whole clip in the trash already.
    Remove,
    /// Only part of it was copied, so keep the rest for a day.
    ToTrash,
}

struct Trimmer {
    window: HWND,
    video: HWND,
    crop: HWND,
    /// Shows the picture. What you hear comes from `sound`.
    player: IMFMediaEngine,
    sound: Player,
    clips: Vec<PathBuf>,
    index: usize,
    info: Info,
    file_mb: f64,
    edit: Edit,
    /// The name of every sound you can change.
    voices: Vec<String>,
    now: i64,
    speed: f64,
    /// Room for the video on this screen.
    video_max: f32,
    drag: Drag,
    /// What the mouse is on.
    spot: Option<Spot>,
    busy: bool,
    notice: Option<Notice>,
    /// The key that makes a clip.
    key: String,
    folder: PathBuf,
    max_mb: f64,
}

/// The sounds of a clip, once they are decoded.
struct Voices(PathBuf, Vec<Voice>);

thread_local!(static TRIMMER: RefCell<Option<Trimmer>> = const { RefCell::new(None) });

#[implement(IMFMediaEngineNotify)]
struct Signals(isize);
impl IMFMediaEngineNotify_Impl for Signals_Impl {
    fn EventNotify(&self, event: u32, _: usize, _: u32) -> Result<()> {
        // Paused: show the whole picture again, with the frame of the zoom on it.
        if [MF_MEDIA_ENGINE_EVENT_LOADEDMETADATA, MF_MEDIA_ENGINE_EVENT_PAUSE].iter().any(|e| e.0 as u32 == event) {
            unsafe { _ = PostMessageW(Some(HWND(self.0 as _)), M_FRAME, WPARAM(0), LPARAM(0)) };
        }
        Ok(())
    }
}

/// Which clip to show after clip `gone` left the list.
fn index_without(gone: usize, shown: usize, left: usize) -> usize {
    (shown - usize::from(gone < shown)).min(left.saturating_sub(1))
}

/// "9.5 s"
fn seconds(t: i64) -> String {
    let d = (t + SEC / 20) * 10 / SEC;
    if d % 10 == 0 { format!("{} s", d / 10) } else { format!("{}.{} s", d / 10, d % 10) }
}

/// How wide the grips of a block are: there has to be something left between them.
fn block_grip(width: f32) -> f32 {
    BLOCK_GRIP.min(width / 3.0)
}

/// Where the cross for this block goes: behind it, before it when the track ends there, or else in it.
fn cross_at(a: f32, e: f32) -> f32 {
    if e + AWAY + CROSS <= RIGHT {
        e + AWAY
    } else if a - AWAY - CROSS >= LEFT {
        a - AWAY - CROSS
    } else {
        e - 2.0 * AWAY - CROSS
    }
}

/// Where the track has room for a text next to this block and its cross.
fn beside_block(a: f32, e: f32) -> Option<(f32, f32, Align)> {
    const TEXT: f32 = 230.0;
    let cross = cross_at(a, e);
    let (a, e) = (a.min(cross), e.max(cross + CROSS));
    if e + AWAY + TEXT <= RIGHT {
        Some((e + AWAY, TEXT, Align::Left))
    } else if a - AWAY - TEXT >= LEFT {
        Some((a - AWAY - TEXT, TEXT, Align::Right))
    } else {
        None
    }
}

/// "2x", "2.5x", "0.25x"
fn speed(v: f32) -> String {
    let t = format!("{v:.2}");
    format!("{}x", t.trim_end_matches('0').trim_end_matches('.'))
}

/// How loud a sound is when the slider is here (0 to 1). Around the middle it holds on to 100%.
fn volume_at(share: f32) -> f32 {
    let v = (share.clamp(0.0, 1.0) * LOUDEST * 20.0).round() / 20.0;
    if (v - 1.0).abs() < 0.08 { 1.0 } else { v }
}

impl Trimmer {
    fn video_h(&self) -> f32 {
        (FULL * self.info.height as f32 / self.info.width.max(1) as f32).min(self.video_max)
    }
    /// The video itself, centered in its space.
    fn video_rect(&self) -> Rect {
        let h = self.video_h();
        let w = (h * self.info.width as f32 / self.info.height.max(1) as f32).min(FULL);
        (MARGIN + (FULL - w) / 2.0, START, w, h)
    }
    fn line_y(&self) -> f32 {
        START + self.video_h() + 16.0
    }
    fn track(&self, b: Block) -> Rect {
        (LEFT, self.line_y() + LINE_H + 8.0 + if b == Block::Zoom { 0.0 } else { TRACK_ROW }, LINE, TRACK_H)
    }
    fn bar_y(&self) -> f32 {
        self.line_y() + LINE_H + 2.0 * TRACK_ROW + 28.0
    }
    fn height(&self) -> f32 {
        START + self.video_h() + if self.clips.is_empty() { MARGIN } else { CONTROLS }
    }
    /// The slider for a sound: all of it, and the line you drag along.
    fn slider(&self, n: usize) -> (Rect, Rect) {
        let (x, y) = (MARGIN + n as f32 * (SOUND_W + 20.0), self.bar_y());
        ((x, y, SOUND_W, BAR_H), (x + GUTTER, y, SOUND_W - GUTTER - 50.0, BAR_H))
    }
    fn button(&self, k: Button) -> Rect {
        // The icons on the left have the whole width of their column, up to the timeline.
        let left = |y: f32, h: f32| (MARGIN - 8.0, y - 4.0, LEFT - MARGIN, h + 8.0);
        let track = |b| left(self.track(b).1, TRACK_H);
        // On the right the icon itself ends at the margin, not the space around it.
        let top = |n: f32, gap: f32| (RIGHT + (TOP_H - ICON) / 2.0 - n * TOP_H - gap, TOP, TOP_H, TOP_H);
        let bar = |n: f32| (RIGHT - n * BUTTON_W - (n - 1.0) * 8.0, self.bar_y(), BUTTON_W, BAR_H);
        match k {
            Button::Play => left(self.line_y(), LINE_H),
            Button::Zoom => track(Block::Zoom),
            Button::Slow => track(Block::Slow),
            Button::Copy => bar(1.0),
            Button::CopyAndDelete => bar(2.0),
            Button::Settings => top(1.0, 0.0),
            Button::Folder => top(2.0, 4.0),
            Button::Next => top(3.0, 20.0),
            Button::Previous => top(4.0, 20.0),
            Button::Update => {
                let next = self.button(if self.clips.is_empty() { Button::Folder } else { Button::Previous });
                (next.0 - 12.0 - UPDATE_W, TOP, UPDATE_W, TOP_H)
            }
            Button::Remove(b) => {
                let (from, to) = self.block(b).unwrap_or_default();
                (cross_at(self.x_from(from), self.x_from(to)), self.track(b).1, CROSS, TRACK_H)
            }
        }
    }
    /// What a button does right now.
    fn name_of(&self, k: Button) -> &'static str {
        match k {
            Button::Play if self.playing() => "Pause",
            Button::Play => "Play",
            Button::Zoom if self.edit.zoom.is_some() => "Remove zoom",
            Button::Remove(Block::Zoom) => "Remove zoom",
            Button::Remove(Block::Slow) => "Remove slow motion",
            Button::Zoom => "Zoom in",
            Button::Slow => match self.edit.slow {
                None => "Slow motion",
                Some(s) if s.times == 2 => "Even slower",
                Some(_) => "Remove slow motion",
            },
            Button::Copy => "Copy",
            Button::CopyAndDelete => "Copy and delete",
            Button::Previous => "Newer clip",
            Button::Next => "Older clip",
            Button::Folder if self.clips.is_empty() => "Open folder",
            Button::Folder => "Show in folder",
            Button::Settings => "Settings",
            Button::Update => "Update",
        }
    }
    /// The leftmost of the buttons on top.
    fn first_on_top(&self) -> f32 {
        let first = match (update::button().is_some(), self.clips.is_empty()) {
            (true, _) => Button::Update,
            (_, true) => Button::Folder,
            _ => Button::Previous,
        };
        self.button(first).0
    }
    /// What it is that you point at, and where to say so. The tracks have room for it themselves.
    fn hint(&self) -> Option<(String, Rect, Align)> {
        match self.spot? {
            Spot::Button(k @ (Button::Previous | Button::Next | Button::Folder | Button::Settings | Button::Update)) => {
                let t = if k == Button::Update { update::button()?.1 } else { self.name_of(k).into() };
                Some((t, (self.first_on_top() - 232.0, TOP, 220.0, TOP_H), Align::Right))
            }
            Spot::Button(k @ (Button::Copy | Button::CopyAndDelete)) => {
                let r = self.button(k);
                let w = 160.0;
                let x = (r.0 + (r.2 - w) / 2.0).min(RIGHT - w);
                let align = if x + w < RIGHT { Align::Center } else { Align::Right };
                Some((self.name_of(k).into(), (x, r.1 - HINT_H - 2.0, w, HINT_H), align))
            }
            Spot::Volume(n) => {
                let all = self.slider(n).0;
                Some((voice(&self.voices[n]).0.into(), (all.0, all.1 - 8.0, all.2, HINT_H), Align::Left))
            }
            _ => None,
        }
    }
    /// What to say on a track.
    fn track_hint(&self, b: Block) -> &'static str {
        let button = if b == Block::Zoom { Button::Zoom } else { Button::Slow };
        match self.spot {
            Some(Spot::Button(k)) if k == button || k == Button::Remove(b) => self.name_of(k),
            Some(Spot::Track(t)) if t == b => self.name_of(button),
            Some(Spot::Block(t)) if t == b => "Drag the ends to make it longer",
            _ if b == Block::Zoom && self.zoom_in_view().is_some() => "Drag the frame, scroll to resize it",
            _ => "",
        }
    }
    /// The zoom, if you are paused at a moment where it is active.
    fn zoom_in_view(&self) -> Option<Zoom> {
        self.edit.zoom.filter(|z| !self.playing() && self.now >= z.from && self.now <= z.to)
    }
    fn x_from(&self, t: i64) -> f32 {
        LEFT + LINE * (t as f64 / self.info.duration.max(1) as f64) as f32
    }
    fn t_from(&self, x: f32) -> i64 {
        (((x - LEFT) / LINE).clamp(0.0, 1.0) as f64 * self.info.duration as f64) as i64
    }
    fn playing(&self) -> bool {
        unsafe { !self.player.IsPaused().as_bool() }
    }

    fn pause(&mut self) {
        unsafe {
            _ = self.player.Pause();
            _ = KillTimer(Some(self.window), TICK);
        }
        self.sound.pause();
    }

    fn load(&mut self) {
        (self.edit, self.voices, self.speed) = (Edit::default(), vec![], 1.0);
        self.sound.load(Default::default());
        let Some(path) = self.clips.get(self.index).cloned() else {
            // Nothing left: let go of the last file.
            self.info = no_info();
            unsafe {
                _ = self.player.SetSource(&BSTR::new());
                _ = self.player.Load();
            }
            return;
        };
        self.file_mb = library::megabytes(&path);
        match edit::info(&path) {
            Ok(i) => {
                self.info = i;
                self.notice = None;
            }
            Err(e) => {
                log(format!("could not open {}: {e}", path.display()));
                self.notice = Notice::new("Can't open this clip", "See clippie.log", false);
            }
        }
        // The good part is almost always right before you pressed F2: start with the last 10 seconds.
        self.edit.to = self.info.duration;
        self.edit.from = self.snap(self.edit.to - 10 * SEC);
        self.now = self.edit.from;
        unsafe {
            _ = self.player.SetSource(&BSTR::from(path.to_string_lossy().as_ref()));
            _ = self.player.Load();
        }
        let h = self.window.0 as isize;
        std::thread::spawn(move || {
            let all = mixer::voices(&path).inspect_err(|e| log(format!("no sound from {}: {e}", path.display())));
            let p = Box::into_raw(Box::new(Voices(path, all.unwrap_or_default()))) as usize;
            unsafe { _ = PostMessageW(Some(HWND(h as _)), M_VOICES, WPARAM(p), LPARAM(0)) };
        });
    }

    /// The sounds are ready. Unless you are looking at another clip by now.
    fn voices_are_in(&mut self, v: Voices) {
        if self.clips.get(self.index) == Some(&v.0) {
            self.voices = v.1.iter().map(|v| v.name.clone()).collect();
            self.edit.volumes = vec![1.0; v.1.len()];
            self.sound.load(Arc::new(v.1));
            self.sound.set(&self.edit.volumes, self.edit.slow);
        }
    }

    /// The nearest point where a clip can start without loss.
    fn snap(&self, t: i64) -> i64 {
        self.info.keyframes.iter().copied().min_by_key(|s| (s - t).abs()).unwrap_or(0)
    }

    fn seek(&mut self, t: i64) {
        self.now = t.clamp(0, self.info.duration);
        unsafe { _ = self.player.SetCurrentTime(self.now as f64 / SEC as f64) };
        self.show_part();
    }

    /// While playing you see the zoom as it will be; when paused the whole picture with the frame on it.
    fn show_part(&self) {
        let (x, y, w, h) = self.edit.zoom.filter(|_| self.playing()).map_or((0.0, 0.0, 1.0, 1.0), |z| z.part(self.now));
        let v = self.video_rect();
        let s = SCALE.get();
        // Rounded up: a pixel too small and there is a black line next to the picture.
        let target = RECT { left: 0, top: 0, right: (v.2 * s).ceil() as i32, bottom: (v.3 * s).ceil() as i32 };
        let source = MFVideoNormalizedRect { left: x, top: y, right: x + w, bottom: y + h };
        if let Ok(ex) = self.player.cast::<IMFMediaEngineEx>() {
            unsafe { _ = ex.UpdateVideoStream(Some(&source), Some(&target), None) };
        }
    }

    fn play_or_pause(&mut self) {
        if self.playing() {
            self.pause();
        } else {
            if self.now < self.edit.from || self.now >= self.edit.to - SEC / 20 {
                self.seek(self.edit.from);
            }
            self.sound.set(&self.edit.volumes, self.edit.slow);
            unsafe {
                _ = self.player.Play();
                SetTimer(Some(self.window), TICK, 15, None);
            }
        }
        self.show_part();
    }

    /// The part where this happens.
    fn block(&self, b: Block) -> Option<(i64, i64)> {
        match b {
            Block::Zoom => self.edit.zoom.map(|z| (z.from, z.to)),
            Block::Slow => self.edit.slow.map(|s| (s.from, s.to)),
        }
    }

    fn set_block(&mut self, b: Block, from: i64, to: i64) {
        match b {
            Block::Zoom => self.edit.zoom = self.edit.zoom.map(|z| Zoom { from, to, ..z }),
            Block::Slow => self.edit.slow = self.edit.slow.map(|s| Slow { from, to, ..s }),
        }
    }

    /// Where a new block goes: where you click, or on the other one if there is one, because slow motion
    /// usually belongs with the zoom. Otherwise two seconds from where you are now. Always within the
    /// chosen part.
    fn new_block(&self, at: Option<i64>) -> (i64, i64) {
        let (from, to) = (self.edit.from, self.edit.to);
        let other = self.block(Block::Zoom).or(self.block(Block::Slow)).filter(|_| at.is_none());
        other.unwrap_or_else(|| {
            let from = at.unwrap_or(self.now).clamp(from, (to - 2 * SEC).max(from));
            (from, (from + 2 * SEC).min(to))
        })
    }

    fn toggle_zoom(&mut self, at: Option<i64>) {
        self.pause();
        self.notice = None;
        let (from, to) = self.new_block(at);
        if self.edit.zoom.take().is_none() {
            self.edit.zoom = Some(Zoom { from, to, x: 0.5, y: 0.5, strength: 2.0 });
            self.seek(from);
        }
        self.show_part();
    }

    fn remove(&mut self, b: Block) {
        self.pause();
        (self.notice, self.spot) = (None, None);
        match b {
            Block::Zoom => self.edit.zoom = None,
            Block::Slow => self.edit.slow = None,
        }
        self.show_part();
    }

    /// Half speed, a quarter, and back to normal.
    fn next_speed(&mut self, at: Option<i64>) {
        self.pause();
        self.notice = None;
        let (from, to) = self.new_block(at);
        self.edit.slow = match self.edit.slow {
            None => Some(Slow { from, to, times: 2 }),
            Some(s) if s.times == 2 => Some(Slow { times: 4, ..s }),
            Some(_) => None,
        };
        self.show_part();
    }

    /// How many MB the chosen part will be.
    fn mb(&self) -> f64 {
        if self.edit.changes(self.info.duration) { self.info.mb(&self.edit, self.max_mb) } else { self.file_mb }
    }

    /// Put the chosen part on the clipboard, and delete the clip afterwards if asked.
    fn copy(&mut self, delete: bool) {
        let Some(source) = self.clips.get(self.index).cloned() else { return };
        if self.busy {
            return;
        }
        self.busy = true;
        self.notice = Notice::new("Saving", "", true);
        let (edit, mb) = (self.edit.clone(), self.max_mb);
        let whole = !edit.changes(self.info.duration);
        let h = self.window.0 as isize;
        let mon = unsafe { MonitorFromWindow(self.window, MONITOR_DEFAULTTONEAREST).0 as isize };
        std::thread::spawn(move || {
            let make = || -> Result<PathBuf> {
                // The whole clip as it is? Then the original is fine.
                if whole && !delete {
                    return Ok(source.clone());
                }
                let target = if delete { trash::place_for(&source)? } else { library::name_for_cut(&source) };
                if whole {
                    std::fs::copy(&source, &target)?;
                    trash::touch(&target)?;
                } else {
                    edit::save(&source, &target, &edit, mb, HMONITOR(mon as _))?;
                }
                Ok(target)
            };
            let target = make().inspect_err(|e| log(format!("cutting failed: {e}"))).ok();
            let delete = delete.then_some(if whole { Delete::Remove } else { Delete::ToTrash });
            let p = Box::into_raw(Box::new(Copied { source, target, delete })) as usize;
            unsafe { _ = PostMessageW(Some(HWND(h as _)), M_DONE, WPARAM(p), LPARAM(0)) };
        });
    }

    fn done(&mut self, c: Copied) {
        self.busy = false;
        let Some(target) = c.target else {
            self.notice = Notice::new("Saving failed", "See clippie.log", false);
            return;
        };
        if clipboard::put(self.window, &target).is_err() {
            // Not on the clipboard, so the clip stays where it is.
            let more = if c.delete.is_some() { "The clip is still here" } else { "The clip is in the folder" };
            self.notice = Notice::new("Copying failed", more, false);
            return;
        }
        let mb = library::megabytes(&target);
        log(format!("on clipboard: {} ({mb:.1} MB)", target.display()));
        if let Some(how) = c.delete {
            self.delete(c.source, how);
        }
        let title = if c.delete.is_some() { "Copied and deleted" } else { COPIED };
        self.notice = match clip::needs_nitro(mb) {
            None => Notice::new(title, "Paste with Ctrl+V", true),
            Some(nitro) => Notice::new(title, &format!("{mb:.0} MB, needs {nitro}"), false),
        };
    }

    /// Show the next clip and throw this one away as soon as the player lets go of it.
    fn delete(&mut self, clip: PathBuf, how: Delete) {
        if let Some(gone) = self.clips.iter().position(|p| *p == clip) {
            self.clips.remove(gone);
            let shown = self.index;
            self.index = index_without(gone, shown, self.clips.len());
            // Only load something else if you were still looking at this one.
            if gone == shown {
                self.pause();
                self.load();
            }
        }
        let h = self.window.0 as isize;
        std::thread::spawn(move || {
            let r = if how == Delete::Remove { trash::remove(&clip) } else { trash::take(&clip) };
            match r {
                Ok(()) => log(format!("deleted: {}", clip.display())),
                Err(e) => {
                    log(format!("could not delete {}: {e}", clip.display()));
                    unsafe { _ = PostMessageW(Some(HWND(h as _)), M_NOT_DELETED, WPARAM(0), LPARAM(0)) };
                }
            }
        });
    }

    /// Someone may have picked another folder or color in the settings window.
    fn check_settings(&mut self) -> bool {
        let s = settings::load();
        self.max_mb = s.max_mb;
        if s.color != palette().back {
            set_color(s.color);
            window::color_title_bar(self.window);
            window::set_background(self.crop, palette().frame());
        }
        self.key = s.key_name;
        if s.folder == self.folder || self.busy {
            return false;
        }
        self.clips = library::clips(&s.folder);
        self.folder = s.folder;
        self.index = 0;
        self.load();
        true
    }

    fn draw(&self, dc: HDC, w: i32, h: i32) {
        let (v, p) = (Canvas::new(dc, w, h, SCALE.get()), palette());
        v.fill(0.0, 0.0, W, self.height() + 2.0, p.back);
        let icon = |k: Button, glyph: &str, rgb: u32| v.text(glyph, self.button(k), ICON, Font::Icon, rgb, Align::Center);
        icon(Button::Folder, "\u{e838}", p.text);
        icon(Button::Settings, "\u{e713}", p.text);
        if let Some((t, area, align)) = self.hint() {
            v.text(&t, area, 14.0, Font::Regular, p.muted, align);
        }
        if let Some((label, _)) = update::button() {
            let r = self.button(Button::Update);
            v.fill(r.0, r.1, r.2, r.3, p.accent);
            v.text(label, r, 15.0, Font::Bold, p.on_accent, Align::Center);
        }
        if self.clips.is_empty() {
            self.draw_empty(&v, &p);
            v.done();
            return;
        }
        // Top: what you are looking at, and to the next one.
        let usable = |yes: bool| if yes { p.text } else { p.faint };
        icon(Button::Previous, "\u{e76b}", usable(self.index > 0));
        icon(Button::Next, "\u{e76c}", usable(self.index + 1 < self.clips.len()));
        let (name, when) = library::title(&self.clips[self.index]);
        let end = self.first_on_top() - 170.0;
        let x = (MARGIN + v.width(&name, 17.0, Font::Bold) + 12.0).min(end);
        v.text(&name, (MARGIN, TOP, end - MARGIN, TOP_H), 17.0, Font::Bold, p.text, Align::Left);
        v.text(&when, (x, TOP + 1.0, end - x, TOP_H), 15.0, Font::Regular, p.muted, Align::Left);

        // The timeline, and the tracks that belong to it.
        let side = |r: Rect, glyph: &str, rgb: u32| v.text(glyph, (MARGIN, r.1, 24.0, r.3), ICON, Font::Icon, rgb, Align::Left);
        let y = self.line_y();
        let (from, to) = (self.x_from(self.edit.from), self.x_from(self.edit.to));
        side(self.button(Button::Play), if self.playing() { "\u{e769}" } else { "\u{e768}" }, p.text);
        v.fill(LEFT, y, LINE, LINE_H, p.surface);
        v.fill(from, y, to - from, LINE_H, p.selection);
        for x in [from, to - GRIP] {
            v.fill(x, y, GRIP, LINE_H, p.text);
        }
        for (b, k, glyph) in [(Block::Zoom, Button::Zoom, "\u{e8a3}"), (Block::Slow, Button::Slow, "\u{ea79}")] {
            let (track, block) = (self.track(b), self.block(b));
            let y = track.1;
            v.fill(track.0, y, track.2, TRACK_H, p.surface);
            side(self.button(k), glyph, if block.is_some() { p.text } else { p.muted });
            let mut room = Some((LEFT + 12.0, 300.0, Align::Left));
            if let Some((from, to)) = block {
                let (a, e) = (self.x_from(from), self.x_from(to));
                let grip = block_grip(e - a);
                v.fill(a, y, e - a, TRACK_H, p.selection);
                for x in [a, e - grip] {
                    v.fill(x, y, grip, TRACK_H, p.text);
                }
                let value = match (b, self.edit.zoom, self.edit.slow) {
                    (Block::Zoom, Some(z), _) => speed(z.strength),
                    (Block::Slow, _, Some(s)) => speed(1.0 / s.times as f32),
                    _ => String::new(),
                };
                if e - a >= 52.0 {
                    v.text(&value, (a, y, e - a, TRACK_H), 13.0, Font::Bold, text_on(p.selection), Align::Center);
                }
                room = beside_block(a, e);
                let cross = self.button(Button::Remove(b));
                let on_it = self.spot == Some(Spot::Button(Button::Remove(b)));
                let inside = cross.0 > a && cross.0 < e;
                let rgb = if inside {
                    text_on(p.selection)
                } else if on_it {
                    p.text
                } else {
                    p.muted
                };
                v.text("\u{e711}", cross, 12.0, Font::Icon, rgb, Align::Center);
            }
            if let Some((x, w, align)) = room {
                v.text(self.track_hint(b), (x, y, w, TRACK_H), 13.0, Font::Regular, p.text, align);
            }
        }
        // Where you are now, through all of it.
        let (x, last) = (self.x_from(self.now), self.track(Block::Slow).1 + TRACK_H);
        v.fill(x - 2.0, y - 4.0, 4.0, last - y + 8.0, p.back);
        v.fill(x - 1.0, y - 4.0, 2.0, last - y + 8.0, p.text);

        // Bottom left: how loud every sound is.
        for (n, name) in self.voices.iter().enumerate() {
            let volume = self.edit.volumes[n];
            let (all, line) = self.slider(n);
            let (y, x) = (line.1 + BAR_H / 2.0, line.0 + line.2 * volume / LOUDEST);
            v.text(voice(name).1, all, ICON, Font::Icon, if volume > 0.0 { p.text } else { p.muted }, Align::Left);
            v.fill(line.0, y - 2.0, line.2, 4.0, p.surface);
            v.fill(line.0, y - 2.0, x - line.0, 4.0, p.selection);
            v.fill(x - 3.0, y - 9.0, 6.0, 18.0, p.text);
            // Only when it is not the way it was recorded, or when you are busy with it.
            if volume != 1.0 || self.spot == Some(Spot::Volume(n)) {
                let area = (line.0 + line.2 + 10.0, all.1, 44.0, BAR_H);
                v.text(&format!("{:.0}%", volume * 100.0), area, 14.0, Font::Regular, p.muted, Align::Left);
            }
        }

        // Bottom right: what you get, and the buttons to take it with you.
        let mb = self.mb();
        let (title, more, rgb) = match (&self.notice, clip::needs_nitro(mb)) {
            (Some(n), _) => (n.title.into(), n.more.clone(), if n.ok { p.muted } else { p.warning }),
            (None, Some(nitro)) => (seconds(self.edit.duration()), format!("{mb:.0} MB, needs {nitro}"), p.warning),
            _ => (seconds(self.edit.duration()), format!("{mb:.0} MB"), p.muted),
        };
        let first = self.button(Button::CopyAndDelete);
        let (x, y, w) = (first.0 - 20.0 - 190.0, first.1, 190.0);
        v.text(&title, (x, y + 2.0, w, 24.0), 17.0, Font::Bold, p.text, Align::Right);
        v.text(&more, (x, y + 25.0, w, 20.0), 14.0, Font::Regular, rgb, Align::Right);
        let button = |k: Button, glyph: &str, back: u32, front: u32| {
            let r = self.button(k);
            v.fill(r.0, r.1, r.2, r.3, back);
            v.text(glyph, r, 20.0, Font::Icon, front, Align::Center);
        };
        button(Button::CopyAndDelete, "\u{e8c8} \u{e74d}", p.surface, p.text);
        let copied = self.notice.as_ref().is_some_and(|n| n.ok && n.title.starts_with(COPIED));
        let copy = match (self.busy, copied) {
            (true, _) => "\u{e895}",
            (_, true) => "\u{e73e}",
            _ => "\u{e8c8}",
        };
        button(Button::Copy, copy, p.accent, p.on_accent);
        v.done();
    }

    /// Nothing to see: say how you get a clip, in the place where it will be.
    fn draw_empty(&self, v: &Canvas, p: &Palette) {
        let (_, y, _, h) = self.video_rect();
        v.fill(MARGIN, y, FULL, h, p.surface);
        let (title, more) = match &self.notice {
            Some(n) => (n.title, n.more.clone()),
            None => ("No clips yet", format!("Press {} in a game and your clip shows up here", self.key)),
        };
        let y = y + h / 2.0;
        v.text(title, (MARGIN, y - 34.0, FULL, 34.0), 24.0, Font::Bold, p.text, Align::Center);
        v.text(&more, (MARGIN, y + 2.0, FULL, 26.0), 15.0, Font::Regular, p.text, Align::Center);
    }

    /// The frame on the video: only when paused, at a moment where the zoom is active.
    fn update_crop(&self) {
        let z = self.zoom_in_view();
        unsafe {
            let Some(z) = z.filter(|_| IsWindowVisible(self.window).as_bool() && !IsIconic(self.window).as_bool()) else {
                _ = ShowWindow(self.crop, SW_HIDE);
                return;
            };
            let s = SCALE.get();
            let v = self.video_rect();
            let k = z.crop(z.strength);
            let mut p = POINT { x: ((v.0 + k.0 * v.2) * s) as i32, y: ((v.1 + k.1 * v.3) * s) as i32 };
            _ = ClientToScreen(self.window, &mut p);
            let (w, h) = ((k.2 * v.2 * s) as i32, (k.3 * v.3 * s) as i32);
            // Only a border: we cut the middle out of the little window.
            let d = (4.0 * s) as i32;
            let (whole, gap) = (CreateRectRgn(0, 0, w, h), CreateRectRgn(d, d, w - d, h - d));
            CombineRgn(Some(whole), Some(whole), Some(gap), RGN_DIFF);
            _ = DeleteObject(gap.into());
            SetWindowRgn(self.crop, Some(whole), true);
            _ = SetWindowPos(self.crop, None, p.x, p.y, w, h, SWP_NOACTIVATE | SWP_NOZORDER | SWP_SHOWWINDOW);
        }
    }

    fn button_at(&self, p: (f32, f32)) -> Option<Button> {
        // Without clips only the folder and the settings are there.
        let there = |k: &Button| match k {
            Button::Update => update::button().is_some(),
            Button::Remove(b) => self.block(*b).is_some(),
            Button::Folder | Button::Settings => true,
            _ => !self.clips.is_empty(),
        };
        BUTTONS.into_iter().find(|k| there(k) && in_rect(p, self.button(*k)))
    }

    /// A track with nothing on it yet: click there and it gets a block.
    fn empty_track_at(&self, p: (f32, f32)) -> Option<Block> {
        let here = |b: &Block| !self.clips.is_empty() && self.block(*b).is_none() && in_rect(p, self.track(*b));
        [Block::Zoom, Block::Slow].into_iter().find(here)
    }

    /// What is there to explain at this place?
    fn spot_at(&self, p: (f32, f32)) -> Option<Spot> {
        self.button_at(p).map(Spot::Button).or_else(|| match self.grip_at(p) {
            Drag::Block(b, _) => Some(Spot::Block(b)),
            _ => self
                .empty_track_at(p)
                .map(Spot::Track)
                .or_else(|| (0..self.voices.len()).find(|n| in_rect(p, self.slider(*n).0)).map(Spot::Volume)),
        })
    }

    /// The mouse is here, or gone. Returns whether that changes what you see.
    fn point_at(&mut self, p: Option<(f32, f32)>) -> bool {
        let spot = p.and_then(|p| self.spot_at(p));
        std::mem::replace(&mut self.spot, spot) != spot
    }

    /// What do you grab when you click here?
    fn grip_at(&self, p: (f32, f32)) -> Drag {
        if self.clips.is_empty() {
            return Drag::Nothing;
        }
        let y = self.line_y();
        let t = self.t_from(p.0);
        if in_rect(p, (LEFT - 10.0, y - 6.0, LINE + 20.0, LINE_H + 10.0)) {
            let half = GRIP / 2.0;
            let (dv, dt) = ((p.0 - self.x_from(self.edit.from) - half).abs(), (p.0 - self.x_from(self.edit.to) + half).abs());
            return if dv.min(dt) > 14.0 {
                Drag::Header
            } else if dv < dt {
                Drag::Start
            } else {
                Drag::End
            };
        }
        for b in [Block::Zoom, Block::Slow] {
            let Some((from, to)) = self.block(b) else { continue };
            let (a, e) = (self.x_from(from), self.x_from(to));
            // Easier to grab than it looks.
            let grip = 12f32.min((e - a) / 3.0);
            if !in_rect(p, (a - 8.0, self.track(b).1 - 2.0, e - a + 16.0, TRACK_H + 4.0)) {
                continue;
            }
            return Drag::Block(
                b,
                match p.0 {
                    x if x < a + grip => Grip::Start,
                    x if x > e - grip => Grip::End,
                    _ => Grip::Whole(t - from),
                },
            );
        }
        // Next to a block you go through the clip, like on the timeline.
        if [Block::Zoom, Block::Slow].into_iter().any(|b| self.block(b).is_some() && in_rect(p, self.track(b))) {
            return Drag::Header;
        }
        let on = |n: &usize| {
            let line = self.slider(*n).1;
            in_rect(p, (line.0 - 10.0, line.1, line.2 + 20.0, line.3))
        };
        (0..self.voices.len()).find(on).map_or(Drag::Nothing, Drag::Volume)
    }

    /// The blocks always stay within the chosen part.
    fn clamp_blocks(&mut self) {
        for b in [Block::Zoom, Block::Slow] {
            if let Some((from, to)) = self.block(b) {
                let length = (to - from).min(self.edit.to - self.edit.from);
                let from = from.clamp(self.edit.from, self.edit.to - length);
                self.set_block(b, from, from + length);
            }
        }
    }

    fn drag_to(&mut self, p: (f32, f32)) {
        let t = self.t_from(p.0);
        let short = SEC / 2;
        match self.drag {
            Drag::Nothing => return,
            Drag::Start => {
                let max = (self.edit.to - SEC).max(0);
                let s = self.info.keyframes.iter().copied().filter(|s| *s <= max).min_by_key(|s| (s - t).abs()).unwrap_or(0);
                if s != self.edit.from {
                    self.edit.from = s;
                    self.clamp_blocks();
                    self.seek(s);
                }
            }
            Drag::End => {
                self.edit.to = t.clamp((self.edit.from + SEC).min(self.info.duration), self.info.duration);
                self.clamp_blocks();
                self.seek(self.edit.to - SEC / 30);
            }
            Drag::Header => self.seek(t),
            Drag::Block(b, grip) => {
                let (first, last) = (self.edit.from, self.edit.to);
                let Some((from, to)) = self.block(b) else { return };
                let (from, to, dest) = match grip {
                    Grip::Start => {
                        let from = t.clamp(first, (to - short).max(first));
                        (from, to, from)
                    }
                    Grip::End => {
                        let to = t.clamp((from + short).min(last), last);
                        (from, to, to)
                    }
                    Grip::Whole(d) => {
                        let from = (t - d).clamp(first, (last - (to - from)).max(first));
                        (from, from + (self.block(b).map_or(0, |b| b.1 - b.0)), from)
                    }
                };
                self.set_block(b, from, to);
                self.seek(dest);
            }
            Drag::Volume(n) => {
                let line = self.slider(n).1;
                self.edit.volumes[n] = volume_at((p.0 - line.0) / line.2);
                self.sound.set(&self.edit.volumes, self.edit.slow);
            }
            Drag::Crop(dx, dy) => {
                let v = self.video_rect();
                if let Some(z) = &mut self.edit.zoom {
                    let m = 0.5 / z.strength;
                    z.x = ((p.0 - v.0) / v.2 + dx).clamp(m, 1.0 - m);
                    z.y = ((p.1 - v.1) / v.3 + dy).clamp(m, 1.0 - m);
                }
            }
        }
        self.notice = None;
    }

    /// Click on the video: with a frame you grab it (or drop it there), otherwise play/pause.
    fn click_video(&mut self, p: (f32, f32)) {
        let v = self.video_rect();
        let (x, y) = ((p.0 - v.0) / v.2, (p.1 - v.1) / v.3);
        let playing = self.playing();
        match &mut self.edit.zoom {
            Some(z) if !playing && self.now >= z.from && self.now <= z.to => {
                let k = z.crop(z.strength);
                let inner = x >= k.0 && x <= k.0 + k.2 && y >= k.1 && y <= k.1 + k.3;
                self.drag = if inner { Drag::Crop(k.0 + k.2 / 2.0 - x, k.1 + k.3 / 2.0 - y) } else { Drag::Crop(0.0, 0.0) };
                self.drag_to(p);
            }
            _ => self.play_or_pause(),
        }
    }

    fn scroll(&mut self, steps: f32) {
        if let Some(z) = &mut self.edit.zoom {
            z.strength = (z.strength * 1.12f32.powf(steps)).clamp(1.2, 5.0);
            let m = 0.5 / z.strength;
            z.x = z.x.clamp(m, 1.0 - m);
            z.y = z.y.clamp(m, 1.0 - m);
            self.notice = None;
        }
    }

    fn tick(&mut self) {
        if !self.playing() || !matches!(self.drag, Drag::Nothing | Drag::Volume(_)) {
            return;
        }
        let was = self.now;
        self.now = (unsafe { self.player.GetCurrentTime() } * SEC as f64) as i64;
        if self.now >= self.edit.to - SEC / 60 {
            self.sound.pause();
            self.seek(self.edit.from); // again from the start of the cut
        } else {
            let speed = self.edit.slow.map_or(1.0, |s| s.speed(self.now));
            if speed != self.speed && unsafe { self.player.SetPlaybackRate(speed) }.is_ok() {
                self.speed = speed;
            }
            self.sound.picture_at(self.now, self.now > was);
            self.show_part();
        }
    }

    fn browse(&mut self, dest: usize) {
        if dest < self.clips.len() && dest != self.index && !self.busy {
            self.index = dest;
            self.pause();
            self.load();
        }
    }
}

fn no_info() -> Info {
    Info { duration: 0, width: 16, height: 9, keyframes: vec![], frames: vec![] }
}

/// What a sound is called and its icon. An old clip has one sound, and one from someone else can have
/// a name that means nothing to you.
fn voice(name: &str) -> (&'static str, &'static str) {
    let ours =
        [(Part::Everything, "\u{e7f4}"), (Part::Game, "\u{e7fc}"), (Part::Discord, "\u{e95b}"), (Part::Microphone, "\u{e720}")];
    ours.iter().find(|p| p.0.name() == name).map_or((clip::MIX, "\u{e767}"), |p| (p.0.name(), p.1))
}

fn with_trimmer<T>(f: impl FnOnce(&mut Trimmer) -> T) -> Option<T> {
    TRIMMER.with(|t| t.try_borrow_mut().ok()?.as_mut().map(f))
}

/// Put everything in place after a different clip or screen. Outside `with_trimmer`, because
/// Windows sends messages of its own while moving.
pub fn arrange(h: HWND) {
    // The title bar and the edges take some room too.
    let (work, s) = (window::screen_of(h).rcWork, SCALE.get());
    let room = (work.bottom - work.top) as f32 / s - 40.0 - START - CONTROLS;
    with_trimmer(|t| t.video_max = room.clamp(200.0, FULL * 9.0 / 16.0));
    let Some((v, height, video, empty)) = with_trimmer(|t| (t.video_rect(), t.height(), t.video, t.clips.is_empty())) else {
        return;
    };
    window::resize(h, W, height);
    unsafe {
        _ = SetWindowPos(
            video,
            None,
            (v.0 * s) as i32,
            (v.1 * s) as i32,
            (v.2 * s) as i32,
            (v.3 * s) as i32,
            SWP_NOZORDER | SWP_NOACTIVATE | if empty { SWP_HIDEWINDOW } else { SWP_SHOWWINDOW },
        );
    }
}

fn show_in_folder() {
    let Some((clip, folder)) = with_trimmer(|t| (t.clips.get(t.index).cloned(), t.folder.clone())) else { return };
    let explorer = &mut std::process::Command::new("explorer.exe");
    _ = match clip {
        Some(p) => explorer.arg(format!("/select,{}", p.display())).spawn(),
        None => explorer.arg(folder).spawn(),
    };
}

fn refresh(h: HWND) {
    with_trimmer(|t| t.update_crop());
    window::repaint(h);
}

extern "system" fn crop_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe { DefWindowProcW(h, m, w, l) }
}

extern "system" fn video_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe {
        match m {
            WM_LBUTTONDOWN => {
                let mut p = [POINT { x: (l.0 & 0xffff) as i16 as i32, y: (l.0 >> 16 & 0xffff) as i16 as i32 }];
                let Ok(parent) = GetParent(h) else { return LRESULT(0) };
                MapWindowPoints(Some(h), Some(parent), &mut p);
                let s = SCALE.get();
                SetFocus(Some(parent)).ok();
                SetCapture(parent);
                with_trimmer(|t| t.click_video((p[0].x as f32 / s, p[0].y as f32 / s)));
                refresh(parent);
                LRESULT(0)
            }
            WM_ERASEBKGND => LRESULT(1),
            _ => DefWindowProcW(h, m, w, l),
        }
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
                with_trimmer(|t| t.draw(dc, r.right, r.bottom));
                _ = EndPaint(h, &ps);
            }
            WM_ERASEBKGND => return LRESULT(1),
            WM_LBUTTONDOWN => {
                let p = window::point(l);
                let button = with_trimmer(|t| t.button_at(p)).flatten();
                match button {
                    Some(Button::Previous) => {
                        with_trimmer(|t| t.browse(t.index.wrapping_sub(1)));
                        arrange(h);
                    }
                    Some(Button::Next) => {
                        with_trimmer(|t| t.browse(t.index + 1));
                        arrange(h);
                    }
                    Some(Button::Play) => _ = with_trimmer(Trimmer::play_or_pause),
                    Some(Button::Zoom) => _ = with_trimmer(|t| t.toggle_zoom(None)),
                    Some(Button::Slow) => _ = with_trimmer(|t| t.next_speed(None)),
                    Some(Button::Copy) => _ = with_trimmer(|t| t.copy(false)),
                    Some(Button::CopyAndDelete) => _ = with_trimmer(|t| t.copy(true)),
                    Some(Button::Folder) => show_in_folder(),
                    Some(Button::Update) => update::install(h),
                    Some(Button::Remove(b)) => _ = with_trimmer(|t| t.remove(b)),
                    Some(Button::Settings) => {
                        with_trimmer(|t| t.point_at(None));
                        if let Err(e) = pages::show(Page::Settings) {
                            log(format!("could not open the settings: {e}"));
                        }
                        return LRESULT(0);
                    }
                    None => {
                        SetCapture(h);
                        with_trimmer(|t| {
                            let at = Some(t.t_from(p.0));
                            match t.empty_track_at(p) {
                                Some(Block::Zoom) => return t.toggle_zoom(at),
                                Some(Block::Slow) => return t.next_speed(at),
                                None => {}
                            }
                            t.drag = t.grip_at(p);
                            // The volume you can change while you listen.
                            if !matches!(t.drag, Drag::Nothing | Drag::Volume(_)) {
                                t.pause();
                            }
                            t.drag_to(p);
                        });
                    }
                }
                refresh(h);
            }
            WM_MOUSEMOVE if w.0 & 1 != 0 => {
                with_trimmer(|t| t.drag_to(window::point(l)));
                refresh(h);
            }
            WM_MOUSEMOVE => {
                window::tell_when_mouse_leaves(h);
                if with_trimmer(|t| t.point_at(Some(window::point(l)))) == Some(true) {
                    window::repaint(h);
                }
            }
            WM_MOUSELEAVE => {
                with_trimmer(|t| t.point_at(None));
                window::repaint(h);
            }
            WM_LBUTTONUP => {
                _ = ReleaseCapture();
                with_trimmer(|t| t.drag = Drag::Nothing);
            }
            WM_MOUSEWHEEL => {
                with_trimmer(|t| t.scroll((w.0 >> 16) as i16 as f32 / 120.0));
                refresh(h);
            }
            WM_SETCURSOR if l.0 & 0xffff == HTCLIENT as isize && HWND(w.0 as _) == h => {
                let p = window::cursor(h);
                let c = with_trimmer(|t| {
                    if t.button_at(p).is_some() || t.empty_track_at(p).is_some() {
                        IDC_HAND
                    } else {
                        match t.grip_at(p) {
                            Drag::Start | Drag::End | Drag::Block(_, Grip::Start | Grip::End) => IDC_SIZEWE,
                            Drag::Block(..) => IDC_SIZEALL,
                            Drag::Volume(_) => IDC_HAND,
                            _ => IDC_ARROW,
                        }
                    }
                });
                SetCursor(LoadCursorW(None, c.unwrap_or(IDC_ARROW)).ok());
                return LRESULT(1);
            }
            WM_KEYDOWN => {
                match VIRTUAL_KEY(w.0 as u16) {
                    VK_SPACE => _ = with_trimmer(Trimmer::play_or_pause),
                    VK_RETURN => _ = with_trimmer(|t| t.copy(false)),
                    VK_ESCAPE => _ = DestroyWindow(h),
                    VK_LEFT => {
                        with_trimmer(|t| t.browse(t.index.wrapping_sub(1)));
                        arrange(h);
                    }
                    VK_RIGHT => {
                        with_trimmer(|t| t.browse(t.index + 1));
                        arrange(h);
                    }
                    _ => return LRESULT(0),
                }
                refresh(h);
            }
            WM_TIMER => {
                let was = with_trimmer(|t| t.now);
                with_trimmer(Trimmer::tick);
                if was != with_trimmer(|t| t.now) {
                    refresh(h);
                }
            }
            M_FRAME => {
                with_trimmer(|t| {
                    if !t.playing() {
                        // A moment later, because the player does nothing if it is there already.
                        t.seek(t.now + MS);
                    }
                });
                refresh(h);
            }
            M_DONE => {
                let c = *Box::from_raw(w.0 as *mut Copied);
                with_trimmer(|t| t.done(c));
                arrange(h);
                refresh(h);
                if update::ready() {
                    pages::update_is_in();
                }
            }
            M_VOICES => {
                let v = *Box::from_raw(w.0 as *mut Voices);
                with_trimmer(|t| t.voices_are_in(v));
                refresh(h);
            }
            M_NOT_DELETED => {
                with_trimmer(|t| t.notice = Notice::new("Copied", "Could not delete the clip", false));
                refresh(h);
            }
            WM_ACTIVATE if w.0 & 0xffff != 0 => {
                if with_trimmer(Trimmer::check_settings) == Some(true) {
                    arrange(h);
                }
                refresh(h);
            }
            WM_SHOWWINDOW if w.0 == 0 => {
                // The settings are in front now.
                with_trimmer(|t| {
                    t.pause();
                    _ = ShowWindow(t.crop, SW_HIDE);
                });
            }
            pages::M_SHOW => return pages::answer(w),
            pages::M_UPDATE => pages::update_is_in(),
            WM_MOVE | WM_SIZE => _ = with_trimmer(|t| t.update_crop()),
            WM_DPICHANGED => {
                window::dpi_changed(h, w, l);
                arrange(h);
                with_trimmer(|t| t.show_part());
                refresh(h);
            }
            WM_DESTROY => PostQuitMessage(0),
            _ => return DefWindowProcW(h, m, w, l),
        }
    }
    LRESULT(0)
}

/// Make the window, with this clip or the newest one.
pub fn create(path: Option<PathBuf>) -> Result<HWND> {
    trash::clean_up();
    unsafe {
        MFStartup(MF_VERSION, MFSTARTUP_FULL)?;
        let settings = settings::load();
        set_color(settings.color);
        let mut clips = library::clips(&settings.folder);
        let mut index = 0;
        if let Some(p) = path {
            index = clips.iter().position(|c| *c == p).unwrap_or_else(|| {
                clips.insert(0, p);
                0
            });
        }
        let h = window::create(CLASS, NAME, proc)?;
        let inst = window::register(w!("ClippieVideo"), video_proc, HBRUSH::default())?;
        window::register(CROP, crop_proc, CreateSolidBrush(color(palette().frame())))?;
        let child = |ex: WINDOW_EX_STYLE, class: PCWSTR, style: WINDOW_STYLE| {
            CreateWindowExW(ex, class, None, style, 0, 0, 10, 10, Some(h), None, Some(inst), None)
        };
        let video = child(WINDOW_EX_STYLE(0), w!("ClippieVideo"), WS_CHILD | WS_CLIPSIBLINGS)?;
        let crop = child(WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW, CROP, WS_POPUP)?;
        _ = SetLayeredWindowAttributes(crop, COLORREF(0), 255, LWA_ALPHA);

        let mut a = None;
        MFCreateAttributes(&mut a, 3)?;
        let a = a.unwrap();
        let n: IMFMediaEngineNotify = Signals(h.0 as isize).into();
        a.SetUnknown(&MF_MEDIA_ENGINE_CALLBACK, &n)?;
        a.SetUINT64(&MF_MEDIA_ENGINE_PLAYBACK_HWND, video.0 as u64)?;
        a.SetUINT32(&MF_MEDIA_ENGINE_VIDEO_OUTPUT_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM.0 as u32)?;
        let f: IMFMediaEngineClassFactory = CoCreateInstance(&CLSID_MFMediaEngineClassFactory, None, CLSCTX_INPROC_SERVER)?;
        let player = f.CreateInstance(0, &a)?;
        // You hear the sounds from our own mixer.
        player.SetMuted(true)?;
        let mut t = Trimmer {
            window: h,
            video,
            crop,
            player,
            sound: Player::start(),
            clips,
            index,
            info: no_info(),
            file_mb: 0.0,
            edit: Edit::default(),
            voices: vec![],
            now: 0,
            speed: 1.0,
            video_max: FULL * 9.0 / 16.0,
            drag: Drag::Nothing,
            spot: None,
            busy: false,
            notice: None,
            key: settings.key_name,
            folder: settings.folder,
            max_mb: settings.max_mb,
        };
        t.load();
        TRIMMER.set(Some(t));
        arrange(h);
        Ok(h)
    }
}

/// The window is gone: let go of the player.
/// Is a clip being saved right now?
pub fn busy() -> bool {
    with_trimmer(|t| t.busy) == Some(true)
}

pub fn close() {
    if let Some(t) = TRIMMER.take() {
        t.sound.pause();
        unsafe { _ = t.player.Shutdown() };
    }
}

#[cfg(test)]
mod test {
    use super::*;
    #[test]
    fn deleting_keeps_you_at_the_same_clip() {
        // The one you look at: the next one takes its place, or the previous one at the end.
        assert_eq!((index_without(1, 1, 3), index_without(3, 3, 3), index_without(0, 0, 0)), (1, 2, 0));
        // Browsed on while it was still saving: stay there.
        assert_eq!((index_without(0, 2, 3), index_without(2, 0, 3)), (1, 0));
    }

    #[test]
    fn text_on_a_track_never_covers_the_block() {
        for (a, e) in [(LEFT, LEFT + 17.0), (500.0, 561.0), (RIGHT - 60.0, RIGHT), (390.0, 760.0)] {
            let (x, w, _) = beside_block(a, e).unwrap();
            assert!(x >= LEFT && x + w <= RIGHT, "{a} {e}: {x} {w}");
            assert!(x >= e || x + w <= a, "{a} {e}: {x} {w}");
            assert!(block_grip(e - a) * 3.0 <= e - a);
        }
        assert!(beside_block(LEFT, RIGHT).is_none());
    }

    #[test]
    fn there_is_always_a_cross_you_can_click() {
        for (a, e) in [(LEFT, LEFT + 17.0), (500.0, 561.0), (RIGHT - 60.0, RIGHT), (LEFT, RIGHT), (LEFT + 20.0, RIGHT - 20.0)] {
            let x = cross_at(a, e);
            assert!(x >= LEFT && x + CROSS <= RIGHT, "{a} {e}: {x}");
            // Never on the ends, because those are for dragging.
            for end in [a, e] {
                assert!(x + CROSS <= end - AWAY + 0.1 || x >= end + AWAY - 0.1, "{a} {e}: {x}");
            }
        }
    }

    #[test]
    fn what_a_block_does() {
        assert_eq!([2.0, 2.5, 0.5, 0.25, 1.2].map(speed), ["2x", "2.5x", "0.5x", "0.25x", "1.2x"]);
    }

    #[test]
    fn a_slider_holds_on_to_100_percent() {
        assert_eq!([-1.0, 0.0, 0.25, 0.48, 0.5, 0.53, 0.75, 2.0].map(volume_at), [0.0, 0.0, 0.5, 1.0, 1.0, 1.0, 1.5, 2.0]);
    }

    #[test]
    fn an_old_sound_gets_a_name_you_understand() {
        assert_eq!(["Game", "SoundHandler", "", clip::MIX].map(|n| voice(n).0), ["Game", "Sound", "Sound", "Sound"]);
    }

    #[test]
    fn times() {
        assert_eq!([SEC, 95 * SEC / 10, 10 * SEC, 65 * SEC].map(seconds), ["1 s", "9.5 s", "10 s", "65 s"]);
    }
}
