//! A newer version on GitHub: finding it, and putting it in the place of this one.
//!
//! Only the window with your clips looks for it, once when you open it. The part that records your game
//! never goes online.
use crate::pages::M_UPDATE;
use crate::settings::log;
use std::ffi::c_void;
use std::path::Path;
use std::sync::Mutex;
use windows::Win32::Foundation::*;
use windows::Win32::Networking::WinHttp::*;
use windows::Win32::Security::Cryptography::{BCRYPT_SHA256_ALG_HANDLE, BCryptHash};
use windows::Win32::System::Threading::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
const REPO: &str = "HugovanderGeest/clippie";
/// More than this is not a Clippie.
const MOST: usize = 50_000_000;

/// Where the releases are.
#[derive(Clone, Copy)]
struct Site {
    api: &'static str,
    files: &'static str,
    port: u16,
}

const GITHUB: Site = Site { api: "api.github.com", files: "github.com", port: INTERNET_DEFAULT_HTTPS_PORT };

#[derive(Clone, Debug, PartialEq)]
struct Release {
    version: String,
    /// What the file has to be, according to GitHub.
    sha256: String,
}

#[derive(Clone)]
enum State {
    Nothing,
    Available(Release),
    Busy(Release),
    Failed(Release),
    /// The new one is in place, only this one is still running.
    Ready,
}

static STATE: Mutex<State> = Mutex::new(State::Nothing);

fn state() -> State {
    STATE.lock().map_or(State::Nothing, |s| s.clone())
}

fn set_state(s: State, window: isize) {
    if let Ok(mut now) = STATE.lock() {
        *now = s;
    }
    unsafe { _ = PostMessageW(Some(HWND(window as _)), M_UPDATE, WPARAM(0), LPARAM(0)) };
}

/// What to put on the button, and what to say about it. None: there is nothing to update.
pub fn button() -> Option<(&'static str, String)> {
    match state() {
        State::Nothing => None,
        State::Available(r) => Some(("Update", format!("Version {} is out", r.version))),
        State::Busy(r) => Some(("Updating", format!("Getting version {}", r.version))),
        State::Failed(_) => Some(("Try again", "Updating failed, see clippie.log".into())),
        State::Ready => Some(("Updating", String::new())),
    }
}

pub fn ready() -> bool {
    matches!(state(), State::Ready)
}

/// See if there is a newer version, in the background. The window gets `M_UPDATE` if there is.
pub fn look(window: HWND) {
    let h = window.0 as isize;
    std::thread::spawn(move || {
        // Without internet there is simply nothing to report.
        if let Some(r) = newest(GITHUB).ok().flatten().filter(|r| newer(&r.version, VERSION)) {
            set_state(State::Available(r), h);
        }
        // What the last update left behind. By now that one has stopped.
        if let Ok(exe) = std::env::current_exe() {
            _ = std::fs::remove_file(exe.with_extension("old"));
        }
    });
}

/// Get the new version and put it in place, in the background. The window gets `M_UPDATE` afterwards.
pub fn install(window: HWND) {
    let (State::Available(r) | State::Failed(r)) = state() else { return };
    let h = window.0 as isize;
    set_state(State::Busy(r.clone()), h);
    std::thread::spawn(move || {
        let result = download(GITHUB, &r).and_then(|new| Ok(replace(&std::env::current_exe()?, &new)?));
        match result {
            Ok(()) => {
                log(format!("updated from {VERSION} to {}", r.version));
                set_state(State::Ready, h);
            }
            Err(e) => {
                log(format!("could not update to {}: {e}", r.version));
                set_state(State::Failed(r), h);
            }
        }
    });
}

/// Start the new version, once the windows of this one are gone.
pub fn restart() {
    let start = |arguments: &[&str]| {
        let started = std::env::current_exe().and_then(|exe| std::process::Command::new(exe).args(arguments).spawn());
        if let Err(e) = started {
            log(format!("could not start the new version: {e}"));
        }
    };
    unsafe {
        // The one next to the clock: ask it to stop, and wait for that because there can only be one.
        if let Ok(h) = FindWindowW(w!("ClippieWatcher"), None) {
            let mut id = 0;
            GetWindowThreadProcessId(h, Some(&mut id));
            let old = OpenProcess(PROCESS_SYNCHRONIZE, false, id);
            _ = PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0));
            if let Ok(old) = old {
                WaitForSingleObject(old, 10_000);
                _ = CloseHandle(old);
            }
            start(&[]);
        }
    }
    start(&["--trim"]);
}

/// The newest release that has our program in it.
fn newest(site: Site) -> Result<Option<Release>> {
    let answer = get(site.api, site.port, &format!("/repos/{REPO}/releases/latest"))?;
    Ok(release(&String::from_utf8_lossy(&answer)))
}

fn download(site: Site, r: &Release) -> Result<Vec<u8>> {
    let file = get(site.files, site.port, &format!("/{REPO}/releases/download/v{}/clippie.exe", r.version))?;
    if sha256(&file)? != r.sha256 {
        return Err(Error::new(E_FAIL, "the file is not the one GitHub promised"));
    }
    Ok(file)
}

/// Put the new program where the old one is. That one is running, so you can't write over it, but you
/// can give it another name.
fn replace(exe: &Path, new: &[u8]) -> std::io::Result<()> {
    let (fresh, old) = (exe.with_extension("new"), exe.with_extension("old"));
    std::fs::write(&fresh, new)?;
    std::fs::rename(exe, &old)?;
    std::fs::rename(&fresh, exe).inspect_err(|_| _ = std::fs::rename(&old, exe))
}

/// The value with this name in the answer from GitHub, up to where it ends.
fn value<'a>(json: &'a str, name: &str) -> Option<&'a str> {
    let rest = json.split_once(&format!("\"{name}\":"))?.1.trim_start().strip_prefix('"')?;
    Some(rest.split_once('"')?.0)
}

fn release(json: &str) -> Option<Release> {
    let version = value(json, "tag_name")?.trim_start_matches('v');
    numbers(version)?;
    let sha256 = value(json.split_once("\"clippie.exe\"")?.1, "digest")?.strip_prefix("sha256:")?;
    Some(Release { version: version.into(), sha256: sha256.into() })
}

fn numbers(version: &str) -> Option<Vec<u32>> {
    version.split('.').map(|n| n.parse().ok()).collect()
}

fn newer(a: &str, b: &str) -> bool {
    numbers(a) > numbers(b)
}

fn sha256(data: &[u8]) -> Result<String> {
    let mut hash = [0; 32];
    unsafe { BCryptHash(BCRYPT_SHA256_ALG_HANDLE, None, data, &mut hash) }.ok()?;
    Ok(hash.iter().map(|b| format!("{b:02x}")).collect())
}

struct Handle(*mut c_void);

impl Handle {
    fn new(h: *mut c_void) -> Result<Self> {
        if h.is_null() { Err(Error::from_thread()) } else { Ok(Self(h)) }
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        unsafe { _ = WinHttpCloseHandle(self.0) };
    }
}

fn get(host: &str, port: u16, path: &str) -> Result<Vec<u8>> {
    unsafe {
        let all = Handle::new(WinHttpOpen(w!("Clippie"), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, None, None, 0))?;
        WinHttpSetTimeouts(all.0, 10_000, 10_000, 10_000, 30_000)?;
        let connection = Handle::new(WinHttpConnect(all.0, &HSTRING::from(host), port, 0))?;
        let secure = if port == GITHUB.port { WINHTTP_FLAG_SECURE } else { Default::default() };
        let any = std::ptr::null();
        let r = Handle::new(WinHttpOpenRequest(connection.0, w!("GET"), &HSTRING::from(path), None, None, any, secure))?;
        WinHttpSendRequest(r.0, None, None, 0, 0, 0)?;
        WinHttpReceiveResponse(r.0, std::ptr::null_mut())?;
        let (mut status, mut size) = (0u32, 4);
        let what = WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER;
        WinHttpQueryHeaders(r.0, what, None, Some(&mut status as *mut _ as _), &mut size, std::ptr::null_mut())?;
        if status != 200 {
            return Err(Error::new(E_FAIL, format!("{host} answered {status}")));
        }
        let (mut out, mut part) = (vec![], vec![0u8; 64 * 1024]);
        loop {
            let mut n = 0;
            WinHttpReadData(r.0, part.as_mut_ptr() as _, part.len() as u32, &mut n)?;
            if n == 0 {
                return Ok(out);
            }
            out.extend(&part[..n as usize]);
            if out.len() > MOST {
                return Err(Error::new(E_FAIL, "the file is too big"));
            }
        }
    }
}

#[cfg(test)]
mod test {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    const FILE: &[u8] = b"MZ the new program";

    /// A little GitHub that answers like the real one, with a detour for the file.
    fn fake(answers: usize) -> Site {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for c in l.incoming().take(answers) {
                let (mut c, mut b) = (c.unwrap(), [0; 4096]);
                let n = c.read(&mut b).unwrap();
                let asked = String::from_utf8_lossy(&b[..n]).into_owned();
                let (head, body) = match asked.split(' ').nth(1).unwrap() {
                    "/repos/HugovanderGeest/clippie/releases/latest" => ("200 OK".into(), json().into_bytes()),
                    "/HugovanderGeest/clippie/releases/download/v9.10.0/clippie.exe" => {
                        (format!("302 Found\r\nLocation: http://127.0.0.1:{port}/file"), vec![])
                    }
                    "/file" => ("200 OK".into(), FILE.to_vec()),
                    _ => ("404 Not Found".into(), vec![]),
                };
                let head = format!("HTTP/1.1 {head}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                c.write_all(&[head.as_bytes(), &body].concat()).unwrap();
            }
        });
        Site { api: "127.0.0.1", files: "127.0.0.1", port }
    }

    fn json() -> String {
        let hash = sha256(FILE).unwrap();
        format!(
            r#"{{"tag_name":"v9.10.0","name":"Clippie 9.10.0","assets":[{{"name":"source.zip","digest":"sha256:00"}},
            {{"name":"clippie.exe","label":"","size":18,"digest":"sha256:{hash}"}}],"body":"\"tag_name\":\"v1.0\""}}"#
        )
    }

    #[test]
    fn ten_is_more_than_nine() {
        assert!(newer("1.10.0", "1.9.9") && newer("2.0", "1.9.9") && newer("1.4.1", "1.4"));
        assert!(!newer("1.4.0", "1.4.0") && !newer("1.3.0", "1.4.0") && !newer("nonsense", "1.4.0"));
    }

    #[test]
    fn finds_our_file_in_a_release() {
        assert_eq!(release(&json()), Some(Release { version: "9.10.0".into(), sha256: sha256(FILE).unwrap() }));
        // Pretty printed it is the same thing.
        assert_eq!(release(&json().replace(':', ": ").replace("sha256: ", "sha256:")), release(&json()));
        for wrong in ["", "{}", r#"{"message":"Not Found"}"#, r#"{"tag_name":"v2.0","assets":[]}"#] {
            assert_eq!(release(wrong), None, "{wrong}");
        }
        assert_eq!(release(&json().replace("v9.10.0", "../../evil")), None);
    }

    #[test]
    fn gets_the_new_version() {
        assert_eq!(sha256(b"abc").unwrap(), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        let site = fake(5);
        let r = newest(site).unwrap().unwrap();
        assert_eq!(download(site, &r).unwrap(), FILE);
        let other = Release { sha256: "00".into(), ..r };
        assert!(download(site, &other).unwrap_err().message().contains("promised"));
    }

    #[test]
    fn says_what_went_wrong() {
        let nothing = Release { version: "1.0".into(), sha256: String::new() };
        assert!(download(fake(1), &nothing).unwrap_err().message().contains("404"));
    }

    #[test]
    fn swaps_the_program() {
        let folder = std::env::temp_dir().join(format!("clippie-update-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let exe = folder.join("clippie.exe");
        std::fs::write(&exe, "old").unwrap();
        replace(&exe, FILE).unwrap();
        assert_eq!(std::fs::read(&exe).unwrap(), FILE);
        assert_eq!(std::fs::read(folder.join("clippie.old")).unwrap(), b"old");
        assert!(!folder.join("clippie.new").exists());
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
