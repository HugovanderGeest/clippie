//! Flat drawing with plain Windows: rectangles and text, nothing else.
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::core::*;

/// Everything is dark: one background, one surface on top of it, one color that stands out.
pub const BACK: u32 = 0x14161b;
pub const SURFACE: u32 = 0x262a33;
pub const TEXT: u32 = 0xf2f3f5;
pub const MUTED: u32 = 0xa3aab8;
/// For arrows you can't use right now.
pub const FAINT: u32 = 0x4a505d;
pub const WHITE: u32 = 0xffffff;
pub const ACCENT: u32 = 0x3b5eee;
/// The same blue, but light enough to read as text.
pub const ACCENT_TEXT: u32 = 0x93a9ff;
pub const RED: u32 = 0xc62f2f;
pub const WARNING: u32 = 0xffb454;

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

    /// Text, vertically centered in the area.
    pub fn text(&self, s: &str, rect: (f32, f32, f32, f32), size: f32, font: Font, rgb: u32, align: Align) {
        if s.is_empty() {
            return; // DrawText crashes on empty text
        }
        let (x, y, w, h) = rect;
        let mut r = RECT { left: self.px(x), top: self.px(y), right: self.px(x + w), bottom: self.px(y + h) };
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
                CLEARTYPE_QUALITY,
                0,
                match font {
                    Font::Icon => w!("Segoe Fluent Icons"),
                    Font::Bold => w!("Segoe UI Semibold"),
                    Font::Regular => w!("Segoe UI"),
                },
            );
            let old = SelectObject(self.mem, f.into());
            SetTextColor(self.mem, color(rgb));
            let flags = match align {
                Align::Left => DT_LEFT,
                Align::Center => DT_CENTER,
                Align::Right => DT_RIGHT,
            };
            let mut t: Vec<u16> = s.encode_utf16().collect();
            DrawTextW(self.mem, &mut t, &mut r, flags | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS);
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
    fn empty_text_is_fine() {
        unsafe {
            let dc = CreateCompatibleDC(None);
            let v = Canvas::new(dc, 40, 40, 1.0);
            v.text("", (0.0, 0.0, 40.0, 40.0), 14.0, Font::Regular, TEXT, Align::Left);
            v.text("a", (0.0, 0.0, 40.0, 40.0), 14.0, Font::Regular, TEXT, Align::Left);
            v.done();
            _ = DeleteDC(dc);
        }
    }
}
