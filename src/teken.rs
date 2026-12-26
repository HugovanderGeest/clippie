//! Plat tekenen met gewone Windows-middelen: vlakken en tekst, verder niets.
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::core::*;

pub const WIT: u32 = 0xffffff;
pub const INKT: u32 = 0x14171f;
pub const GRIJS: u32 = 0x5b6270;
pub const LICHT: u32 = 0xeef0f4;
pub const KOBALT: u32 = 0x1f45d8;
pub const ROOD: u32 = 0xc62f2f;

fn kleur(rgb: u32) -> COLORREF {
    COLORREF((rgb & 0xff) << 16 | rgb & 0xff00 | rgb >> 16)
}

#[derive(Clone, Copy, PartialEq)]
pub enum Letter {
    Gewoon,
    Vet,
    /// Segoe Fluent Icons, zit in Windows 11.
    Icoon,
}

#[derive(Clone, Copy)]
pub enum Lijn {
    Links,
    Midden,
    Rechts,
}

/// Een tekenvel in het geheugen dat in één keer op het scherm komt, dus zonder flikkeren.
pub struct Vel {
    hdc: HDC,
    mem: HDC,
    bmp: HBITMAP,
    maat: (i32, i32),
    pub schaal: f32,
}

impl Vel {
    pub fn nieuw(hdc: HDC, b: i32, h: i32, schaal: f32) -> Self {
        unsafe {
            let mem = CreateCompatibleDC(Some(hdc));
            let bmp = CreateCompatibleBitmap(hdc, b, h);
            SelectObject(mem, bmp.into());
            SetBkMode(mem, TRANSPARENT);
            Self { hdc, mem, bmp, maat: (b, h), schaal }
        }
    }

    pub fn px(&self, v: f32) -> i32 {
        (v * self.schaal).round() as i32
    }

    pub fn vlak(&self, x: f32, y: f32, b: f32, h: f32, rgb: u32) {
        let r = RECT { left: self.px(x), top: self.px(y), right: self.px(x + b), bottom: self.px(y + h) };
        unsafe {
            let k = CreateSolidBrush(kleur(rgb));
            FillRect(self.mem, &r, k);
            _ = DeleteObject(k.into());
        }
    }

    /// Tekst, verticaal in het midden van het vak.
    pub fn tekst(&self, s: &str, vak: (f32, f32, f32, f32), grootte: f32, letter: Letter, rgb: u32, lijn: Lijn) {
        if s.is_empty() {
            return; // DrawText crasht op een lege tekst
        }
        let (x, y, b, h) = vak;
        let mut r = RECT { left: self.px(x), top: self.px(y), right: self.px(x + b), bottom: self.px(y + h) };
        unsafe {
            let f = CreateFontW(
                -self.px(grootte),
                0,
                0,
                0,
                if letter == Letter::Vet { 600 } else { 400 },
                0,
                0,
                0,
                DEFAULT_CHARSET,
                OUT_DEFAULT_PRECIS,
                CLIP_DEFAULT_PRECIS,
                CLEARTYPE_QUALITY,
                0,
                match letter {
                    Letter::Icoon => w!("Segoe Fluent Icons"),
                    Letter::Vet => w!("Segoe UI Semibold"),
                    Letter::Gewoon => w!("Segoe UI"),
                },
            );
            let oud = SelectObject(self.mem, f.into());
            SetTextColor(self.mem, kleur(rgb));
            let stand = match lijn {
                Lijn::Links => DT_LEFT,
                Lijn::Midden => DT_CENTER,
                Lijn::Rechts => DT_RIGHT,
            };
            let mut t: Vec<u16> = s.encode_utf16().collect();
            DrawTextW(self.mem, &mut t, &mut r, stand | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS);
            SelectObject(self.mem, oud);
            _ = DeleteObject(f.into());
        }
    }

    pub fn klaar(self) {
        unsafe {
            _ = BitBlt(self.hdc, 0, 0, self.maat.0, self.maat.1, Some(self.mem), 0, 0, SRCCOPY);
            _ = DeleteDC(self.mem);
            _ = DeleteObject(self.bmp.into());
        }
    }
}

#[cfg(test)]
mod test {
    use super::*;
    #[test]
    fn lege_tekst_mag() {
        unsafe {
            let dc = CreateCompatibleDC(None);
            let v = Vel::nieuw(dc, 40, 40, 1.0);
            v.tekst("", (0.0, 0.0, 40.0, 40.0), 14.0, Letter::Gewoon, INKT, Lijn::Links);
            v.tekst("a", (0.0, 0.0, 40.0, 40.0), 14.0, Letter::Gewoon, INKT, Lijn::Links);
            v.klaar();
            _ = DeleteDC(dc);
        }
    }
}
