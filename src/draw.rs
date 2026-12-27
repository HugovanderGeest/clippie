//! Flat drawing with plain Windows: rectangles and text, nothing else.
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::core::*;

/// Black, for text on a light color.
const INK: u32 = 0x14161b;
const WHITE: u32 = 0xffffff;

/// The colors to choose from for the windows. The first one is the default.
pub const COLORS: [(&str, u32); 8] = [
    ("dark", 0x14161b),
    ("blue", 0x2a4bd0),
    ("purple", 0x6a3cc4),
    ("pink", 0xb02a6e),
    ("red", 0xb32a2a),
    ("orange", 0xa04a0a),
    ("green", 0x1c6b3d),
    ("teal", 0x10667a),
];

/// Everything we draw with, worked out from the one color you pick.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Palette {
    /// The color you picked.
    pub back: u32,
    /// Buttons, and the part of the timeline that is not selected.
    pub surface: u32,
    pub text: u32,
    pub muted: u32,
    /// For arrows you can't use right now.
    pub faint: u32,
    /// What is selected, and the text on it.
    pub accent: u32,
    pub on_accent: u32,
    /// The selected part of the timeline.
    pub selection: u32,
    /// Something that went well, and something to look out for.
    pub good: u32,
    pub warning: u32,
}

const DARK: Palette = Palette {
    back: COLORS[0].1,
    surface: 0x262a33,
    text: 0xf2f3f5,
    muted: 0xa3aab8,
    faint: 0x4a505d,
    accent: 0x3b5eee,
    on_accent: WHITE,
    selection: 0x3b5eee,
    good: 0xa3b3f7,
    warning: 0xffb454,
};

static COLOR: AtomicU32 = AtomicU32::new(DARK.back);

pub fn set_color(rgb: u32) {
    COLOR.store(rgb, Relaxed);
}

pub fn palette() -> Palette {
    Palette::of(COLOR.load(Relaxed))
}

impl Palette {
    fn of(back: u32) -> Self {
        if back == DARK.back {
            return DARK;
        }
        let text = text_on(back);
        let room = contrast(text, back);
        let readable = |c: &u32| contrast(*c, back) >= room.min(4.5);
        // Buttons: darker than a dark color, so the text on them only gets easier to read. Almost
        // black can't get darker, and almost white can't get lighter.
        let surface = match (room > 12.0, text == WHITE) {
            (true, _) => mix(back, text, 0.1),
            (false, true) => mix(back, 0, 0.28),
            (false, false) => mix(back, WHITE, 0.4),
        };
        Self {
            back,
            surface,
            text,
            muted: [0.35, 0.3, 0.25, 0.2, 0.15, 0.1, 0.05].map(|s| mix(text, back, s)).into_iter().find(readable).unwrap_or(text),
            faint: mix(text, back, 0.6),
            accent: text,
            on_accent: back,
            selection: mix(back, text, 0.45),
            good: text,
            warning: [0xffb454, 0xffdc8c, 0xfff0c0, 0xa02c00, 0x5c1a00].into_iter().find(readable).unwrap_or(text),
        }
    }

    /// For the zoom frame: that is on top of a game, and games are usually dark.
    pub fn frame(&self) -> u32 {
        if self.is_dark() { self.accent } else { self.back }
    }

    pub fn is_dark(&self) -> bool {
        contrast(self.back, WHITE) > contrast(self.back, INK)
    }
}

/// `a` with this share of `b` in it.
pub fn mix(a: u32, b: u32, share: f32) -> u32 {
    let channel = |shift: u32| {
        let (a, b) = ((a >> shift & 0xff) as f32, (b >> shift & 0xff) as f32);
        ((a + (b - a) * share).round() as u32) << shift
    };
    channel(16) | channel(8) | channel(0)
}

/// White or black, whichever reads best on this color.
pub fn text_on(rgb: u32) -> u32 {
    if contrast(rgb, WHITE) >= 4.5 || contrast(rgb, WHITE) > contrast(rgb, INK) { WHITE } else { INK }
}

/// How well two colors stand apart: from 1 (the same) to 21 (black on white).
fn contrast(a: u32, b: u32) -> f32 {
    let light = |rgb: u32| {
        [(16, 0.2126), (8, 0.7152), (0, 0.0722)].map(|(shift, share)| {
            let c = (rgb >> shift & 0xff) as f32 / 255.0;
            share * if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
        })
    };
    let (a, b) = (light(a).iter().sum::<f32>() + 0.05, light(b).iter().sum::<f32>() + 0.05);
    a.max(b) / a.min(b)
}

pub fn color(rgb: u32) -> COLORREF {
    COLORREF((rgb & 0xff) << 16 | rgb & 0xff00 | rgb >> 16)
}

#[derive(Clone, Copy, PartialEq)]
pub enum Font {
    Regular,
    Bold,
    /// Segoe Fluent Icons, comes with Windows 11.
    Icon,
}

#[derive(Clone, Copy)]
pub enum Align {
    Left,
    Center,
    Right,
}

/// A canvas in memory that reaches the screen in one go, so without flicker.
pub struct Canvas {
    hdc: HDC,
    mem: HDC,
    bmp: HBITMAP,
    size: (i32, i32),
    pub scale: f32,
}

impl Canvas {
    pub fn new(hdc: HDC, w: i32, h: i32, scale: f32) -> Self {
        unsafe {
            let mem = CreateCompatibleDC(Some(hdc));
            let bmp = CreateCompatibleBitmap(hdc, w, h);
            SelectObject(mem, bmp.into());
            SetBkMode(mem, TRANSPARENT);
            Self { hdc, mem, bmp, size: (w, h), scale }
        }
    }

    pub fn px(&self, v: f32) -> i32 {
        (v * self.scale).round() as i32
    }

    pub fn fill(&self, x: f32, y: f32, w: f32, h: f32, rgb: u32) {
        let r = RECT { left: self.px(x), top: self.px(y), right: self.px(x + w), bottom: self.px(y + h) };
        unsafe {
            let k = CreateSolidBrush(color(rgb));
            FillRect(self.mem, &r, k);
            _ = DeleteObject(k.into());
        }
    }

    pub fn fill_round(&self, x: f32, y: f32, w: f32, h: f32, radius: f32, rgb: u32) {
        let d = (radius * 2.0 * self.scale).round() as i32;
        if d <= 0 {
            return self.fill(x, y, w, h, rgb);
        }
        unsafe {
            let rgn = CreateRoundRectRgn(self.px(x), self.px(y), self.px(x + w) + 1, self.px(y + h) + 1, d, d);
            let k = CreateSolidBrush(color(rgb));
            _ = FillRgn(self.mem, rgn, k);
            _ = DeleteObject(k.into());
            _ = DeleteObject(rgn.into());
        }
    }

    /// Text, vertically centered in the area.
    pub fn text(&self, s: &str, rect: (f32, f32, f32, f32), size: f32, font: Font, rgb: u32, align: Align) {
        let (x, y, w, h) = rect;
        let mut r = RECT { left: self.px(x), top: self.px(y), right: self.px(x + w), bottom: self.px(y + h) };
        let align = match align {
            Align::Left => DT_LEFT,
            Align::Center => DT_CENTER,
            Align::Right => DT_RIGHT,
        };
        self.write(s, &mut r, size, font, rgb, align | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS);
    }

    /// How wide this text is.
    pub fn width(&self, s: &str, size: f32, font: Font) -> f32 {
        let mut r = RECT::default();
        self.write(s, &mut r, size, font, 0, DT_SINGLELINE | DT_CALCRECT);
        r.right as f32 / self.scale
    }

    /// Text over as many lines as it needs, vertically centered in the area.
    pub fn lines(&self, s: &str, rect: (f32, f32, f32, f32), size: f32, rgb: u32) {
        let (x, y, w, h) = rect;
        let area = RECT { left: self.px(x), top: self.px(y), right: self.px(x + w), bottom: self.px(y + h) };
        let mut r = area;
        self.write(s, &mut r, size, Font::Regular, rgb, DT_WORDBREAK | DT_CALCRECT);
        let up = (r.bottom - area.bottom) / 2;
        (r.top, r.bottom, r.right) = (r.top - up, r.bottom - up, area.right);
        self.write(s, &mut r, size, Font::Regular, rgb, DT_WORDBREAK);
    }

    fn write(&self, s: &str, r: &mut RECT, size: f32, font: Font, rgb: u32, how: DRAW_TEXT_FORMAT) {
        if s.is_empty() {
            return; // DrawText crashes on empty text
        }
        unsafe {
            let f = CreateFontW(
                -self.px(size),
                0,
                0,
                0,
                if font == Font::Bold { 600 } else { 400 },
                0,
                0,
                0,
                DEFAULT_CHARSET,
                OUT_DEFAULT_PRECIS,
                CLIP_DEFAULT_PRECIS,
                // Thin lines get colored edges otherwise.
                if font == Font::Icon { ANTIALIASED_QUALITY } else { CLEARTYPE_QUALITY },
                0,
                match font {
                    Font::Icon => w!("Segoe Fluent Icons"),
                    Font::Bold => w!("Segoe UI Semibold"),
                    Font::Regular => w!("Segoe UI"),
                },
            );
            let old = SelectObject(self.mem, f.into());
            SetTextColor(self.mem, color(rgb));
            let mut t: Vec<u16> = s.encode_utf16().collect();
            // Thin dark lines on a light color fade away. Twice on top of each other fixes that.
            for _ in 0..if font == Font::Icon && text_on(rgb) == WHITE { 2 } else { 1 } {
                DrawTextW(self.mem, &mut t, r, how | DT_NOPREFIX);
            }
            SelectObject(self.mem, old);
            _ = DeleteObject(f.into());
        }
    }

    pub fn done(self) {
        unsafe {
            _ = BitBlt(self.hdc, 0, 0, self.size.0, self.size.1, Some(self.mem), 0, 0, SRCCOPY);
            _ = DeleteDC(self.mem);
            _ = DeleteObject(self.bmp.into());
        }
    }
}

#[cfg(test)]
mod test {
    use super::*;
    #[test]
    fn every_color_can_be_read() {
        assert!((contrast(0x000000, WHITE) - 21.0).abs() < 0.01);
        assert_eq!((mix(0x102030, 0x506070, 0.5), mix(0, WHITE, 1.0)), (0x304050, WHITE));
        let own = [("black", 0), ("white", WHITE), ("yellow", 0xffff00), ("gray", 0x808080), ("sky", 0x3b9eee)];
        for (name, rgb) in COLORS.into_iter().chain(own) {
            let p = Palette::of(rgb);
            // Between white and black there are a few colors where nothing gets to 4.5.
            let least = if COLORS.contains(&(name, rgb)) { 4.5 } else { 4.0 };
            for (what, c, back) in [
                ("text", p.text, p.back),
                ("button", p.text, p.surface),
                ("muted", p.muted, p.back),
                ("good", p.good, p.back),
                ("warning", p.warning, p.back),
                ("selected", p.on_accent, p.accent),
            ] {
                assert!(contrast(c, back) >= least, "{name}, {what}: {}", contrast(c, back));
            }
            assert!(contrast(p.frame(), 0x181818) >= 3.0, "{name}: frame {}", contrast(p.frame(), 0x181818));
            assert!(contrast(p.surface, p.back) >= 1.15, "{name}: buttons {}", contrast(p.surface, p.back));
            assert!(contrast(p.selection, p.surface) >= 2.0, "{name}: timeline {}", contrast(p.selection, p.surface));
            assert!(contrast(p.accent, p.surface) >= 2.5, "{name}: selected {}", contrast(p.accent, p.surface));
        }
    }
    #[test]
    fn the_whole_window_gets_your_color() {
        for (_, rgb) in COLORS {
            assert_eq!(Palette::of(rgb).back, rgb);
        }
        assert!(Palette::of(COLORS[1].1).is_dark() && !Palette::of(0xffff00).is_dark());
    }
    #[test]
    fn empty_text_is_fine() {
        unsafe {
            let dc = CreateCompatibleDC(None);
            let v = Canvas::new(dc, 40, 40, 1.0);
            v.text("", (0.0, 0.0, 40.0, 40.0), 14.0, Font::Regular, WHITE, Align::Left);
            v.lines("", (0.0, 0.0, 40.0, 40.0), 14.0, WHITE);
            v.text("a", (0.0, 0.0, 40.0, 40.0), 14.0, Font::Regular, WHITE, Align::Left);
            assert_eq!(v.width("", 14.0, Font::Regular), 0.0);
            assert!(v.width("aa", 14.0, Font::Regular) > v.width("a", 14.0, Font::Regular));
            v.done();
            _ = DeleteDC(dc);
        }
    }
}
