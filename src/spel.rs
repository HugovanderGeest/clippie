//! Is dit venster een spel? We kijken alleen van buitenaf: pad, naam en grootte.
use crate::instel::Instellingen;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Registry::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

/// Mappen waarin spelwinkels hun spellen zetten. De naam erna is de naam van het spel.
const SPELMAPPEN: [&str; 9] = [
    r"\steamapps\common\",
    r"\epic games\",
    r"\xboxgames\",
    r"\ea games\",
    r"\origin games\",
    r"\riot games\",
    r"\rockstar games\",
    r"\ubisoft game launcher\games\",
    r"\gog galaxy\games\",
];

/// Staan wel in een spelmap maar zijn geen spel, of lijken op volledig scherm maar zijn dat niet.
const GEEN_SPEL: [&str; 38] = [
    "steam.exe",
    "steamwebhelper.exe",
    "epicgameslauncher.exe",
    "epicwebhelper.exe",
    "eadesktop.exe",
    "ealauncher.exe",
    "origin.exe",
    "launcher.exe",
    "launcherpatcher.exe",
    "rockstarservice.exe",
    "socialclubhelper.exe",
    "riotclientux.exe",
    "riotclientuxrender.exe",
    "riotclientservices.exe",
    "riot client.exe",
    "upc.exe",
    "ubisoftconnect.exe",
    "minecraftlauncher.exe",
    "modrinth app.exe",
    "wallpaper32.exe",
    "wallpaper64.exe",
    "vrmonitor.exe",
    "vrserver.exe",
    "vrdashboard.exe",
    "advancedsettings.exe",
    "eaanticheat.gameservicelauncher.exe",
    "eaanticheat.installer.exe",
    "start_protected_game.exe",
    "crashreportclient.exe",
    "unitycrashhandler64.exe",
    "chrome.exe",
    "msedge.exe",
    "firefox.exe",
    "discord.exe",
    "explorer.exe",
    "vlc.exe",
    "obs64.exe",
    "clipper.exe",
];

/// Hulpprogramma's (vooral voor VR) die tussen de spellen staan of die Windows voor een spel aanziet.
const GEEN_SPELMAP: [&str; 5] =
    [r"\steamvr\", r"\ovr_advancedsettings\", r"\steamworks shared\", r"\steam controller configs\", r"\oculus-client\"];

pub struct Spel {
    pub naam: String,
    pub exe: String,
}

pub enum Oordeel {
    Nee,
    /// Wel een spel, maar het venster is nog te klein (opstartscherm). Straks nog eens kijken.
    Straks,
    Ja(Spel),
}

pub fn pad_van(hwnd: HWND) -> Option<String> {
    unsafe {
        let mut pid = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        // Alleen het beperkte recht: genoeg voor het pad en ook toegestaan bij een anticheat.
        let h = Owned::new(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?);
        let (mut buf, mut n) = ([0u16; 1024], 1024);
        QueryFullProcessImageNameW(*h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut n).ok()?;
        Some(String::from_utf16_lossy(&buf[..n as usize]))
    }
}

fn titel(hwnd: HWND) -> String {
    let mut b = [0u16; 256];
    let n = unsafe { GetWindowTextW(hwnd, &mut b) };
    String::from_utf16_lossy(&b[..n.max(0) as usize])
}

/// Windows houdt zelf bij welke programma's spellen zijn (voor de Game Bar).
fn windows_kent_het(pad: &str) -> bool {
    unsafe {
        let mut k = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, w!(r"System\GameConfigStore\Children"), None, KEY_READ, &mut k).is_err() {
            return false;
        }
        let k = Owned::new(k);
        for i in 0.. {
            let (mut naam, mut n) = ([0u16; 256], 256);
            if RegEnumKeyExW(*k, i, Some(PWSTR(naam.as_mut_ptr())), &mut n, None, None, None, None).is_err() {
                return false;
            }
            let (mut buf, mut n) = ([0u16; 1024], 2048);
            let r = RegGetValueW(
                *k,
                PCWSTR(naam.as_ptr()),
                w!("MatchedExeFullPath"),
                RRF_RT_REG_SZ,
                None,
                Some(buf.as_mut_ptr() as _),
                Some(&mut n),
            );
            let lengte = (n as usize / 2).saturating_sub(1);
            if r.is_ok() && lengte > 0 && String::from_utf16_lossy(&buf[..lengte]).eq_ignore_ascii_case(pad) {
                return true;
            }
        }
        false
    }
}

/// Maak van een titel of mapnaam iets dat een bestandsnaam mag zijn.
fn netjes(s: &str) -> String {
    let s: String = s.chars().filter(|c| !r#"\/:*?"<>|™®©"#.contains(*c) && !c.is_control()).collect();
    let s: String = s.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(60).collect();
    let s = s.trim_end_matches(['.', ' ']);
    if s.is_empty() { "Spel".into() } else { s.into() }
}

/// De naam uit het pad, bijv. "...\steamapps\common\EA SPORTS FC 27\FC27.exe" -> "EA SPORTS FC 27".
fn uit_spelmap(pad: &str) -> Option<String> {
    let klein = pad.to_ascii_lowercase();
    SPELMAPPEN.iter().find_map(|m| {
        let rest = &pad[klein.find(m)? + m.len()..];
        let (map, _) = rest.split_once('\\')?;
        (!map.eq_ignore_ascii_case("launcher")).then(|| netjes(map))
    })
}

pub fn naam_van(pad: &str, titel: &str) -> String {
    if let Some(n) = uit_spelmap(pad) {
        return n;
    }
    if pad.to_lowercase().ends_with("javaw.exe") && titel.starts_with("Minecraft") {
        return "Minecraft".into();
    }
    netjes(if titel.trim().is_empty() { pad.rsplit('\\').next().unwrap_or("").trim_end_matches(".exe") } else { titel })
}

/// Hoort dit programma bij een spel (los van het venster)?
fn programma_is_spel(pad: &str, i: &Instellingen) -> bool {
    let exe = pad.rsplit('\\').next().unwrap_or("").to_lowercase();
    if i.nooit.contains(&exe) {
        return false;
    }
    if i.extra.contains(&exe) {
        return true;
    }
    let klein = pad.to_lowercase();
    if GEEN_SPELMAP.iter().any(|m| klein.contains(m)) {
        return false;
    }
    !GEEN_SPEL.contains(&exe.as_str()) && (uit_spelmap(pad).is_some() || windows_kent_het(pad))
}

pub fn beoordeel(hwnd: HWND, i: &Instellingen) -> Oordeel {
    unsafe {
        if hwnd.is_invalid() || !IsWindowVisible(hwnd).as_bool() {
            return Oordeel::Nee;
        }
        let Some(pad) = pad_van(hwnd) else { return Oordeel::Nee };
        if !programma_is_spel(&pad, i) {
            return Oordeel::Nee;
        }
        let mut verborgen = 0u32;
        _ = DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, &mut verborgen as *mut _ as _, 4);
        let (mut r, mut m) = (RECT::default(), MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() });
        _ = GetClientRect(hwnd, &mut r);
        _ = GetMonitorInfoW(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST), &mut m);
        let vlak = |r: RECT| (r.right - r.left) as i64 * (r.bottom - r.top) as i64;
        // Minstens een derde van het scherm; launchers en opstartplaatjes zijn kleiner.
        if verborgen != 0 || IsIconic(hwnd).as_bool() || vlak(r) * 3 < vlak(m.rcMonitor) {
            return Oordeel::Straks;
        }
        Oordeel::Ja(Spel { naam: naam_van(&pad, &titel(hwnd)), exe: pad })
    }
}

#[cfg(test)]
mod test {
    use super::*;
    fn i(extra: &str, nooit: &str) -> Instellingen {
        let mut i = crate::instel::lees();
        i.extra = vec![extra.into()];
        i.nooit = vec![nooit.into()];
        i
    }
    #[test]
    fn herkent_spellen_en_laat_de_rest_met_rust() {
        let i = i("mijnspel.exe", "rematch.exe");
        let s = r"C:\Program Files (x86)\Steam\steamapps\common";
        assert!(programma_is_spel(&format!(r"{s}\EA SPORTS FC 27\FC27.exe"), &i));
        assert!(programma_is_spel(r"C:\Program Files\Rockstar Games\Grand Theft Auto V Enhanced\GTA5_Enhanced.exe", &i));
        assert!(programma_is_spel(r"D:\los\MijnSpel.exe", &i));
        assert!(!programma_is_spel(&format!(r"{s}\EA SPORTS FC 27\EAAntiCheat.GameServiceLauncher.exe"), &i));
        assert!(!programma_is_spel(&format!(r"{s}\Rematch\Rematch.exe"), &i));
        assert!(!programma_is_spel(r"C:\Program Files\Rockstar Games\Launcher\LauncherX.exe", &i));
        assert!(!programma_is_spel(r"C:\Program Files\Google\Chrome\Application\chrome.exe", &i));
        assert!(!programma_is_spel(r"C:\Windows\System32\notepad.exe", &i));
        assert!(!programma_is_spel(&format!(r"{s}\SteamVR\tools\steamvr_tutorial.exe"), &i));
        assert!(programma_is_spel(&format!(r"{s}\VRChat\VRChat.exe"), &i));
    }
    #[test]
    fn namen() {
        assert_eq!(
            naam_van(r"C:\x\steamapps\common\Tom Clancy's Rainbow Six Siege\multiexe\RainbowSix.exe", "x"),
            "Tom Clancy's Rainbow Six Siege"
        );
        assert_eq!(naam_van(r"C:\j\javaw.exe", "Minecraft* 1.21.4 - Singleplayer"), "Minecraft");
        assert_eq!(naam_van(r"C:\j\iets.exe", "Wat: een / titel™ "), "Wat een titel");
        assert_eq!(naam_van(r"C:\j\iets.exe", ""), "iets");
    }
}
