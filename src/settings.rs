//! Settings from `settings.txt` next to the program, and the log file.
use crate::audio::Sound;
use crate::draw::COLORS;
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
    /// Motion blur strength: 0 = off, 1 = lowest, 5 = heaviest.
    pub motion_blur: u8,
    /// Interpolate 60 fps recordings up to 144 fps locally on the GPU.
    pub interpolate: bool,
    pub sound: Sound,
    pub microphone: String,
    pub folder: PathBuf,
    /// Throw clips away once they are this many days old. 0 = never.
    pub delete_after_days: u32,
    pub extra: Vec<String>,
    pub never: Vec<String>,
    /// The color of the windows, as 0xRRGGBB.
    pub color: u32,
}

impl Settings {
    /// The whole file, with an explanation of every line.
    fn to_text(&self) -> String {
        let folder = if self.folder == default_folder() { String::new() } else { self.folder.display().to_string() };
        format!(
            "\
# Clippie. Easiest to change with the settings window (right-click the icon next to the clock).
# If you edit this file by hand, the changes count from the next game you start.

# The key to clip with: F1 to F24, Insert, Home, End, PageUp, PageDown or Pause
key = {}

# How many seconds a clip goes back
seconds = {}

# The largest a clip may get. Discord takes 20 for free, 50 with Nitro Basic and 500 with Nitro.
max_mb = {}

# Height of the video: 720, 1080 or 1440. Within 20 MB, 720 is the sharpest.
height = {}

# Frames per second: 30, 60 or 144
fps = {}

# Smooth motion blur by blending frames on the GPU: 0 (off) to 5 (heaviest)
motion_blur = {}

# Interpolate 60 fps recordings up to 144 fps locally on the GPU: on or off
interpolate = {}

# What you hear in a clip: everything, game, game and discord, discord or two clips.
# With two clips you get one with the game and one with Discord and your microphone.
sound = {}

# auto = GoXLR if there is one, otherwise your default microphone. Or: off, or part of the name.
microphone = {}

# Folder for the clips. Empty = Videos\\Clips
folder = {folder}

# Move clips to the Recycle Bin once they are this many days old. 0 = never. Renamed clips stay.
delete_after_days = {}

# Programs Clippie does not recognize as a game, or should leave alone (separated by commas)
extra_games = {}
never_record = {}

# Color of the windows: {}, or your own like #3b5eee
color = {}
",
            self.key_name,
            self.seconds,
            self.max_mb,
            self.height,
            self.fps,
            self.motion_blur,
            if self.interpolate { "on" } else { "off" },
            self.sound.name(),
            self.microphone,
            self.delete_after_days,
            self.extra.join(", "),
            self.never.join(", "),
            COLORS.map(|c| c.0).join(", "),
            COLORS.iter().find(|c| c.1 == self.color).map_or(format!("#{:06x}", self.color), |c| c.0.into()),
        )
    }

    /// Would a recording be the same with these other settings?
    pub fn records_like(&self, other: &Self) -> bool {
        *self == Self { color: self.color, delete_after_days: self.delete_after_days, ..other.clone() }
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
    let sound = get("sound");
    Settings {
        key,
        key_name: key_name(key).unwrap_or_default(),
        seconds: get("seconds").parse().unwrap_or(30).clamp(5, 300),
        max_mb: get("max_mb").replace(',', ".").parse().unwrap_or(20.0f64).clamp(3.0, 2000.0),
        height: get("height").parse().unwrap_or(720).clamp(360, 2160),
        fps: match get("fps").parse().unwrap_or(60) {
            0..=44 => 30,
            45..=101 => 60,
            _ => 144,
        },
        motion_blur: {
            let mb = get("motion_blur");
            match mb.to_ascii_lowercase().as_str() {
                "on" | "true" | "yes" => 3,
                "off" | "false" | "no" | "" => 0,
                _ => mb.parse::<u8>().unwrap_or(0).min(5),
            }
        },
        interpolate: matches!(get("interpolate").to_ascii_lowercase().as_str(), "on" | "true" | "1" | "yes"),
        sound: Sound::ALL.iter().find(|s| s.1.eq_ignore_ascii_case(&sound)).map_or(Sound::Everything, |s| s.0),
        microphone: if mic.is_empty() { "auto".into() } else { mic },
        folder: if folder.is_empty() { default_folder() } else { folder.into() },
        delete_after_days: get("delete_after_days").parse().unwrap_or(0),
        extra: list("extra_games"),
        never: list("never_record"),
        color: parse_color(&get("color")).unwrap_or(COLORS[0].1),
    }
}

/// The name of a color, or #rrggbb.
fn parse_color(s: &str) -> Option<u32> {
    let own = || s.strip_prefix('#').filter(|h| h.len() == 6).and_then(|h| u32::from_str_radix(h, 16).ok());
    COLORS.iter().find(|c| c.0.eq_ignore_ascii_case(s)).map(|c| c.1).or_else(own)
}

pub fn log(s: impl AsRef<str>) {
    let path = beside_exe("clippie.log");
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > 200_000) {
        _ = std::fs::rename(&path, beside_exe("clippie.old.log"));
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

#[cfg(test)]
mod test {
    use super::*;
    #[test]
    fn empty_file_gives_the_defaults() {
        let s = parse("");
        assert_eq!((s.key, s.seconds, s.max_mb, s.height, s.fps), (0x71, 30, 20.0, 720, 60));
        assert_eq!((s.key_name.as_str(), s.microphone.as_str()), ("F2", "auto"));
        assert!(s.folder.ends_with("Clips") && s.extra.is_empty());
        assert_eq!((s.sound, s.delete_after_days), (Sound::Everything, 0));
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
            fps: 144,
            motion_blur: 4,
            interpolate: true,
            sound: Sound::TwoClips,
            microphone: "Chat Mic (TC-Helicon GoXLR)".into(),
            folder: r"D:\My clips".into(),
            delete_after_days: 30,
            extra: vec!["a.exe".into(), "b.exe".into()],
            never: vec!["c.exe".into()],
            color: 0x12abcd,
        };
        assert_eq!(parse(&s.to_text().replace('\n', "\r\n")), s);
        assert_eq!(parse(&parse("").to_text()), parse(""));
        for (sound, _) in Sound::ALL {
            assert_eq!(parse(&Settings { sound, ..defaults() }.to_text()).sound, sound);
        }
        for (_, color) in COLORS {
            assert_eq!(parse(&Settings { color, ..defaults() }.to_text()).color, color);
        }
    }
    #[test]
    fn colors_by_name_or_number() {
        assert_eq!(parse("color = Purple").color, COLORS[2].1);
        assert_eq!(parse("color = #FF8800").color, 0xff8800);
        for wrong in ["", "#ff", "#gg0000", "banana"] {
            assert_eq!(parse(&format!("color = {wrong}")).color, COLORS[0].1, "{wrong}");
        }
    }
    #[test]
    fn only_a_different_recording_starts_again() {
        let s = defaults();
        assert!(s.records_like(&Settings { color: 0, delete_after_days: 7, ..defaults() }));
        assert!(!s.records_like(&Settings { fps: 30, ..defaults() }));
        assert!(!s.records_like(&Settings { motion_blur: 3, ..defaults() }));
        assert!(!s.records_like(&Settings { interpolate: true, ..defaults() }));
        assert!(!s.records_like(&Settings { sound: Sound::Game, ..defaults() }));
    }
}
