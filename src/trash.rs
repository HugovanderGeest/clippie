//! Clips you copied and deleted. They stay in the temp folder for a day: Discord can still read the
//! file that is on the clipboard, and a mistake can be undone. After that the space is free again.
//! Clips that go because they are old end up in the Recycle Bin instead.
use std::io::Result;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};
use windows::Win32::UI::Shell::*;
use windows::core::PCWSTR;

const KEEP: Duration = Duration::from_hours(24);

pub fn folder() -> PathBuf {
    std::env::temp_dir().join("Clipper")
}

/// A free place in the folder for a file with this name.
pub fn place_for(name: &Path) -> Result<PathBuf> {
    let folder = folder();
    std::fs::create_dir_all(&folder)?;
    let stem = name.file_stem().unwrap_or_default().to_string_lossy();
    let free = (1..).map(|n| if n == 1 { format!("{stem}.mp4") } else { format!("{stem} ({n}).mp4") });
    Ok(free.map(|n| folder.join(n)).find(|p| !p.exists()).unwrap())
}

/// Move a clip to the folder. Works between drives too. The player may need a moment to let go.
pub fn take(clip: &Path) -> Result<()> {
    let target = place_for(clip)?;
    patiently(|| match std::fs::rename(clip, &target) {
        Err(e) if e.kind() == std::io::ErrorKind::CrossesDevices => {
            std::fs::copy(clip, &target)?;
            std::fs::remove_file(clip)
        }
        r => r,
    })?;
    // The day starts now, not when the clip was made.
    touch(&target)
}

pub fn remove(clip: &Path) -> Result<()> {
    patiently(|| std::fs::remove_file(clip))
}

pub fn touch(p: &Path) -> Result<()> {
    std::fs::File::options().write(true).open(p)?.set_modified(SystemTime::now())
}

fn patiently(f: impl Fn() -> Result<()>) -> Result<()> {
    for _ in 0..50 {
        if f().is_ok() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    f()
}

/// Move a clip to the Recycle Bin without asking. Returns whether that worked.
pub fn recycle(clip: &Path) -> bool {
    // Windows wants a list of names here, and the list ends with an empty one.
    let list: Vec<u16> = clip.as_os_str().encode_wide().chain([0, 0]).collect();
    let mut o = SHFILEOPSTRUCTW {
        wFunc: FO_DELETE,
        pFrom: PCWSTR(list.as_ptr()),
        fFlags: (FOF_ALLOWUNDO | FOF_NO_UI).0 as u16,
        ..Default::default()
    };
    unsafe { SHFileOperationW(&mut o) == 0 && !o.fAnyOperationsAborted.as_bool() }
}

/// Throw away what has been here for more than a day.
pub fn clean_up() {
    clean(&folder(), SystemTime::now());
}

fn clean(folder: &Path, now: SystemTime) {
    for e in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        let p = e.path();
        let old = e.metadata().and_then(|m| m.modified()).is_ok_and(|t| now.duration_since(t).is_ok_and(|d| d > KEEP));
        if old && p.extension().is_some_and(|x| x == "mp4") {
            _ = std::fs::remove_file(p);
        }
    }
}

#[cfg(test)]
mod test {
    use super::*;
    #[test]
    fn keeps_a_day_and_only_removes_clips() {
        let folder = std::env::temp_dir().join(format!("clipper-test-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        for n in ["a.mp4", "b.txt"] {
            std::fs::write(folder.join(n), "x").unwrap();
        }
        let now = SystemTime::now();
        clean(&folder, now + Duration::from_hours(23));
        assert!(folder.join("a.mp4").exists());
        clean(&folder, now + Duration::from_hours(25));
        assert!(!folder.join("a.mp4").exists() && folder.join("b.txt").exists());
        std::fs::remove_file(folder.join("b.txt")).unwrap();
        std::fs::remove_dir(&folder).unwrap();
    }
}
