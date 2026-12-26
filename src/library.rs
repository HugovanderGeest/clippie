//! The clips on your disk: what they are called, which ones there are and which ones are old.
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};
use windows::Win32::System::SystemInformation::GetLocalTime;

/// Name of a new clip: "FC 27 2026-12-23 21.34.12". It goes in a folder with the name of the game.
pub fn new_name(game: &str) -> String {
    let t = unsafe { GetLocalTime() };
    format!("{game} {:04}-{:02}-{:02} {:02}.{:02}.{:02}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond)
}

pub fn megabytes(p: &Path) -> f64 {
    std::fs::metadata(p).map_or(0, |m| m.len()) as f64 / 1e6
}

fn stem(p: &Path) -> String {
    p.file_stem().unwrap_or_default().to_string_lossy().into()
}

/// The name without " cut 1" behind it (" knip 1" from version 1.0), if it is a cut.
fn cut_from(stem: &str) -> Option<&str> {
    let cut = |word| stem.rsplit_once(word).filter(|(_, n)| n.parse::<u32>().is_ok()).map(|(whole, _)| whole);
    cut(" cut ").or_else(|| cut(" knip "))
}

/// The first free name for a cut: "... cut 1.mp4", "... cut 2.mp4".
pub fn name_for_cut(source: &Path) -> PathBuf {
    let stem = stem(source);
    (1..).map(|n| source.with_file_name(format!("{stem} cut {n}.mp4"))).find(|p| !p.exists()).unwrap()
}

/// Does it still have the name we gave it, in the folder of the game? A cut counts, and so does each
/// of the two clips of one moment.
fn has_our_name(p: &Path) -> bool {
    let stem = stem(p);
    let name = cut_from(&stem).unwrap_or(&stem);
    let name = name.strip_suffix(" game").or(name.strip_suffix(" discord")).unwrap_or(name);
    let game = p.parent().and_then(Path::file_name).unwrap_or_default().to_string_lossy();
    let date = name.strip_prefix(&*game).unwrap_or_default();
    date.chars().map(|c| if c.is_ascii_digit() { '0' } else { c }).eq(" 0000-00-00 00.00.00".chars())
}

/// How to show a clip: the game, and when it was. A name of your own stays the way it is.
pub fn title(p: &Path) -> (String, String) {
    const MONTHS: [&str; 12] = [
        "January",
        "February",
        "March",
        "April",
        "May",
        "June",
        "July",
        "August",
        "September",
        "October",
        "November",
        "December",
    ];
    let stem = stem(p);
    let parts = || {
        // "2026-12-23 21.34.12 discord"
        let game = p.parent()?.file_name()?.to_string_lossy().into_owned();
        let when = has_our_name(p).then(|| stem.strip_prefix(&game))??.trim_start();
        let month = MONTHS.get(when[5..7].parse::<usize>().ok()?.checked_sub(1)?)?;
        let more = when[19..].trim();
        let more = if more.is_empty() { String::new() } else { format!(", {more}") };
        let text = format!("{} {month}, {}{more}", when[8..10].trim_start_matches('0'), when[11..16].replace('.', ":"));
        Some((game, text))
    };
    parts().unwrap_or((stem.clone(), String::new()))
}

/// Every video in this folder and the folders in it, newest first.
fn videos(folder: &Path) -> Vec<(SystemTime, PathBuf)> {
    let mut out = vec![];
    let mut folders = vec![folder.to_path_buf()];
    while let Some(m) = folders.pop() {
        for e in std::fs::read_dir(m).into_iter().flatten().flatten() {
            let (p, Ok(md)) = (e.path(), e.metadata()) else { continue };
            if md.is_dir() {
                folders.push(p);
            } else if p.extension().is_some_and(|x| x.eq_ignore_ascii_case("mp4")) {
                out.push((md.modified().unwrap_or(SystemTime::UNIX_EPOCH), p));
            }
        }
    }
    out.sort_by(|a, b| b.cmp(a));
    out
}

/// All clips, newest first. Cuts are left out.
pub fn clips(folder: &Path) -> Vec<PathBuf> {
    videos(folder).into_iter().map(|v| v.1).filter(|p| cut_from(&stem(p)).is_none()).collect()
}

/// The clips that are more than `days` old at the moment `now`. 0 days = none. Leaves everything alone
/// that Clippie did not make, or that you gave a name of your own.
pub fn old_clips(folder: &Path, days: u32, now: SystemTime) -> Vec<PathBuf> {
    if days == 0 {
        return vec![];
    }
    let limit = Duration::from_secs(days as u64 * 24 * 3600);
    let old = |made: SystemTime| now.duration_since(made).is_ok_and(|age| age > limit);
    videos(folder).into_iter().filter(|(made, p)| old(*made) && has_our_name(p)).map(|v| v.1).collect()
}

#[cfg(test)]
mod test {
    use super::*;
    #[test]
    fn recognizes_cuts() {
        assert_eq!(cut_from("FC 27 2026-12-23 21.34.12 cut 2"), Some("FC 27 2026-12-23 21.34.12"));
        assert_eq!(cut_from("FC 27 2026-12-23 21.34.12 knip 2"), Some("FC 27 2026-12-23 21.34.12"));
        assert_eq!(cut_from("FC 27 2026-12-23 21.34.12"), None);
    }
    #[test]
    fn only_our_own_names_count() {
        let ours = |name: &str| has_our_name(&Path::new(r"D:\Clips\FC 27").join(name));
        assert!(ours(&format!("{}.mp4", new_name("FC 27"))));
        for n in ["", " game", " discord", " cut 1", " knip 12", " discord cut 2"] {
            assert!(ours(&format!("FC 27 2026-12-23 21.34.12{n}.mp4")), "{n}");
        }
        for n in [" best goal", " cut", " cut x", " game over", "0", " best goal cut 1"] {
            assert!(!ours(&format!("FC 27 2026-12-23 21.34.12{n}.mp4")), "{n}");
        }
        for n in ["GTA 2026-12-23 21.34.12.mp4", "holiday.mp4", "FC 27.mp4", "FC 27 é.mp4"] {
            assert!(!ours(n), "{n}");
        }
    }
    #[test]
    fn a_title_you_can_read() {
        let title = |name: &str| title(&Path::new(r"D:\Clips\FC 27").join(name));
        assert_eq!(title("FC 27 2026-12-03 21.34.12.mp4"), ("FC 27".into(), "3 December, 21:34".into()));
        assert_eq!(title("FC 27 2026-12-23 21.34.12 discord.mp4").1, "23 December, 21:34, discord");
        assert_eq!(title("best goal.mp4"), ("best goal".into(), String::new()));
        assert_eq!(title("FC 27 2026-00-23 21.34.12.mp4"), ("FC 27 2026-00-23 21.34.12".into(), String::new()));
    }
    #[test]
    fn old_means_older_than_you_asked() {
        let folder = std::env::temp_dir().join(format!("clippie-old-{}", std::process::id()));
        std::fs::create_dir_all(folder.join("FC 27")).unwrap();
        let ours = folder.join("FC 27").join("FC 27 2026-12-23 21.34.12.mp4");
        let renamed = folder.join("FC 27").join("best goal.mp4");
        for p in [&ours, &renamed] {
            std::fs::write(p, "x").unwrap();
        }
        let after = |days: u64, limit| old_clips(&folder, limit, SystemTime::now() + Duration::from_secs(days * 24 * 3600 + 60));
        assert!(after(6, 7).is_empty());
        assert_eq!(after(7, 7), [ours]);
        assert!(after(5000, 0).is_empty());
        assert_eq!(clips(&folder).len(), 2);
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
