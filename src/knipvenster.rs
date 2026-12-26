//! Het venster om een clip in te korten en in te zoomen.
//!
//! Boven het beeld, daaronder een tijdlijn met twee greepjes, en één knop die het stukje op het
//! klembord zet. Inzoomen: een kader op het beeld, en een blokje op de tijdlijn voor wanneer.
use crate::bewerk::{self, Info, Zoom};
use crate::instel::{self, log};
use crate::klembord;
use crate::teken::*;
use crate::tijd::SEC;
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::time::SystemTime;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

const M_KLAAR: u32 = WM_APP + 1;
const M_BEELD: u32 = WM_APP + 2;
const TIK: usize = 1;
const GEKOPIEERD: &str = "Gekopieerd";

// Maten in punten (96 dpi).
const B: f32 = 1000.0;
const RAND: f32 = 40.0;
const VOL: f32 = B - 2.0 * RAND;
const BEELD_Y: f32 = 76.0;
const BEELD_MAX: f32 = 518.0;
const LIJN_H: f32 = 44.0;
const ZOOM_H: f32 = 18.0;
const GREEP: f32 = 12.0;
const KNOP_H: f32 = 48.0;

type Vak = (f32, f32, f32, f32);
fn in_vak(p: (f32, f32), v: Vak) -> bool {
    p.0 >= v.0 && p.0 < v.0 + v.2 && p.1 >= v.1 && p.1 < v.1 + v.3
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Sleep {
    Niets,
    Begin,
    Eind,
    Kop,
    ZoomBegin,
    ZoomEind,
    /// Afstand van de muis tot het begin van het blokje.
    ZoomHeel(i64),
    /// Verschil tussen de muis en het midden van het kader.
    Kader(f32, f32),
}

#[derive(Clone, Copy, PartialEq)]
enum Knop {
    Speel,
    Zoom,
    Kopieer,
    Vorige,
    Volgende,
    Map,
}

struct Knip {
    venster: HWND,
    beeld: HWND,
    kader: HWND,
    speler: IMFMediaEngine,
    clips: Vec<PathBuf>,
    welke: usize,
    info: Info,
    van: i64,
    tot: i64,
    nu: i64,
    zoom: Option<Zoom>,
    sleep: Sleep,
    bezig: bool,
    melding: Option<(String, bool)>,
    max_mb: f64,
}

thread_local! {
    static K: RefCell<Option<Knip>> = const { RefCell::new(None) };
    static SCHAAL: Cell<f32> = const { Cell::new(1.0) };
}

#[implement(IMFMediaEngineNotify)]
struct Seintjes(isize);
impl IMFMediaEngineNotify_Impl for Seintjes_Impl {
    fn EventNotify(&self, event: u32, _: usize, _: u32) -> Result<()> {
        if event == MF_MEDIA_ENGINE_EVENT_LOADEDMETADATA.0 as u32 {
            unsafe { _ = PostMessageW(Some(HWND(self.0 as _)), M_BEELD, WPARAM(0), LPARAM(0)) };
        }
        Ok(())
    }
}

/// Alle clips, nieuwste eerst. Geknipte stukjes staan er niet tussen.
fn zoek_clips(map: &Path) -> Vec<PathBuf> {
    let mut uit: Vec<(SystemTime, PathBuf)> = vec![];
    let mut mappen = vec![map.to_path_buf()];
    while let Some(m) = mappen.pop() {
        for e in std::fs::read_dir(m).into_iter().flatten().flatten() {
            let (p, Ok(md)) = (e.path(), e.metadata()) else { continue };
            if md.is_dir() {
                mappen.push(p);
            } else if p.extension().is_some_and(|x| x.eq_ignore_ascii_case("mp4")) && !is_knipsel(&p) {
                uit.push((md.modified().unwrap_or(SystemTime::UNIX_EPOCH), p));
            }
        }
    }
    uit.sort_by(|a, b| b.cmp(a));
    uit.into_iter().map(|(_, p)| p).collect()
}

fn is_knipsel(p: &Path) -> bool {
    p.file_stem().and_then(|s| s.to_str()).and_then(|s| s.rsplit_once(" knip ")).is_some_and(|(_, n)| n.parse::<u32>().is_ok())
}

/// De eerste vrije naam: "... knip 1.mp4", "... knip 2.mp4".
fn vrije_naam(bron: &Path) -> PathBuf {
    let stam = bron.file_stem().unwrap_or_default().to_string_lossy().to_string();
    (1..).map(|n| bron.with_file_name(format!("{stam} knip {n}.mp4"))).find(|p| !p.exists()).unwrap()
}

fn tijd(t: i64) -> String {
    let d = (t + SEC / 20) * 10 / SEC;
    format!("{}:{:02},{}", d / 600, d / 10 % 60, d % 10)
}

fn seconden(t: i64) -> String {
    let d = (t + SEC / 20) * 10 / SEC;
    if d % 10 == 0 { format!("{} seconden", d / 10) } else { format!("{},{} seconden", d / 10, d % 10) }
}

impl Knip {
    fn beeld_h(&self) -> f32 {
        (VOL * self.info.hoog as f32 / self.info.breed.max(1) as f32).min(BEELD_MAX)
    }
    /// Het beeld zelf, gecentreerd in zijn ruimte.
    fn beeld_vak(&self) -> Vak {
        let h = self.beeld_h();
        let b = (h * self.info.breed as f32 / self.info.hoog.max(1) as f32).min(VOL);
        (RAND + (VOL - b) / 2.0, BEELD_Y, b, h)
    }
    fn lijn_y(&self) -> f32 {
        BEELD_Y + self.beeld_h() + 28.0
    }
    fn onder_y(&self) -> f32 {
        self.lijn_y() + LIJN_H + 8.0 + ZOOM_H + 24.0
    }
    fn hoogte(&self) -> f32 {
        self.onder_y() + KNOP_H + 36.0
    }
    fn knop(&self, k: Knop) -> Vak {
        let y = self.onder_y();
        match k {
            Knop::Kopieer => (B - RAND - 190.0, y, 190.0, KNOP_H),
            Knop::Zoom => (B - RAND - 190.0 - 12.0 - 160.0, y, 160.0, KNOP_H),
            Knop::Speel => (B - RAND - 190.0 - 12.0 - 160.0 - 12.0 - 130.0, y, 130.0, KNOP_H),
            Knop::Vorige => (RAND - 8.0, 24.0, 36.0, 36.0),
            Knop::Volgende => (RAND + 28.0, 24.0, 36.0, 36.0),
            Knop::Map => (B - RAND - 160.0, 24.0, 160.0, 36.0),
        }
    }
    fn x_van(&self, t: i64) -> f32 {
        RAND + VOL * (t as f64 / self.info.duur.max(1) as f64) as f32
    }
    fn t_van(&self, x: f32) -> i64 {
        (((x - RAND) / VOL).clamp(0.0, 1.0) as f64 * self.info.duur as f64) as i64
    }
    fn speelt(&self) -> bool {
        unsafe { !self.speler.IsPaused().as_bool() }
    }

    fn laad(&mut self) {
        let Some(pad) = self.clips.get(self.welke) else { return };
        match bewerk::info(pad) {
            Ok(i) => {
                self.info = i;
                self.melding = None;
            }
            Err(e) => {
                log(format!("{} openen mislukt: {e}", pad.display()));
                self.melding = Some(("Deze clip kan ik niet openen".into(), false));
            }
        }
        // Het mooie moment zit bijna altijd vlak voor je op F2 drukte: begin met de laatste 10 seconden.
        self.tot = self.info.duur;
        self.van = self.snap(self.tot - 10 * SEC);
        self.nu = self.van;
        self.zoom = None;
        unsafe {
            _ = self.speler.SetSource(&BSTR::from(pad.to_string_lossy().as_ref()));
            _ = self.speler.Load();
        }
    }

    /// Het dichtstbijzijnde punt waar een clip verliesvrij kan beginnen.
    fn snap(&self, t: i64) -> i64 {
        self.info.sleutels.iter().copied().min_by_key(|s| (s - t).abs()).unwrap_or(0)
    }

    fn zoek(&mut self, t: i64) {
        self.nu = t.clamp(0, self.info.duur);
        unsafe { _ = self.speler.SetCurrentTime(self.nu as f64 / SEC as f64) };
        self.toon_stuk();
    }

    /// Tijdens afspelen zie je de zoom zoals hij wordt; op pauze het hele beeld met het kader erop.
    fn toon_stuk(&self) {
        let (x, y, b, h) = self.zoom.filter(|_| self.speelt()).map_or((0.0, 0.0, 1.0, 1.0), |z| z.stuk(self.nu));
        let v = self.beeld_vak();
        let s = SCHAAL.get();
        let doel = RECT { left: 0, top: 0, right: (v.2 * s) as i32, bottom: (v.3 * s) as i32 };
        let bron = MFVideoNormalizedRect { left: x, top: y, right: x + b, bottom: y + h };
        if let Ok(ex) = self.speler.cast::<IMFMediaEngineEx>() {
            unsafe { _ = ex.UpdateVideoStream(Some(&bron), Some(&doel), None) };
        }
    }

    fn speel_of_pauze(&mut self) {
        unsafe {
            if self.speelt() {
                _ = self.speler.Pause();
            } else {
                if self.nu < self.van || self.nu >= self.tot - SEC / 20 {
                    self.zoek(self.van);
                }
                _ = self.speler.Play();
            }
        }
        self.toon_stuk();
    }

    fn zoom_aan_uit(&mut self) {
        unsafe { _ = self.speler.Pause() };
        self.melding = None;
        if self.zoom.take().is_none() {
            // Twee seconden vanaf waar je nu bent, binnen het gekozen stukje.
            let van = self.nu.clamp(self.van, (self.tot - 2 * SEC).max(self.van));
            self.zoom = Some(Zoom { van, tot: (van + 2 * SEC).min(self.tot), x: 0.5, y: 0.5, sterkte: 2.0 });
            self.zoek(van);
        }
        self.toon_stuk();
    }

    fn kopieer(&mut self) {
        let Some(bron) = self.clips.get(self.welke).cloned() else { return };
        if self.bezig {
            return;
        }
        self.bezig = true;
        self.melding = Some(("Bezig met opslaan...".into(), true));
        let (van, tot, zoom, mb) = (self.van, self.tot, self.zoom, self.max_mb);
        let heel = zoom.is_none() && van == 0 && tot >= self.info.duur;
        let h = self.venster.0 as isize;
        let mon = unsafe { MonitorFromWindow(self.venster, MONITOR_DEFAULTTONEAREST).0 as isize };
        std::thread::spawn(move || {
            // De hele clip zonder zoom? Dan is het origineel al goed.
            let doel = if heel { bron.clone() } else { vrije_naam(&bron) };
            let r = if doel == bron { Ok(()) } else { bewerk::bewaar(&bron, &doel, van, tot, zoom, mb, HMONITOR(mon as _)) };
            let uitslag = match r {
                Ok(()) => Some(doel),
                Err(e) => {
                    log(format!("knippen mislukt: {e}"));
                    None
                }
            };
            let p = Box::into_raw(Box::new(uitslag)) as usize;
            unsafe { _ = PostMessageW(Some(HWND(h as _)), M_KLAAR, WPARAM(p), LPARAM(0)) };
        });
    }

    fn klaar(&mut self, uitslag: Option<PathBuf>) {
        self.bezig = false;
        self.melding = Some(match uitslag.map(|p| (klembord::zet(self.venster, &p), p)) {
            Some((Ok(()), p)) => {
                let mb = std::fs::metadata(&p).map_or(0, |m| m.len()) as f64 / 1e6;
                log(format!("stukje op klembord: {} ({mb:.1} MB)", p.display()));
                (format!("{GEKOPIEERD} ({} MB). Plak met Ctrl+V in Discord.", format!("{mb:.1}").replace('.', ",")), true)
            }
            Some((Err(_), _)) => ("Opgeslagen, maar kopiëren lukte niet".into(), false),
            None => ("Opslaan lukte niet, kijk in clipper.log".into(), false),
        });
    }

    fn teken(&self, dc: HDC, b: i32, h: i32) {
        let s = SCHAAL.get();
        let v = Vel::nieuw(dc, b, h, s);
        v.vlak(0.0, 0.0, B, self.hoogte() + 2.0, WIT);
        if self.clips.is_empty() {
            let m = (self.hoogte() - 60.0) / 2.0;
            v.tekst("Nog geen clips", (0.0, m, B, 40.0), 28.0, Letter::Vet, INKT, Lijn::Midden);
            v.tekst(
                "Start een spel en druk op F2. Je clip staat daarna hier.",
                (0.0, m + 44.0, B, 28.0),
                17.0,
                Letter::Gewoon,
                GRIJS,
                Lijn::Midden,
            );
            v.klaar();
            return;
        }
        // Bovenaan: bladeren, naam, map.
        let icoon = |k: Knop, teken: &str, aan: bool| {
            v.tekst(teken, self.knop(k), 16.0, Letter::Icoon, if aan { INKT } else { 0xb9bec8 }, Lijn::Midden)
        };
        icoon(Knop::Vorige, "\u{e76b}", self.welke > 0);
        icoon(Knop::Volgende, "\u{e76c}", self.welke + 1 < self.clips.len());
        let naam = self.clips[self.welke].file_stem().unwrap_or_default().to_string_lossy().to_string();
        v.tekst(&naam, (RAND + 76.0, 24.0, 620.0, 36.0), 17.0, Letter::Vet, INKT, Lijn::Links);
        v.tekst("Toon in map", self.knop(Knop::Map), 15.0, Letter::Gewoon, GRIJS, Lijn::Rechts);

        // Tijdlijn.
        let y = self.lijn_y();
        let (xv, xt) = (self.x_van(self.van), self.x_van(self.tot));
        v.vlak(RAND, y, VOL, LIJN_H, LICHT);
        v.vlak(xv, y, xt - xv, LIJN_H, KOBALT);
        for x in [xv, xt - GREEP] {
            v.vlak(x, y, GREEP, LIJN_H, INKT);
            v.vlak(x + GREEP / 2.0 - 1.0, y + 14.0, 2.0, LIJN_H - 28.0, WIT);
        }
        if let Some(z) = self.zoom {
            let (a, e) = (self.x_van(z.van), self.x_van(z.tot));
            v.vlak(a, y + LIJN_H + 8.0, e - a, ZOOM_H, INKT);
            v.tekst("Zoom", (a, y + LIJN_H + 8.0, e - a, ZOOM_H), 12.0, Letter::Vet, WIT, Lijn::Midden);
        }
        let xn = self.x_van(self.nu);
        v.vlak(xn - 2.0, y - 6.0, 4.0, LIJN_H + 12.0, WIT);
        v.vlak(xn - 1.0, y - 6.0, 2.0, LIJN_H + 12.0, INKT);

        // Onderaan: wat er gekozen is, en de knoppen.
        let y = self.onder_y();
        v.tekst(&seconden(self.tot - self.van), (RAND, y - 4.0, 380.0, 30.0), 22.0, Letter::Vet, INKT, Lijn::Links);
        let (sub, kl) = match (&self.melding, self.zoom) {
            (Some((t, goed)), _) => (t.clone(), if *goed { KOBALT } else { ROOD }),
            (None, Some(z)) if self.nu >= z.van && self.nu <= z.tot => {
                ("Sleep het kader, scroll voor groter of kleiner".into(), GRIJS)
            }
            (None, Some(_)) => ("Klik op het zoomblok om het kader te zien".into(), GRIJS),
            _ => (format!("van {} tot {}", tijd(self.van), tijd(self.tot)), GRIJS),
        };
        v.tekst(&sub, (RAND, y + 26.0, 390.0, 24.0), 15.0, Letter::Gewoon, kl, Lijn::Links);
        let knop = |k: Knop, t: &str, vol: bool| {
            let r = self.knop(k);
            v.vlak(r.0, r.1, r.2, r.3, if vol { KOBALT } else { LICHT });
            v.tekst(t, r, 16.0, Letter::Vet, if vol { WIT } else { INKT }, Lijn::Midden);
        };
        knop(Knop::Speel, if self.speelt() { "Pauze" } else { "Afspelen" }, false);
        knop(Knop::Zoom, if self.zoom.is_some() { "Zoom weghalen" } else { "Inzoomen" }, false);
        let klaar = matches!(&self.melding, Some((t, true)) if t.starts_with(GEKOPIEERD));
        knop(
            Knop::Kopieer,
            if self.bezig {
                "Bezig..."
            } else if klaar {
                GEKOPIEERD
            } else {
                "Kopieer stukje"
            },
            true,
        );
        v.klaar();
    }

    /// Het kader op het beeld: alleen op pauze, op een moment waarop de zoom actief is.
    fn kader_bijwerken(&self) {
        let z = self.zoom.filter(|z| !self.speelt() && self.nu >= z.van && self.nu <= z.tot);
        unsafe {
            let Some(z) = z.filter(|_| !IsIconic(self.venster).as_bool()) else {
                _ = ShowWindow(self.kader, SW_HIDE);
                return;
            };
            let s = SCHAAL.get();
            let v = self.beeld_vak();
            let k = z.kader(z.sterkte);
            let mut p = POINT { x: ((v.0 + k.0 * v.2) * s) as i32, y: ((v.1 + k.1 * v.3) * s) as i32 };
            _ = ClientToScreen(self.venster, &mut p);
            let (b, h) = ((k.2 * v.2 * s) as i32, (k.3 * v.3 * s) as i32);
            // Alleen een rand: het midden knippen we uit het venstertje.
            let d = (4.0 * s) as i32;
            let (heel, gat) = (CreateRectRgn(0, 0, b, h), CreateRectRgn(d, d, b - d, h - d));
            CombineRgn(Some(heel), Some(heel), Some(gat), RGN_DIFF);
            _ = DeleteObject(gat.into());
            SetWindowRgn(self.kader, Some(heel), true);
            _ = SetWindowPos(self.kader, None, p.x, p.y, b, h, SWP_NOACTIVATE | SWP_NOZORDER | SWP_SHOWWINDOW);
        }
    }

    fn knop_bij(&self, p: (f32, f32)) -> Option<Knop> {
        [Knop::Speel, Knop::Zoom, Knop::Kopieer, Knop::Vorige, Knop::Volgende, Knop::Map]
            .into_iter()
            .find(|k| in_vak(p, self.knop(*k)))
    }

    /// Wat pak je vast als je hier klikt?
    fn greep_bij(&self, p: (f32, f32)) -> Sleep {
        let y = self.lijn_y();
        let t = self.t_van(p.0);
        if in_vak(p, (0.0, y - 6.0, B, LIJN_H + 10.0)) {
            let (dv, dt) = ((p.0 - self.x_van(self.van) - 6.0).abs(), (p.0 - self.x_van(self.tot) + 6.0).abs());
            return if dv.min(dt) > 14.0 {
                Sleep::Kop
            } else if dv < dt {
                Sleep::Begin
            } else {
                Sleep::Eind
            };
        }
        if let Some(z) = self.zoom
            && in_vak(p, (0.0, y + LIJN_H + 4.0, B, ZOOM_H + 10.0))
        {
            let (a, e) = (self.x_van(z.van), self.x_van(z.tot));
            if (p.0 - a).abs() < 8.0 {
                return Sleep::ZoomBegin;
            } else if (p.0 - e).abs() < 8.0 {
                return Sleep::ZoomEind;
            } else if p.0 > a && p.0 < e {
                return Sleep::ZoomHeel(t - z.van);
            }
        }
        Sleep::Niets
    }

    /// Het zoomblokje blijft altijd binnen het gekozen stukje.
    fn zoom_binnen(&mut self) {
        if let Some(z) = &mut self.zoom {
            let l = (z.tot - z.van).min(self.tot - self.van);
            z.van = z.van.clamp(self.van, self.tot - l);
            z.tot = z.van + l;
        }
    }

    fn sleep_naar(&mut self, p: (f32, f32)) {
        let t = self.t_van(p.0);
        let kort = SEC / 2;
        match self.sleep {
            Sleep::Niets => return,
            Sleep::Begin => {
                let max = self.tot - SEC;
                let s =
                    self.info.sleutels.iter().copied().filter(|s| *s <= max.max(0)).min_by_key(|s| (s - t).abs()).unwrap_or(0);
                if s != self.van {
                    self.van = s;
                    self.zoom_binnen();
                    self.zoek(s);
                }
            }
            Sleep::Eind => {
                self.tot = t.clamp((self.van + SEC).min(self.info.duur), self.info.duur);
                self.zoom_binnen();
                self.zoek(self.tot - SEC / 30);
            }
            Sleep::Kop => self.zoek(t),
            Sleep::ZoomBegin | Sleep::ZoomEind | Sleep::ZoomHeel(_) => {
                let (van, tot) = (self.van, self.tot);
                let Some(z) = &mut self.zoom else { return };
                let naar = match self.sleep {
                    Sleep::ZoomBegin => {
                        z.van = t.clamp(van, (z.tot - kort).max(van));
                        z.van
                    }
                    Sleep::ZoomEind => {
                        z.tot = t.clamp((z.van + kort).min(tot), tot);
                        z.tot
                    }
                    Sleep::ZoomHeel(d) => {
                        let l = z.tot - z.van;
                        z.van = (t - d).clamp(van, (tot - l).max(van));
                        z.tot = z.van + l;
                        z.van
                    }
                    _ => return,
                };
                self.zoek(naar);
            }
            Sleep::Kader(dx, dy) => {
                let v = self.beeld_vak();
                if let Some(z) = &mut self.zoom {
                    let m = 0.5 / z.sterkte;
                    z.x = ((p.0 - v.0) / v.2 + dx).clamp(m, 1.0 - m);
                    z.y = ((p.1 - v.1) / v.3 + dy).clamp(m, 1.0 - m);
                }
            }
        }
        self.melding = None;
    }

    /// Klik op het beeld: met een kader pak je dat vast (of zet je het daar neer), anders afspelen/pauze.
    fn klik_beeld(&mut self, p: (f32, f32)) {
        let v = self.beeld_vak();
        let (x, y) = ((p.0 - v.0) / v.2, (p.1 - v.1) / v.3);
        let speelt = self.speelt();
        match &mut self.zoom {
            Some(z) if !speelt && self.nu >= z.van && self.nu <= z.tot => {
                let k = z.kader(z.sterkte);
                let binnen = x >= k.0 && x <= k.0 + k.2 && y >= k.1 && y <= k.1 + k.3;
                self.sleep = if binnen { Sleep::Kader(k.0 + k.2 / 2.0 - x, k.1 + k.3 / 2.0 - y) } else { Sleep::Kader(0.0, 0.0) };
                self.sleep_naar(p);
            }
            _ => self.speel_of_pauze(),
        }
    }

    fn scroll(&mut self, stappen: f32) {
        if let Some(z) = &mut self.zoom {
            z.sterkte = (z.sterkte * 1.12f32.powf(stappen)).clamp(1.2, 5.0);
            let m = 0.5 / z.sterkte;
            z.x = z.x.clamp(m, 1.0 - m);
            z.y = z.y.clamp(m, 1.0 - m);
            self.melding = None;
        }
    }

    fn tik(&mut self) {
        if !self.speelt() || self.sleep != Sleep::Niets {
            return;
        }
        self.nu = (unsafe { self.speler.GetCurrentTime() } * SEC as f64) as i64;
        if self.nu >= self.tot - SEC / 60 {
            self.zoek(self.van); // opnieuw vanaf het begin van het stukje
        } else {
            self.toon_stuk();
        }
    }

    fn blader(&mut self, naar: usize) {
        if naar < self.clips.len() && naar != self.welke && !self.bezig {
            self.welke = naar;
            unsafe { _ = self.speler.Pause() };
            self.laad();
        }
    }
}

fn met<T>(f: impl FnOnce(&mut Knip) -> T) -> Option<T> {
    K.with(|k| k.try_borrow_mut().ok()?.as_mut().map(f))
}

/// Alles op zijn plek zetten na een andere clip of ander scherm. Buiten `met` om, want Windows
/// stuurt tijdens het verplaatsen zelf weer berichten.
fn schik(h: HWND) {
    let Some((v, hoog, beeld, leeg)) = met(|k| (k.beeld_vak(), k.hoogte(), k.beeld, k.clips.is_empty())) else { return };
    let s = SCHAAL.get();
    unsafe {
        let mut r = RECT { left: 0, top: 0, right: (B * s) as i32, bottom: (hoog * s) as i32 };
        let stijl = WINDOW_STYLE(GetWindowLongW(h, GWL_STYLE) as u32);
        _ = windows::Win32::UI::HiDpi::AdjustWindowRectExForDpi(&mut r, stijl, false, WINDOW_EX_STYLE(0), (96.0 * s) as u32);
        _ = SetWindowPos(h, None, 0, 0, r.right - r.left, r.bottom - r.top, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE);
        _ = SetWindowPos(
            beeld,
            None,
            (v.0 * s) as i32,
            (v.1 * s) as i32,
            (v.2 * s) as i32,
            (v.3 * s) as i32,
            SWP_NOZORDER | SWP_NOACTIVATE | if leeg { SWP_HIDEWINDOW } else { SWP_SHOWWINDOW },
        );
    }
}

fn ververs(h: HWND) {
    met(|k| k.kader_bijwerken());
    unsafe { _ = InvalidateRect(Some(h), None, false) };
}

fn punt(l: LPARAM) -> (f32, f32) {
    let s = SCHAAL.get();
    ((l.0 & 0xffff) as i16 as f32 / s, (l.0 >> 16 & 0xffff) as i16 as f32 / s)
}

extern "system" fn kader_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe { DefWindowProcW(h, m, w, l) }
}

extern "system" fn beeld_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe {
        match m {
            WM_LBUTTONDOWN => {
                let mut p = [POINT { x: (l.0 & 0xffff) as i16 as i32, y: (l.0 >> 16 & 0xffff) as i16 as i32 }];
                let Ok(ouder) = GetParent(h) else { return LRESULT(0) };
                MapWindowPoints(Some(h), Some(ouder), &mut p);
                let s = SCHAAL.get();
                SetFocus(Some(ouder)).ok();
                SetCapture(ouder);
                met(|k| k.klik_beeld((p[0].x as f32 / s, p[0].y as f32 / s)));
                ververs(ouder);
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
                met(|k| k.teken(dc, r.right, r.bottom));
                _ = EndPaint(h, &ps);
            }
            WM_ERASEBKGND => return LRESULT(1),
            WM_LBUTTONDOWN => {
                let p = punt(l);
                let knop = met(|k| k.knop_bij(p)).flatten();
                match knop {
                    Some(Knop::Vorige) => {
                        met(|k| k.blader(k.welke.wrapping_sub(1)));
                        schik(h);
                    }
                    Some(Knop::Volgende) => {
                        met(|k| k.blader(k.welke + 1));
                        schik(h);
                    }
                    Some(Knop::Speel) => _ = met(|k| k.speel_of_pauze()),
                    Some(Knop::Zoom) => _ = met(|k| k.zoom_aan_uit()),
                    Some(Knop::Kopieer) => _ = met(|k| k.kopieer()),
                    Some(Knop::Map) => {
                        if let Some(Some(p)) = met(|k| k.clips.get(k.welke).cloned()) {
                            _ = std::process::Command::new("explorer.exe").arg(format!("/select,{}", p.display())).spawn();
                        }
                    }
                    None => {
                        SetCapture(h);
                        met(|k| {
                            k.sleep = k.greep_bij(p);
                            if k.sleep != Sleep::Niets {
                                _ = k.speler.Pause();
                            }
                            k.sleep_naar(p);
                        });
                    }
                }
                ververs(h);
            }
            WM_MOUSEMOVE if w.0 & 1 != 0 => {
                met(|k| k.sleep_naar(punt(l)));
                ververs(h);
            }
            WM_LBUTTONUP => {
                _ = ReleaseCapture();
                met(|k| k.sleep = Sleep::Niets);
            }
            WM_MOUSEWHEEL => {
                met(|k| k.scroll((w.0 >> 16) as i16 as f32 / 120.0));
                ververs(h);
            }
            WM_SETCURSOR if l.0 & 0xffff == HTCLIENT as isize && HWND(w.0 as _) == h => {
                let mut p = POINT::default();
                _ = GetCursorPos(&mut p);
                _ = ScreenToClient(h, &mut p);
                let s = SCHAAL.get();
                let p = (p.x as f32 / s, p.y as f32 / s);
                let c = met(|k| {
                    if k.knop_bij(p).is_some() {
                        IDC_HAND
                    } else {
                        match k.greep_bij(p) {
                            Sleep::Begin | Sleep::Eind | Sleep::ZoomBegin | Sleep::ZoomEind => IDC_SIZEWE,
                            Sleep::ZoomHeel(_) => IDC_SIZEALL,
                            _ => IDC_ARROW,
                        }
                    }
                });
                SetCursor(LoadCursorW(None, c.unwrap_or(IDC_ARROW)).ok());
                return LRESULT(1);
            }
            WM_KEYDOWN => {
                match VIRTUAL_KEY(w.0 as u16) {
                    VK_SPACE => _ = met(|k| k.speel_of_pauze()),
                    VK_RETURN => _ = met(|k| k.kopieer()),
                    VK_ESCAPE => _ = DestroyWindow(h),
                    VK_LEFT => {
                        met(|k| k.blader(k.welke.wrapping_sub(1)));
                        schik(h);
                    }
                    VK_RIGHT => {
                        met(|k| k.blader(k.welke + 1));
                        schik(h);
                    }
                    _ => return LRESULT(0),
                }
                ververs(h);
            }
            WM_TIMER => {
                let was = met(|k| k.nu);
                met(|k| k.tik());
                if was != met(|k| k.nu) {
                    ververs(h);
                }
            }
            M_BEELD => {
                met(|k| k.zoek(k.nu));
                ververs(h);
            }
            M_KLAAR => {
                let u = *Box::from_raw(w.0 as *mut Option<PathBuf>);
                met(|k| k.klaar(u));
                ververs(h);
            }
            WM_MOVE | WM_SIZE => _ = met(|k| k.kader_bijwerken()),
            WM_DPICHANGED => {
                SCHAAL.set((w.0 & 0xffff) as f32 / 96.0);
                let r = &*(l.0 as *const RECT);
                _ = SetWindowPos(h, None, r.left, r.top, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
                schik(h);
                met(|k| k.toon_stuk());
                ververs(h);
            }
            WM_DESTROY => PostQuitMessage(0),
            _ => return DefWindowProcW(h, m, w, l),
        }
    }
    LRESULT(0)
}

pub fn draai(pad: Option<PathBuf>) -> Result<()> {
    unsafe {
        // Staat het venster al open? Haal het naar voren.
        if pad.is_none()
            && let Ok(h) = FindWindowW(w!("ClipperKnip"), None)
        {
            _ = ShowWindow(h, SW_RESTORE);
            _ = SetForegroundWindow(h);
            return Ok(());
        }
        let _sta = init_sta()?;
        MFStartup(MF_VERSION, MFSTARTUP_FULL)?;
        let i = instel::lees();
        let mut clips = zoek_clips(&i.map);
        let mut welke = 0;
        if let Some(p) = pad {
            welke = clips.iter().position(|c| *c == p).unwrap_or_else(|| {
                clips.insert(0, p);
                0
            });
        }
        let inst: HINSTANCE = GetModuleHandleW(None)?.into();
        for (naam, f) in [
            (w!("ClipperKnip"), proc as unsafe extern "system" fn(_, _, _, _) -> _),
            (w!("ClipperBeeld"), beeld_proc),
            (w!("ClipperKader"), kader_proc),
        ] {
            let k = WNDCLASSW {
                lpfnWndProc: Some(f),
                hInstance: inst,
                lpszClassName: naam,
                hIcon: LoadIconW(Some(inst), PCWSTR(1 as _)).unwrap_or_default(),
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                hbrBackground: if naam == w!("ClipperKader") { CreateSolidBrush(COLORREF(0xd8451f)) } else { HBRUSH::default() },
                ..Default::default()
            };
            RegisterClassW(&k);
        }
        let h = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("ClipperKnip"),
            w!("Clipper"),
            WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_CLIPCHILDREN,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            1000,
            800,
            None,
            None,
            Some(inst),
            None,
        )?;
        SCHAAL.set(GetDpiForWindow(h) as f32 / 96.0);
        // Witte titelbalk, zodat het één rustig vlak is.
        _ = DwmSetWindowAttribute(h, DWMWA_CAPTION_COLOR, &0xffffffu32 as *const _ as _, 4);
        let beeld = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("ClipperBeeld"),
            None,
            WS_CHILD | WS_CLIPSIBLINGS,
            0,
            0,
            10,
            10,
            Some(h),
            None,
            Some(inst),
            None,
        )?;
        let kader = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
            w!("ClipperKader"),
            None,
            WS_POPUP,
            0,
            0,
            10,
            10,
            Some(h),
            None,
            Some(inst),
            None,
        )?;
        _ = SetLayeredWindowAttributes(kader, COLORREF(0), 255, LWA_ALPHA);

        let mut a = None;
        MFCreateAttributes(&mut a, 3)?;
        let a = a.unwrap();
        let n: IMFMediaEngineNotify = Seintjes(h.0 as isize).into();
        a.SetUnknown(&MF_MEDIA_ENGINE_CALLBACK, &n)?;
        a.SetUINT64(&MF_MEDIA_ENGINE_PLAYBACK_HWND, beeld.0 as u64)?;
        a.SetUINT32(&MF_MEDIA_ENGINE_VIDEO_OUTPUT_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM.0 as u32)?;
        let f: IMFMediaEngineClassFactory = CoCreateInstance(&CLSID_MFMediaEngineClassFactory, None, CLSCTX_INPROC_SERVER)?;
        let speler = f.CreateInstance(0, &a)?;
        let mut k = Knip {
            venster: h,
            beeld,
            kader,
            speler,
            clips,
            welke,
            info: Info { duur: 0, breed: 16, hoog: 9, sleutels: vec![] },
            van: 0,
            tot: 0,
            nu: 0,
            zoom: None,
            sleep: Sleep::Niets,
            bezig: false,
            melding: None,
            max_mb: i.max_mb,
        };
        k.laad();
        K.set(Some(k));
        schik(h);
        // Midden op het scherm.
        let (mut r, mut mi) = (RECT::default(), MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() });
        _ = GetWindowRect(h, &mut r);
        _ = GetMonitorInfoW(MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST), &mut mi);
        let w = mi.rcWork;
        _ = SetWindowPos(
            h,
            None,
            (w.left + w.right - r.right + r.left) / 2,
            ((w.top + w.bottom - r.bottom + r.top) / 2).max(w.top),
            0,
            0,
            SWP_NOSIZE | SWP_NOZORDER,
        );
        _ = ShowWindow(h, SW_SHOW);
        _ = SetForegroundWindow(h);
        SetTimer(Some(h), TIK, 15, None);
        let mut m = MSG::default();
        while GetMessageW(&mut m, None, 0, 0).as_bool() {
            _ = TranslateMessage(&m);
            DispatchMessageW(&m);
        }
        if let Some(k) = K.take() {
            _ = k.speler.Shutdown();
        }
        Ok(())
    }
}

#[cfg(test)]
mod test {
    use super::*;
    #[test]
    fn knipsels_en_tijden() {
        assert!(is_knipsel(Path::new(r"C:\x\FC 27 2026-12-23 21.34.12 knip 2.mp4")));
        assert!(!is_knipsel(Path::new(r"C:\x\FC 27 2026-12-23 21.34.12.mp4")));
        assert_eq!(tijd(65 * SEC + SEC / 2), "1:05,5");
        assert_eq!(seconden(10 * SEC), "10 seconden");
        assert_eq!(seconden(95 * SEC / 10), "9,5 seconden");
    }
}
