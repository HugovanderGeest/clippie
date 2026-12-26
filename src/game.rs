//! Is this window a game? We only look from the outside: path, name and size.
use crate::settings::Settings;
use crate::window::screen_of;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::System::Registry::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

/// Folders where game stores put their games. The name after it is the name of the game.
const GAME_FOLDERS: [&str; 9] = [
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

/// In a game folder but not a game, or looks like fullscreen but isn't.
const NOT_A_GAME: [&str; 38] = [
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

/// Tools (mostly for VR) that sit between the games or that Windows mistakes for a game.
const NOT_A_GAME_FOLDER: [&str; 5] =
    [r"\steamvr\", r"\ovr_advancedsettings\", r"\steamworks shared\", r"\steam controller configs\", r"\oculus-client\"];

pub struct Game {
    pub name: String,
    pub exe: String,
}

pub enum Verdict {
    No,
    /// It is a game, but the window is still too small (splash screen). Look again shortly.
    Later,
    Yes(Game),
}

pub fn path_of(hwnd: HWND) -> Option<String> {
    unsafe {
        let mut pid = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        // Only the limited right: enough for the path, and allowed with an anti-cheat too.
        let h = Owned::new(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?);
        let (mut buf, mut n) = ([0u16; 1024], 1024);
        QueryFullProcessImageNameW(*h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut n).ok()?;
        Some(String::from_utf16_lossy(&buf[..n as usize]))
    }
}

fn title(hwnd: HWND) -> String {
    let mut b = [0u16; 256];
    let n = unsafe { GetWindowTextW(hwnd, &mut b) };
    String::from_utf16_lossy(&b[..n.max(0) as usize])
}

/// Windows keeps track of which programs are games (for the Game Bar).
fn known_to_windows(path: &str) -> bool {
    unsafe {
        let mut k = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, w!(r"System\GameConfigStore\Children"), None, KEY_READ, &mut k).is_err() {
            return false;
        }
        let k = Owned::new(k);
        for i in 0.. {
            let (mut name, mut n) = ([0u16; 256], 256);
            if RegEnumKeyExW(*k, i, Some(PWSTR(name.as_mut_ptr())), &mut n, None, None, None, None).is_err() {
                return false;
            }
            let (mut buf, mut n) = ([0u16; 1024], 2048);
            let r = RegGetValueW(
                *k,
                PCWSTR(name.as_ptr()),
                w!("MatchedExeFullPath"),
                RRF_RT_REG_SZ,
                None,
                Some(buf.as_mut_ptr() as _),
                Some(&mut n),
            );
            let length = (n as usize / 2).saturating_sub(1);
            if r.is_ok() && length > 0 && String::from_utf16_lossy(&buf[..length]).eq_ignore_ascii_case(path) {
                return true;
            }
        }
        false
    }
}

fn is_cloaked(hwnd: HWND) -> bool {
    let mut cloaked = 0u32;
    unsafe { _ = DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, &mut cloaked as *mut _ as _, 4) };
    cloaked != 0
}

/// Parts of Windows (and us) that have a window without being a program you would pick.
const NOT_A_PROGRAM: [&str; 4] = ["clipper.exe", "explorer.exe", "applicationframehost.exe", "textinputhost.exe"];

/// The programs with a window right now, as title and exe. The one you used last comes first.
pub fn running() -> Vec<(String, String)> {
    extern "system" fn add(h: HWND, l: LPARAM) -> BOOL {
        let out = unsafe { &mut *(l.0 as *mut Vec<(String, String)>) };
        let is_main = unsafe {
            IsWindowVisible(h).as_bool()
                && GetWindow(h, GW_OWNER).is_err()
                && GetWindowLongW(h, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW.0 == 0
        };
        let title = title(h);
        if is_main
            && !title.is_empty()
            && !is_cloaked(h)
            && let Some(path) = path_of(h)
        {
            let exe = exe_of(&path);
            if !NOT_A_PROGRAM.contains(&exe.as_str()) && !out.iter().any(|p| p.1 == exe) {
                out.push((title, exe));
            }
        }
        true.into()
    }
    let mut out = vec![];
    unsafe { _ = EnumWindows(Some(add), LPARAM(&mut out as *mut _ as isize)) };
    out
}

/// "C:\Games\FC27.exe" -> "fc27.exe"
fn exe_of(path: &str) -> String {
    path.rsplit('\\').next().unwrap_or("").to_lowercase()
}

/// Turn a title or folder name into something a file name can be.
fn tidy(s: &str) -> String {
    let s: String = s.chars().filter(|c| !r#"\/:*?"<>|™®©"#.contains(*c) && !c.is_control()).collect();
    let s: String = s.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(60).collect();
    let s = s.trim_end_matches(['.', ' ']);
    if s.is_empty() { "Game".into() } else { s.into() }
}

/// The name from the path, e.g. "...\steamapps\common\EA SPORTS FC 27\FC27.exe" -> "EA SPORTS FC 27".
fn from_game_folder(path: &str) -> Option<String> {
    let lower = path.to_ascii_lowercase();
    GAME_FOLDERS.iter().find_map(|m| {
        let rest = &path[lower.find(m)? + m.len()..];
        let (folder, _) = rest.split_once('\\')?;
        (!folder.eq_ignore_ascii_case("launcher")).then(|| tidy(folder))
    })
}

pub fn name_of(path: &str, title: &str) -> String {
    if let Some(n) = from_game_folder(path) {
        return n;
    }
    if path.to_lowercase().ends_with("javaw.exe") && title.starts_with("Minecraft") {
        return "Minecraft".into();
    }
    tidy(if title.trim().is_empty() { path.rsplit('\\').next().unwrap_or("").trim_end_matches(".exe") } else { title })
}

/// Does this program belong to a game (apart from its window)?
fn is_game_program(path: &str, settings: &Settings) -> bool {
    let exe = exe_of(path);
    if settings.never.contains(&exe) {
        return false;
    }
    if settings.extra.contains(&exe) {
        return true;
    }
    let lower = path.to_lowercase();
    if NOT_A_GAME_FOLDER.iter().any(|m| lower.contains(m)) {
        return false;
    }
    !NOT_A_GAME.contains(&exe.as_str()) && (from_game_folder(path).is_some() || known_to_windows(path))
}

pub fn judge(hwnd: HWND, settings: &Settings) -> Verdict {
    unsafe {
        if hwnd.is_invalid() || !IsWindowVisible(hwnd).as_bool() {
            return Verdict::No;
        }
        let Some(path) = path_of(hwnd) else { return Verdict::No };
        if !is_game_program(&path, settings) {
            return Verdict::No;
        }
        let mut r = RECT::default();
        _ = GetClientRect(hwnd, &mut r);
        let area = |r: RECT| (r.right - r.left) as i64 * (r.bottom - r.top) as i64;
        // At least a third of the screen; launchers and splash screens are smaller.
        if is_cloaked(hwnd) || IsIconic(hwnd).as_bool() || area(r) * 3 < area(screen_of(hwnd).rcMonitor) {
            return Verdict::Later;
        }
        Verdict::Yes(Game { name: name_of(&path, &title(hwnd)), exe: path })
    }
}

#[cfg(test)]
mod test {
    use super::*;
    fn with(extra: &str, never: &str) -> Settings {
        let mut s = crate::settings::defaults();
        s.extra = vec![extra.into()];
        s.never = vec![never.into()];
        s
    }
    #[test]
    fn recognizes_games_and_leaves_the_rest_alone() {
        let i = with("mygame.exe", "rematch.exe");
        let s = r"C:\Program Files (x86)\Steam\steamapps\common";
        assert!(is_game_program(&format!(r"{s}\EA SPORTS FC 27\FC27.exe"), &i));
        assert!(is_game_program(r"C:\Program Files\Rockstar Games\Grand Theft Auto V Enhanced\GTA5_Enhanced.exe", &i));
        assert!(is_game_program(r"D:\misc\MyGame.exe", &i));
        assert!(!is_game_program(&format!(r"{s}\EA SPORTS FC 27\EAAntiCheat.GameServiceLauncher.exe"), &i));
        assert!(!is_game_program(&format!(r"{s}\Rematch\Rematch.exe"), &i));
        assert!(!is_game_program(r"C:\Program Files\Rockstar Games\Launcher\LauncherX.exe", &i));
        assert!(!is_game_program(r"C:\Program Files\Google\Chrome\Application\chrome.exe", &i));
        assert!(!is_game_program(r"C:\Windows\System32\notepad.exe", &i));
        assert!(!is_game_program(&format!(r"{s}\SteamVR\tools\steamvr_tutorial.exe"), &i));
        assert!(is_game_program(&format!(r"{s}\VRChat\VRChat.exe"), &i));
    }
    #[test]
    fn names() {
        assert_eq!(
            name_of(r"C:\x\steamapps\common\Tom Clancy's Rainbow Six Siege\multiexe\RainbowSix.exe", "x"),
            "Tom Clancy's Rainbow Six Siege"
        );
        assert_eq!(name_of(r"C:\j\javaw.exe", "Minecraft* 1.21.4 - Singleplayer"), "Minecraft");
        assert_eq!(name_of(r"C:\j\thing.exe", "What: a / title™ "), "What a title");
        assert_eq!(name_of(r"C:\j\thing.exe", ""), "thing");
    }
}
