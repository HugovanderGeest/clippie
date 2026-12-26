//! The window to shorten a clip and zoom in.
//!
//! The video on top, below it a timeline with two grips, and one button that puts the cut on the
//! clipboard. Zooming in: a frame on the video for where, and a block on the timeline for when.
use crate::clipboard;
use crate::clock::SEC;
use crate::draw::*;
use crate::edit::{self, Info, Zoom};
use crate::settings::{self, log};
use crate::window::{self, Rect, SCALE, in_rect};
use crate::{clip, library, trash};
use std::cell::RefCell;
use std::path::PathBuf;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

const CLASS: PCWSTR = w!("ClipperTrimmer");
const CROP: PCWSTR = w!("ClipperFrame");
const M_DONE: u32 = WM_APP + 1;
const M_FRAME: u32 = WM_APP + 2;
const M_NOT_DELETED: u32 = WM_APP + 4;
const TICK: usize = 1;
const COPIED: &str = "Copied";

// Sizes in points (96 dpi).
const W: f32 = 1000.0;
const MARGIN: f32 = 40.0;
const FULL: f32 = W - 2.0 * MARGIN;
const VIDEO_Y: f32 = 76.0;
const VIDEO_MAX: f32 = 518.0;
const LINE_H: f32 = 44.0;
const ZOOM_H: f32 = 26.0;
const GRIP: f32 = 12.0;
const BUTTON_H: f32 = 48.0;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Drag {
    Nothing,
    Start,
    End,
    Header,
    ZoomStart,
    ZoomEnd,
    /// Distance from the mouse to the start of the block.
    ZoomWhole(i64),
    /// Offset between the mouse and the center of the frame.
    Crop(f32, f32),
}

#[derive(Clone, Copy, PartialEq)]
enum Button {
    Play,
    Zoom,
    Copy,
    CopyAndDelete,
    Previous,
    Next,
    Folder,
    Settings,
}

const BUTTONS: [Button; 8] = [
    Button::Play,
    Button::Zoom,
    Button::CopyAndDelete,
    Button::Copy,
    Button::Previous,
    Button::Next,
    Button::Folder,
    Button::Settings,
];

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
    player: IMFMediaEngine,
    clips: Vec<PathBuf>,
    index: usize,
    info: Info,
    from: i64,
    to: i64,
    now: i64,
    zoom: Option<Zoom>,
    drag: Drag,
    busy: bool,
    notice: Option<(String, bool)>,
    folder: PathBuf,
    max_mb: f64,
}

thread_local!(static TRIMMER: RefCell<Option<Trimmer>> = const { RefCell::new(None) });

#[implement(IMFMediaEngineNotify)]
struct Signals(isize);
impl IMFMediaEngineNotify_Impl for Signals_Impl {
    fn EventNotify(&self, event: u32, _: usize, _: u32) -> Result<()> {
        if event == MF_MEDIA_ENGINE_EVENT_LOADEDMETADATA.0 as u32 {
            unsafe { _ = PostMessageW(Some(HWND(self.0 as _)), M_FRAME, WPARAM(0), LPARAM(0)) };
        }
        Ok(())
    }
}

/// Which clip to show after clip `gone` left the list.
fn index_without(gone: usize, shown: usize, left: usize) -> usize {
    (shown - usize::from(gone < shown)).min(left.saturating_sub(1))
}

fn clock_text(t: i64) -> String {
    let d = (t + SEC / 20) * 10 / SEC;
    format!("{}:{:02}.{}", d / 600, d / 10 % 60, d % 10)
}

fn seconds(t: i64) -> String {
    let d = (t + SEC / 20) * 10 / SEC;
    if d % 10 == 0 { format!("{} seconds", d / 10) } else { format!("{}.{} seconds", d / 10, d % 10) }
}

/// How wide the grips of the zoom block are: there has to be something left between them.
fn zoom_grip(width: f32) -> f32 {
    GRIP.min(width / 3.0)
}

/// How long the zoom takes, next to the block or in it: the text, from where, how wide.
fn zoom_label(a: f32, e: f32, length: i64) -> (String, (f32, f32), Align) {
    const HINT_W: f32 = 340.0;
    let hint = format!("Zoom: {}. Drag the ends to make it longer.", seconds(length));
    if e + 12.0 + HINT_W <= W - MARGIN {
        (hint, (e + 12.0, HINT_W), Align::Left)
    } else if a - 12.0 - HINT_W >= MARGIN {
        (hint, (a - 12.0 - HINT_W, HINT_W), Align::Right)
    } else {
        (format!("Zoom: {}", seconds(length)), (a + GRIP, e - a - 2.0 * GRIP), Align::Center)
    }
}

impl Trimmer {
    fn video_h(&self) -> f32 {
        (FULL * self.info.height as f32 / self.info.width.max(1) as f32).min(VIDEO_MAX)
    }
    /// The video itself, centered in its space.
    fn video_rect(&self) -> Rect {
        let h = self.video_h();
        let w = (h * self.info.width as f32 / self.info.height.max(1) as f32).min(FULL);
        (MARGIN + (FULL - w) / 2.0, VIDEO_Y, w, h)
    }
    fn line_y(&self) -> f32 {
        VIDEO_Y + self.video_h() + 28.0
    }
    fn bottom_y(&self) -> f32 {
        self.line_y() + LINE_H + 8.0 + ZOOM_H + 24.0
    }
    fn height(&self) -> f32 {
        self.bottom_y() + BUTTON_H + 36.0
    }
    fn button(&self, k: Button) -> Rect {
        let y = self.bottom_y();
        // From the right edge: how far, and how wide.
        let bottom = |right: f32, w: f32| (W - MARGIN - right - w, y, w, BUTTON_H);
        let top = |x: f32, w: f32| (x, 24.0, w, 36.0);
        match k {
            Button::Copy => bottom(0.0, 140.0),
            Button::CopyAndDelete => bottom(152.0, 170.0),
            Button::Zoom => bottom(334.0, 140.0),
            Button::Play => bottom(486.0, BUTTON_H),
            Button::Previous => top(MARGIN - 8.0, 36.0),
            Button::Next => top(MARGIN + 28.0, 36.0),
            Button::Folder => top(W - MARGIN - 36.0 - 130.0, 120.0),
            Button::Settings => top(W - MARGIN - 28.0, 36.0),
        }
    }
    fn x_from(&self, t: i64) -> f32 {
        MARGIN + FULL * (t as f64 / self.info.duration.max(1) as f64) as f32
    }
    fn t_from(&self, x: f32) -> i64 {
        (((x - MARGIN) / FULL).clamp(0.0, 1.0) as f64 * self.info.duration as f64) as i64
    }
    fn playing(&self) -> bool {
        unsafe { !self.player.IsPaused().as_bool() }
    }

    fn load(&mut self) {
        let Some(path) = self.clips.get(self.index) else {
            // Nothing left: let go of the last file.
            self.info = Info { duration: 0, width: 16, height: 9, keyframes: vec![], frames: vec![] };
            self.zoom = None;
            unsafe {
                _ = self.player.SetSource(&BSTR::new());
                _ = self.player.Load();
            }
            return;
        };
        match edit::info(path) {
            Ok(i) => {
                self.info = i;
                self.notice = None;
            }
            Err(e) => {
                log(format!("could not open {}: {e}", path.display()));
                self.notice = Some(("Can't open this clip".into(), false));
            }
        }
        // The good part is almost always right before you pressed F2: start with the last 10 seconds.
        self.to = self.info.duration;
        self.from = self.snap(self.to - 10 * SEC);
        self.now = self.from;
        self.zoom = None;
        unsafe {
            _ = self.player.SetSource(&BSTR::from(path.to_string_lossy().as_ref()));
            _ = self.player.Load();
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
        let (x, y, w, h) = self.zoom.filter(|_| self.playing()).map_or((0.0, 0.0, 1.0, 1.0), |z| z.part(self.now));
        let v = self.video_rect();
        let s = SCALE.get();
        let target = RECT { left: 0, top: 0, right: (v.2 * s) as i32, bottom: (v.3 * s) as i32 };
        let source = MFVideoNormalizedRect { left: x, top: y, right: x + w, bottom: y + h };
        if let Ok(ex) = self.player.cast::<IMFMediaEngineEx>() {
            unsafe { _ = ex.UpdateVideoStream(Some(&source), Some(&target), None) };
        }
    }

    fn play_or_pause(&mut self) {
        unsafe {
            if self.playing() {
                _ = self.player.Pause();
            } else {
                if self.now < self.from || self.now >= self.to - SEC / 20 {
                    self.seek(self.from);
                }
                _ = self.player.Play();
            }
        }
        self.show_part();
    }

    fn toggle_zoom(&mut self) {
        unsafe { _ = self.player.Pause() };
        self.notice = None;
        if self.zoom.take().is_none() {
            // Two seconds from where you are now, within the chosen part.
            let from = self.now.clamp(self.from, (self.to - 2 * SEC).max(self.from));
            self.zoom = Some(Zoom { from, to: (from + 2 * SEC).min(self.to), x: 0.5, y: 0.5, strength: 2.0 });
            self.seek(from);
        }
        self.show_part();
    }

    /// How many MB the chosen part will be.
    fn mb(&self) -> f64 {
        self.info.mb(self.from, self.to, self.zoom.is_some(), self.max_mb)
    }

    /// Put the chosen part on the clipboard, and delete the clip afterwards if asked.
    fn copy(&mut self, delete: bool) {
        let Some(source) = self.clips.get(self.index).cloned() else { return };
        if self.busy {
            return;
        }
        self.busy = true;
        self.notice = Some(("Saving...".into(), true));
        let (from, to, zoom, mb) = (self.from, self.to, self.zoom, self.max_mb);
        let whole = zoom.is_none() && from == 0 && to >= self.info.duration;
        let h = self.window.0 as isize;
        let mon = unsafe { MonitorFromWindow(self.window, MONITOR_DEFAULTTONEAREST).0 as isize };
        std::thread::spawn(move || {
            let make = || -> Result<PathBuf> {
                // The whole clip without zoom? Then the original is fine.
                if whole && !delete {
                    return Ok(source.clone());
                }
                let target = if delete { trash::place_for(&source)? } else { library::name_for_cut(&source) };
                if whole {
                    std::fs::copy(&source, &target)?;
                    trash::touch(&target)?;
                } else {
                    edit::save(&source, &target, from, to, zoom, mb, HMONITOR(mon as _))?;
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
            self.notice = Some(("Saving failed, see clipper.log".into(), false));
            return;
        };
        if clipboard::put(self.window, &target).is_err() {
            // Not on the clipboard, so the clip stays where it is.
            let t = if c.delete.is_some() { "Copying failed, the clip is still here" } else { "Saved, but copying failed" };
            self.notice = Some((t.into(), false));
            return;
        }
        let mb = library::megabytes(&target);
        log(format!("on clipboard: {} ({mb:.1} MB)", target.display()));
        if let Some(how) = c.delete {
            self.delete(c.source, how);
        }
        let what = if c.delete.is_some() { "Copied and deleted" } else { COPIED };
        self.notice = Some(match clip::needs_nitro(mb) {
            None => (format!("{what} ({mb:.1} MB). Paste with Ctrl+V."), true),
            Some(nitro) => (format!("{what}. {mb:.0} MB, needs {nitro}."), false),
        });
    }

    /// Show the next clip and throw this one away as soon as the player lets go of it.
    fn delete(&mut self, clip: PathBuf, how: Delete) {
        if let Some(gone) = self.clips.iter().position(|p| *p == clip) {
            self.clips.remove(gone);
            let shown = self.index;
            self.index = index_without(gone, shown, self.clips.len());
            // Only load something else if you were still looking at this one.
            if gone == shown {
                unsafe { _ = self.player.Pause() };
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
        let icon = |k: Button, glyph: &str, on: bool| {
            v.text(glyph, self.button(k), 16.0, Font::Icon, if on { p.text } else { p.faint }, Align::Center);
        };
        icon(Button::Settings, "\u{e713}", true);
        let folder = if self.clips.is_empty() { "Open folder" } else { "Show in folder" };
        v.text(folder, self.button(Button::Folder), 15.0, Font::Regular, p.muted, Align::Right);
        if self.clips.is_empty() {
            let y = (self.height() - 60.0) / 2.0;
            let title = if self.notice.is_some() { "No clips left" } else { "No clips yet" };
            v.text(title, (0.0, y, W, 40.0), 28.0, Font::Bold, p.text, Align::Center);
            let hint = "Start a game and press F2. Your clip will show up here.";
            let (t, rgb) = self.notice.as_ref().map_or((hint, p.muted), |n| (n.0.as_str(), if n.1 { p.good } else { p.warning }));
            v.text(t, (0.0, y + 44.0, W, 28.0), 17.0, Font::Regular, rgb, Align::Center);
            v.done();
            return;
        }
        // Top: browse and name.
        icon(Button::Previous, "\u{e76b}", self.index > 0);
        icon(Button::Next, "\u{e76c}", self.index + 1 < self.clips.len());
        let name = self.clips[self.index].file_stem().unwrap_or_default().to_string_lossy().to_string();
        v.text(&name, (MARGIN + 76.0, 24.0, 640.0, 36.0), 17.0, Font::Bold, p.text, Align::Left);

        // Timeline.
        let y = self.line_y();
        let (left, right) = (self.x_from(self.from), self.x_from(self.to));
        v.fill(MARGIN, y, FULL, LINE_H, p.surface);
        v.fill(left, y, right - left, LINE_H, p.selection);
        for x in [left, right - GRIP] {
            v.fill(x, y, GRIP, LINE_H, p.text);
            v.fill(x + GRIP / 2.0 - 1.0, y + 14.0, 2.0, LINE_H - 28.0, p.back);
        }
        if let Some(z) = self.zoom {
            // The same grips as above, so you can see that you can make it longer.
            let (a, e, y) = (self.x_from(z.from), self.x_from(z.to), y + LINE_H + 8.0);
            let grip = zoom_grip(e - a);
            v.fill(a, y, e - a, ZOOM_H, p.selection);
            for x in [a, e - grip] {
                v.fill(x, y, grip, ZOOM_H, p.text);
                v.fill(x + grip / 2.0 - 1.0, y + 8.0, 2.0, ZOOM_H - 16.0, p.back);
            }
            let (text, area, align) = zoom_label(a, e, z.to - z.from);
            let rgb = if matches!(align, Align::Center) { text_on(p.selection) } else { p.muted };
            v.text(&text, (area.0, y, area.1, ZOOM_H), 14.0, Font::Regular, rgb, align);
        }
        let x = self.x_from(self.now);
        v.fill(x - 2.0, y - 6.0, 4.0, LINE_H + 12.0, p.back);
        v.fill(x - 1.0, y - 6.0, 2.0, LINE_H + 12.0, p.text);

        // Bottom: what is selected, and the buttons.
        let y = self.bottom_y();
        v.text(&seconds(self.to - self.from), (MARGIN, y - 4.0, 380.0, 30.0), 22.0, Font::Bold, p.text, Align::Left);
        let mb = self.mb();
        let (sub, rgb) = match (&self.notice, self.zoom, clip::needs_nitro(mb)) {
            (Some((t, ok)), ..) => (t.clone(), if *ok { p.good } else { p.warning }),
            (None, _, Some(nitro)) => (format!("About {mb:.0} MB: on Discord this needs {nitro}"), p.warning),
            (None, Some(z), _) if self.now >= z.from && self.now <= z.to => {
                ("Drag the frame, scroll to resize it".into(), p.muted)
            }
            (None, Some(_), _) => ("Click the zoom block to see the frame".into(), p.muted),
            _ => (format!("{} to {}, about {mb:.0} MB", clock_text(self.from), clock_text(self.to)), p.muted),
        };
        v.text(&sub, (MARGIN, y + 26.0, 380.0, 24.0), 15.0, Font::Regular, rgb, Align::Left);
        let button = |k: Button, t: &str, main: bool, font: Font| {
            let r = self.button(k);
            v.fill(r.0, r.1, r.2, r.3, if main { p.accent } else { p.surface });
            v.text(t, r, 16.0, font, if main { p.on_accent } else { p.text }, Align::Center);
        };
        button(Button::Play, if self.playing() { "\u{e769}" } else { "\u{e768}" }, false, Font::Icon);
        button(Button::Zoom, if self.zoom.is_some() { "Remove zoom" } else { "Zoom in" }, false, Font::Bold);
        button(Button::CopyAndDelete, "Copy and delete", false, Font::Bold);
        let copied = matches!(&self.notice, Some((t, true)) if t.starts_with(COPIED));
        let copy = match (self.busy, copied) {
            (true, _) => "Saving...",
            (_, true) => COPIED,
            _ => "Copy",
        };
        button(Button::Copy, copy, true, Font::Bold);
        v.done();
    }

    /// The frame on the video: only when paused, at a moment where the zoom is active.
    fn update_crop(&self) {
        let z = self.zoom.filter(|z| !self.playing() && self.now >= z.from && self.now <= z.to);
        unsafe {
            let Some(z) = z.filter(|_| !IsIconic(self.window).as_bool()) else {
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
        let there = |k: &Button| !self.clips.is_empty() || matches!(k, Button::Folder | Button::Settings);
        BUTTONS.into_iter().find(|k| there(k) && in_rect(p, self.button(*k)))
    }

    /// What do you grab when you click here?
    fn grip_at(&self, p: (f32, f32)) -> Drag {
        if self.clips.is_empty() {
            return Drag::Nothing;
        }
        let y = self.line_y();
        let t = self.t_from(p.0);
        if in_rect(p, (0.0, y - 6.0, W, LINE_H + 10.0)) {
            let (dv, dt) = ((p.0 - self.x_from(self.from) - 6.0).abs(), (p.0 - self.x_from(self.to) + 6.0).abs());
            return if dv.min(dt) > 14.0 {
                Drag::Header
            } else if dv < dt {
                Drag::Start
            } else {
                Drag::End
            };
        }
        if let Some(z) = self.zoom
            && in_rect(p, (0.0, y + LINE_H + 4.0, W, ZOOM_H + 10.0))
        {
            let (a, e) = (self.x_from(z.from), self.x_from(z.to));
            let grip = zoom_grip(e - a);
            if p.0 > a - 10.0 && p.0 < a + grip {
                return Drag::ZoomStart;
            } else if p.0 > e - grip && p.0 < e + 10.0 {
                return Drag::ZoomEnd;
            } else if p.0 > a && p.0 < e {
                return Drag::ZoomWhole(t - z.from);
            }
        }
        Drag::Nothing
    }

    /// The zoom block always stays within the chosen part.
    fn clamp_zoom(&mut self) {
        if let Some(z) = &mut self.zoom {
            let l = (z.to - z.from).min(self.to - self.from);
            z.from = z.from.clamp(self.from, self.to - l);
            z.to = z.from + l;
        }
    }

    fn drag_to(&mut self, p: (f32, f32)) {
        let t = self.t_from(p.0);
        let short = SEC / 2;
        match self.drag {
            Drag::Nothing => return,
            Drag::Start => {
                let max = self.to - SEC;
                let s =
                    self.info.keyframes.iter().copied().filter(|s| *s <= max.max(0)).min_by_key(|s| (s - t).abs()).unwrap_or(0);
                if s != self.from {
                    self.from = s;
                    self.clamp_zoom();
                    self.seek(s);
                }
            }
            Drag::End => {
                self.to = t.clamp((self.from + SEC).min(self.info.duration), self.info.duration);
                self.clamp_zoom();
                self.seek(self.to - SEC / 30);
            }
            Drag::Header => self.seek(t),
            Drag::ZoomStart | Drag::ZoomEnd | Drag::ZoomWhole(_) => {
                let (from, to) = (self.from, self.to);
                let Some(z) = &mut self.zoom else { return };
                let dest = match self.drag {
                    Drag::ZoomStart => {
                        z.from = t.clamp(from, (z.to - short).max(from));
                        z.from
                    }
                    Drag::ZoomEnd => {
                        z.to = t.clamp((z.from + short).min(to), to);
                        z.to
                    }
                    Drag::ZoomWhole(d) => {
                        let l = z.to - z.from;
                        z.from = (t - d).clamp(from, (to - l).max(from));
                        z.to = z.from + l;
                        z.from
                    }
                    _ => return,
                };
                self.seek(dest);
            }
            Drag::Crop(dx, dy) => {
                let v = self.video_rect();
                if let Some(z) = &mut self.zoom {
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
        match &mut self.zoom {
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
        if let Some(z) = &mut self.zoom {
            z.strength = (z.strength * 1.12f32.powf(steps)).clamp(1.2, 5.0);
            let m = 0.5 / z.strength;
            z.x = z.x.clamp(m, 1.0 - m);
            z.y = z.y.clamp(m, 1.0 - m);
            self.notice = None;
        }
    }

    fn tick(&mut self) {
        if !self.playing() || self.drag != Drag::Nothing {
            return;
        }
        self.now = (unsafe { self.player.GetCurrentTime() } * SEC as f64) as i64;
        if self.now >= self.to - SEC / 60 {
            self.seek(self.from); // again from the start of the cut
        } else {
            self.show_part();
        }
    }

    fn browse(&mut self, dest: usize) {
        if dest < self.clips.len() && dest != self.index && !self.busy {
            self.index = dest;
            unsafe { _ = self.player.Pause() };
            self.load();
        }
    }
}

fn with_trimmer<T>(f: impl FnOnce(&mut Trimmer) -> T) -> Option<T> {
    TRIMMER.with(|t| t.try_borrow_mut().ok()?.as_mut().map(f))
}

/// Put everything in place after a different clip or screen. Outside `with_trimmer`, because
/// Windows sends messages of its own while moving.
fn arrange(h: HWND) {
    let Some((v, height, video, empty)) = with_trimmer(|t| (t.video_rect(), t.height(), t.video, t.clips.is_empty())) else {
        return;
    };
    window::resize(h, W, height);
    let s = SCALE.get();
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
                    Some(Button::Zoom) => _ = with_trimmer(Trimmer::toggle_zoom),
                    Some(Button::Copy) => _ = with_trimmer(|t| t.copy(false)),
                    Some(Button::CopyAndDelete) => _ = with_trimmer(|t| t.copy(true)),
                    Some(Button::Folder) => show_in_folder(),
                    Some(Button::Settings) => {
                        let exe = std::env::current_exe().unwrap_or_default();
                        _ = std::process::Command::new(exe).arg("--settings").spawn();
                    }
                    None => {
                        SetCapture(h);
                        with_trimmer(|t| {
                            t.drag = t.grip_at(p);
                            if t.drag != Drag::Nothing {
                                _ = t.player.Pause();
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
                    if t.button_at(p).is_some() {
                        IDC_HAND
                    } else {
                        match t.grip_at(p) {
                            Drag::Start | Drag::End | Drag::ZoomStart | Drag::ZoomEnd => IDC_SIZEWE,
                            Drag::ZoomWhole(_) => IDC_SIZEALL,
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
                with_trimmer(|t| t.seek(t.now));
                refresh(h);
            }
            M_DONE => {
                let c = *Box::from_raw(w.0 as *mut Copied);
                with_trimmer(|t| t.done(c));
                arrange(h);
                refresh(h);
            }
            M_NOT_DELETED => {
                with_trimmer(|t| t.notice = Some(("Copied, but the clip could not be deleted".into(), false)));
                refresh(h);
            }
            WM_ACTIVATE if w.0 & 0xffff != 0 => {
                if with_trimmer(Trimmer::check_settings) == Some(true) {
                    arrange(h);
                }
                refresh(h);
            }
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

pub fn run(path: Option<PathBuf>) -> Result<()> {
    if path.is_none() && window::show_existing(CLASS) {
        return Ok(());
    }
    trash::clean_up();
    unsafe {
        let _sta = init_sta()?;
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
        let h = window::create(CLASS, w!("Clipper"), proc)?;
        let inst = window::register(w!("ClipperVideo"), video_proc, HBRUSH::default())?;
        window::register(CROP, crop_proc, CreateSolidBrush(color(palette().frame())))?;
        let child = |ex: WINDOW_EX_STYLE, class: PCWSTR, style: WINDOW_STYLE| {
            CreateWindowExW(ex, class, None, style, 0, 0, 10, 10, Some(h), None, Some(inst), None)
        };
        let video = child(WINDOW_EX_STYLE(0), w!("ClipperVideo"), WS_CHILD | WS_CLIPSIBLINGS)?;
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
        let mut t = Trimmer {
            window: h,
            video,
            crop,
            player,
            clips,
            index,
            info: Info { duration: 0, width: 16, height: 9, keyframes: vec![], frames: vec![] },
            from: 0,
            to: 0,
            now: 0,
            zoom: None,
            drag: Drag::Nothing,
            busy: false,
            notice: None,
            folder: settings.folder,
            max_mb: settings.max_mb,
        };
        t.load();
        TRIMMER.set(Some(t));
        arrange(h);
        window::show_centered(h);
        SetTimer(Some(h), TICK, 15, None);
        window::handle_messages();
        if let Some(t) = TRIMMER.take() {
            _ = t.player.Shutdown();
        }
        Ok(())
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
    fn a_zoom_says_how_long_it_is() {
        for (a, e) in [(40.0, 55.0), (500.0, 561.0), (899.0, 960.0), (330.0, 650.0), (40.0, 960.0)] {
            let (text, (x, w), _) = zoom_label(a, e, 25 * SEC / 10);
            assert!(text.starts_with("Zoom: 2.5 seconds"));
            assert!(x >= MARGIN && x + w <= W - MARGIN && w > 200.0, "{a} {e}: {x} {w}");
            assert!(zoom_grip(e - a) * 3.0 <= e - a);
        }
    }

    #[test]
    fn times() {
        assert_eq!(clock_text(65 * SEC + SEC / 2), "1:05.5");
        assert_eq!(seconds(10 * SEC), "10 seconds");
        assert_eq!(seconds(95 * SEC / 10), "9.5 seconds");
    }
}
