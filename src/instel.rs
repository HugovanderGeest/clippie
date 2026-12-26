//! Instellingen uit `instellingen.txt` naast het programma, en het logboek.
use std::io::Write;
use std::path::PathBuf;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::*;

const VOORBEELD: &str = "\
# Clipper. Wijzigingen gelden vanaf de volgende keer dat je een spel start.

# De toets om te clippen: F1 t/m F24, Insert, Home, End, PageUp, PageDown of Pause
toets = F2

# Hoeveel seconden een clip teruggaat
seconden = 30

# Zo groot mag een clip hooguit worden. 20 is de gratis limiet van Discord.
max_mb = 20

# Hoogte van het beeld. 720 is binnen 20 MB het scherpst; heb je Nitro en max_mb hoger, kies dan 1080.
beeldlijnen = 720

# auto = GoXLR als die er is, anders je standaardmicrofoon. Of: uit, of een stuk van de naam.
microfoon = auto

# Map voor de clips. Leeg = Video's\\Clips
map =

# Programma's die Clipper niet zelf als spel herkent, of juist met rust moet laten (met komma's)
extra_spellen =
nooit_opnemen =
";

pub struct Instellingen {
    pub toets: u32,
    pub toets_naam: String,
    pub seconden: i64,
    pub max_mb: f64,
    pub beeldlijnen: u32,
    pub microfoon: String,
    pub map: PathBuf,
    pub extra: Vec<String>,
    pub nooit: Vec<String>,
}

pub fn naast_exe(naam: &str) -> PathBuf {
    std::env::current_exe().unwrap_or_default().with_file_name(naam)
}

fn videomap() -> PathBuf {
    unsafe {
        SHGetKnownFolderPath(&FOLDERID_Videos, KF_FLAG_DEFAULT, None::<HANDLE>).map_or_else(
            |_| std::env::home_dir().unwrap_or_default().join("Videos"),
            |p| {
                let s = p.to_string().unwrap_or_default();
                CoTaskMemFree(Some(p.0 as _));
                s.into()
            },
        )
    }
}

fn toetscode(s: &str) -> Option<u32> {
    let s = s.to_lowercase();
    if let Some(n) = s.strip_prefix('f').and_then(|n| n.parse::<u32>().ok()) {
        return (1..=24).contains(&n).then(|| VK_F1.0 as u32 + n - 1);
    }
    Some(
        match s.as_str() {
            "insert" => VK_INSERT,
            "home" => VK_HOME,
            "end" => VK_END,
            "pageup" => VK_PRIOR,
            "pagedown" => VK_NEXT,
            "pause" => VK_PAUSE,
            _ => return None,
        }
        .0 as u32,
    )
}

pub fn lees() -> Instellingen {
    let pad = naast_exe("instellingen.txt");
    let tekst = std::fs::read_to_string(&pad).unwrap_or_else(|_| {
        _ = std::fs::write(&pad, VOORBEELD.replace('\n', "\r\n"));
        VOORBEELD.into()
    });
    ontleed(&tekst)
}

fn ontleed(tekst: &str) -> Instellingen {
    let haal = |k: &str| {
        tekst
            .lines()
            .filter(|r| !r.trim_start().starts_with('#'))
            .filter_map(|r| r.split_once('='))
            .find(|(n, _)| n.trim().eq_ignore_ascii_case(k))
            .map(|(_, v)| v.trim().to_string())
            .unwrap_or_default()
    };
    let lijst = |k: &str| haal(k).split(',').map(|s| s.trim().to_lowercase()).filter(|s| !s.is_empty()).collect();
    let (toets, toets_naam) = toetscode(&haal("toets")).map_or((VK_F2.0 as u32, "F2".into()), |c| (c, haal("toets")));
    let map = haal("map");
    let mic = haal("microfoon").to_lowercase();
    Instellingen {
        toets,
        toets_naam,
        seconden: haal("seconden").parse().unwrap_or(30).clamp(5, 300),
        max_mb: haal("max_mb").replace(',', ".").parse().unwrap_or(20.0f64).clamp(3.0, 2000.0),
        beeldlijnen: haal("beeldlijnen").parse().unwrap_or(720).clamp(360, 2160),
        microfoon: if mic.is_empty() { "auto".into() } else { mic },
        map: if map.is_empty() { videomap().join("Clips") } else { map.into() },
        extra: lijst("extra_spellen"),
        nooit: lijst("nooit_opnemen"),
    }
}

pub fn log(s: impl AsRef<str>) {
    let pad = naast_exe("clipper.log");
    if std::fs::metadata(&pad).is_ok_and(|m| m.len() > 200_000) {
        _ = std::fs::rename(&pad, naast_exe("clipper.oud.log"));
    }
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(pad) {
        // In één keer wegschrijven, anders lopen regels van twee draden door elkaar.
        let r = format!(
            "{:04}-{:02}-{:02} {:02}:{:02}:{:02} {}\n",
            t.wYear,
            t.wMonth,
            t.wDay,
            t.wHour,
            t.wMinute,
            t.wSecond,
            s.as_ref()
        );
        _ = f.write_all(r.as_bytes());
    }
}

/// Naam van een clip: "FC 27 2026-12-23 21.34.12.mp4", in een map per spel.
pub fn clip_pad(map: &std::path::Path, spel: &str) -> PathBuf {
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    map.join(spel)
        .join(format!("{spel} {:04}-{:02}-{:02} {:02}.{:02}.{:02}.mp4", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond))
}

#[cfg(test)]
mod test {
    use super::*;
    #[test]
    fn voorbeeld_geeft_de_standaard() {
        let i = ontleed(VOORBEELD);
        assert_eq!((i.toets, i.seconden, i.max_mb, i.beeldlijnen), (0x71, 30, 20.0, 720));
        assert_eq!(i.microfoon, "auto");
        assert!(i.map.ends_with("Clips") && i.extra.is_empty());
    }
    #[test]
    fn rommel_valt_terug_op_de_standaard() {
        let i = ontleed("toets = banaan\nseconden = veel\nmax_mb = 9,5\nextra_spellen = A.exe , b.exe,");
        assert_eq!((i.toets, i.seconden, i.max_mb), (0x71, 30, 9.5));
        assert_eq!(i.extra, ["a.exe", "b.exe"]);
        assert_eq!(ontleed("toets = F9").toets, 0x78);
    }
}
