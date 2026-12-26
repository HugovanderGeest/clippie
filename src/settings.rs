//! Settings from `settings.txt` next to the program, and the log file.
use std::io::Write;
use std::path::PathBuf;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::*;

const FILE: &str = "settings.txt";

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub key: u32,
    pub key_name: String,
    pub seconds: i64,
    pub max_mb: f64,
    pub height: u32,
    pub fps: u32,
    pub microphone: String,
    pub folder: PathBuf,
    pub extra: Vec<String>,
    pub never: Vec<String>,
}

impl Settings {
    /// The whole file, with an explanation of every line.
    fn to_text(&self) -> String {
        let folder = if self.folder == default_folder() { String::new() } else { self.folder.display().to_string() };
        format!(
            "\
# Clipper. Easiest to change with the settings window (right-click the icon next to the clock).
# If you edit this file by hand, the changes count from the next game you start.

# The key to clip with: F1 to F24, Insert, Home, End, PageUp, PageDown or Pause
key = {}

# How many seconds a clip goes back
seconds = {}

# The largest a clip may get. Discord takes 20 for free, 50 with Nitro Basic and 500 with Nitro.
max_mb = {}

# Height of the video: 720, 1080 or 1440. Within 20 MB, 720 is the sharpest.
height = {}

# Frames per second: 30 or 60
fps = {}

# auto = GoXLR if there is one, otherwise your default microphone. Or: off, or part of the name.
microphone = {}

# Folder for the clips. Empty = Videos\\Clips
folder = {folder}

# Programs Clipper does not recognize as a game, or should leave alone (separated by commas)
extra_games = {}
never_record = {}
",
            self.key_name,
            self.seconds,
            self.max_mb,
            self.height,
            self.fps,
            self.microphone,
            self.extra.join(", "),
            self.never.join(", "),
        )
    }

    pub fn save(&self) -> std::io::Result<()> {
        std::fs::write(beside_exe(FILE), self.to_text().replace('\n', "\r\n"))
    }
}

pub fn beside_exe(name: &str) -> PathBuf {
    std::env::current_exe().unwrap_or_default().with_file_name(name)
}

fn videos_folder() -> PathBuf {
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

fn default_folder() -> PathBuf {
    videos_folder().join("Clips")
}

/// The keys you can clip with, besides F1 to F24.
const KEYS: [(&str, VIRTUAL_KEY); 6] =
    [("Insert", VK_INSERT), ("Home", VK_HOME), ("End", VK_END), ("PageUp", VK_PRIOR), ("PageDown", VK_NEXT), ("Pause", VK_PAUSE)];

/// The name of a key, if you can clip with it.
pub fn key_name(code: u32) -> Option<String> {
    let first = VK_F1.0 as u32;
    if (first..first + 24).contains(&code) {
        return Some(format!("F{}", code - first + 1));
    }
    KEYS.iter().find(|k| k.1.0 as u32 == code).map(|k| k.0.into())
}

fn key_code(s: &str) -> Option<u32> {
    (1..=0xfe).find(|c| key_name(*c).is_some_and(|n| n.eq_ignore_ascii_case(s)))
}

pub fn load() -> Settings {
    match std::fs::read_to_string(beside_exe(FILE)) {
        Ok(text) => parse(&text),
        Err(_) => {
            let s = defaults();
            _ = s.save();
            s
        }
    }
}

pub fn defaults() -> Settings {
    parse("")
}

fn parse(text: &str) -> Settings {
    let get = |k: &str| {
        text.lines()
            .filter(|r| !r.trim_start().starts_with('#'))
            .filter_map(|r| r.split_once('='))
            .find(|(n, _)| n.trim().eq_ignore_ascii_case(k))
            .map(|(_, v)| v.trim().to_string())
            .unwrap_or_default()
    };
    let list = |k: &str| get(k).split(',').map(|s| s.trim().to_lowercase()).filter(|s| !s.is_empty()).collect();
    let key = key_code(&get("key")).unwrap_or(VK_F2.0 as u32);
    let folder = get("folder");
    let mic = get("microphone");
    Settings {
        key,
        key_name: key_name(key).unwrap_or_default(),
        seconds: get("seconds").parse().unwrap_or(30).clamp(5, 300),
        max_mb: get("max_mb").replace(',', ".").parse().unwrap_or(20.0f64).clamp(3.0, 2000.0),
        height: get("height").parse().unwrap_or(720).clamp(360, 2160),
        fps: if get("fps").parse().unwrap_or(60) < 45 { 30 } else { 60 },
        microphone: if mic.is_empty() { "auto".into() } else { mic },
        folder: if folder.is_empty() { default_folder() } else { folder.into() },
        extra: list("extra_games"),
        never: list("never_record"),
    }
}

pub fn log(s: impl AsRef<str>) {
    let path = beside_exe("clipper.log");
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > 200_000) {
        _ = std::fs::rename(&path, beside_exe("clipper.old.log"));
    }
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        // Write it in one go, otherwise lines from two threads get mixed up.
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

/// Name of a clip: "FC 27 2026-12-23 21.34.12.mp4", in a folder per game.
pub fn clip_path(folder: &std::path::Path, game: &str) -> PathBuf {
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    folder
        .join(game)
        .join(format!("{game} {:04}-{:02}-{:02} {:02}.{:02}.{:02}.mp4", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond))
}

#[cfg(test)]
mod test {
    use super::*;
    #[test]
    fn empty_file_gives_the_defaults() {
        let s = parse("");
        assert_eq!((s.key, s.seconds, s.max_mb, s.height, s.fps), (0x71, 30, 20.0, 720, 60));
        assert_eq!((s.key_name.as_str(), s.microphone.as_str()), ("F2", "auto"));
        assert!(s.folder.ends_with("Clips") && s.extra.is_empty());
    }
    #[test]
    fn garbage_falls_back_to_the_default() {
        let s = parse("key = banana\nseconds = many\nmax_mb = 9,5\nfps = 12\nextra_games = A.exe , b.exe,");
        assert_eq!((s.key, s.seconds, s.max_mb, s.fps), (0x71, 30, 9.5, 30));
        assert_eq!(s.extra, ["a.exe", "b.exe"]);
        assert_eq!(parse("key = F9").key, 0x78);
        assert_eq!(parse("key = pagedown").key_name, "PageDown");
    }
    #[test]
    fn what_you_save_is_what_you_get_back() {
        let s = Settings {
            key: 0x2d,
            key_name: "Insert".into(),
            seconds: 60,
            max_mb: 500.0,
            height: 1440,
            fps: 30,
            microphone: "Chat Mic (TC-Helicon GoXLR)".into(),
            folder: r"D:\My clips".into(),
            extra: vec!["a.exe".into(), "b.exe".into()],
            never: vec!["c.exe".into()],
        };
        assert_eq!(parse(&s.to_text().replace('\n', "\r\n")), s);
        assert_eq!(parse(&parse("").to_text()), parse(""));
    }
}
