//! Record audio: everything the PC plays (on every output device at once), or the game and Discord
//! each on their own, plus the microphone.
//!
//! For the PC audio we use "process loopback": all programs except ourselves, or just one. That is
//! not tied to one device, so Game, Chat, Music, System and Sample of a GoXLR are all in there.
use crate::clip::{self, AUDIO_BPS, Layer, MIX};
use crate::clock::{MS, SEC};
use std::collections::VecDeque;
use std::mem::ManuallyDrop;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use windows::Win32::Devices::FunctionDiscovery::{PKEY_Device_EnumeratorName, PKEY_Device_FriendlyName};
use windows::Win32::Foundation::{ERROR_TIMEOUT, HANDLE};
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::StructuredStorage::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Diagnostics::ToolHelp::*;
use windows::Win32::System::Threading::{AvSetMmThreadCharacteristicsW, CreateEventW, WaitForMultipleObjects};
use windows::Win32::System::Variant::VT_BLOB;
use windows::core::*;

pub const HZ: i64 = 48_000;

/// Which sound someone wants in their clips.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Sound {
    Everything,
    Game,
    GameAndDiscord,
    Discord,
    /// The game and the voices each in their own clip.
    TwoClips,
}

/// Something we record on a track of its own.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Part {
    Everything,
    Game,
    Discord,
    Microphone,
}

impl Part {
    /// The name on its slider in the clip window.
    pub fn name(self) -> &'static str {
        match self {
            Part::Everything => "PC",
            Part::Game => "Game",
            Part::Discord => "Discord",
            Part::Microphone => "Microphone",
        }
    }

    /// Bits per second for this part on its own. Voices need less than a game.
    fn bps(self) -> u32 {
        match self {
            Part::Everything | Part::Game => 128_000,
            Part::Discord | Part::Microphone => 96_000,
        }
    }
}

impl Sound {
    /// Every choice, with its name in `settings.txt`.
    pub const ALL: [(Sound, &str); 5] = [
        (Sound::Everything, "everything"),
        (Sound::Game, "game"),
        (Sound::GameAndDiscord, "game and discord"),
        (Sound::Discord, "discord"),
        (Sound::TwoClips, "two clips"),
    ];

    pub fn name(self) -> &'static str {
        Self::ALL.iter().find(|s| s.0 == self).map_or("", |s| s.1)
    }

    /// The clips you get: what comes after the name, and what you hear in it. The microphone belongs
    /// with the voices, so a clip of only the game is really only the game.
    pub fn clips(self) -> &'static [(&'static str, &'static [Part])] {
        match self {
            Sound::Everything => &[("", &[Part::Everything, Part::Microphone])],
            Sound::Game => &[("", &[Part::Game])],
            Sound::GameAndDiscord => &[("", &[Part::Game, Part::Discord, Part::Microphone])],
            Sound::Discord => &[("", &[Part::Discord, Part::Microphone])],
            Sound::TwoClips => &[(" game", &[Part::Game]), (" discord", &[Part::Discord, Part::Microphone])],
        }
    }

    /// Bits per second for all sound in one clip: everything together, plus each part on its own.
    pub fn bps(self) -> u32 {
        let own = |parts: &[Part]| if parts.len() > 1 { parts.iter().map(|p| p.bps()).sum() } else { 0 };
        AUDIO_BPS + self.clips().iter().map(|c| own(c.1)).max().unwrap_or(0)
    }
}

/// Ring buffer with audio where we know exactly at which moment each sample sounded.
pub struct Track {
    /// How many samples we had to fill with silence ourselves, to make loss visible.
    pub filled: u64,
    channels: usize,
    data: Vec<i16>,
    cap: u64,
    pos: u64,
    anchors: VecDeque<(u64, i64)>,
}

impl Track {
    pub fn new(channels: usize, seconds: i64) -> Self {
        let cap = (seconds * HZ) as u64;
        Self { filled: 0, channels, data: vec![0; cap as usize * channels], cap, pos: 0, anchors: VecDeque::new() }
    }

    fn put(&mut self, source: Option<&[i16]>, frames: u64) {
        // Only the part that fits in the ring counts; the rest would be overwritten right away.
        let skipped = frames.saturating_sub(self.cap);
        for f in skipped..frames {
            let target = ((self.pos + f) % self.cap) as usize * self.channels;
            let cell = &mut self.data[target..target + self.channels];
            match source {
                Some(b) => cell.copy_from_slice(&b[f as usize * self.channels..][..self.channels]),
                None => cell.fill(0),
            }
        }
        self.pos += frames;
    }

    /// `source` is None for silence.
    pub fn write(&mut self, time: i64, source: Option<&[i16]>, frames: u64) {
        match self.anchors.back().copied() {
            None => self.anchors.push_back((self.pos, time)),
            Some((p, t)) => {
                let expected = t + (self.pos - p) as i64 * SEC / HZ;
                let gap = time - expected;
                if gap > 50 * MS {
                    // Audio is missing (device gone, or nothing to report): fill up with silence.
                    let n = (gap * HZ / SEC) as u64;
                    self.put(None, n);
                    self.filled += n;
                    self.anchors.push_back((self.pos, time));
                } else if gap < -50 * MS || self.pos - p >= HZ as u64 {
                    self.anchors.push_back((self.pos, time));
                }
            }
        }
        while self.anchors.len() > 2 && self.anchors[1].0 + self.cap < self.pos {
            self.anchors.pop_front();
        }
        self.put(source, frames);
    }

    /// The audio between two moments; whatever is missing is silence.
    pub fn cut(&self, from: i64, to: i64) -> Vec<i16> {
        let n = ((to - from).max(0) * HZ / SEC) as usize;
        let mut out = vec![0i16; n * self.channels];
        let Some(&(p, t)) = self.anchors.iter().rev().find(|a| a.1 <= from).or(self.anchors.front()) else {
            return out;
        };
        let begin = p as i64 + (from - t) * HZ / SEC;
        let oldest = self.pos.saturating_sub(self.cap) as i64;
        for i in 0..n {
            let f = begin + i as i64;
            if f >= oldest && f < self.pos as i64 {
                let b = (f as u64 % self.cap) as usize * self.channels;
                out[i * self.channels..][..self.channels].copy_from_slice(&self.data[b..b + self.channels]);
            }
        }
        out
    }
}

pub(crate) fn format(channels: u16) -> WAVEFORMATEX {
    WAVEFORMATEX {
        wFormatTag: WAVE_FORMAT_PCM as u16,
        nChannels: channels,
        nSamplesPerSec: HZ as u32,
        nAvgBytesPerSec: HZ as u32 * channels as u32 * 2,
        nBlockAlign: channels * 2,
        wBitsPerSample: 16,
        cbSize: 0,
    }
}

/// A running recording of one source.
struct Source {
    client: IAudioClient,
    capture: IAudioCaptureClient,
    channels: usize,
    /// Signal from Windows that audio is ready (only for the PC audio).
    signal: Option<Owned<HANDLE>>,
}

impl Source {
    fn open(client: IAudioClient, channels: u16, flags: u32) -> Result<Self> {
        unsafe {
            client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, SEC, 0, &format(channels), None)?;
            let signal = if flags & AUDCLNT_STREAMFLAGS_EVENTCALLBACK != 0 {
                let h = Owned::new(CreateEventW(None, false, false, None)?);
                client.SetEventHandle(*h)?;
                Some(h)
            } else {
                None
            };
            let capture = client.GetService()?;
            client.Start()?;
            Ok(Self { client, capture, channels: channels as usize, signal })
        }
    }

    /// Fetch everything that is ready.
    fn drain(&self, track: &Mutex<Track>) -> Result<()> {
        unsafe {
            while self.capture.GetNextPacketSize()? > 0 {
                let (mut p, mut n, mut flags, mut qpc) = (std::ptr::null_mut(), 0u32, 0u32, 0u64);
                self.capture.GetBuffer(&mut p, &mut n, &mut flags, None, Some(&mut qpc))?;
                if n == 0 {
                    break;
                }
                let silent = flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0;
                let source = (!silent).then(|| std::slice::from_raw_parts(p as *const i16, n as usize * self.channels));
                track.lock().unwrap().write(qpc as i64, source, n as u64);
                self.capture.ReleaseBuffer(n)?;
            }
        }
        Ok(())
    }
}

impl Drop for Source {
    fn drop(&mut self) {
        unsafe { _ = self.client.Stop() };
    }
}

#[implement(IActivateAudioInterfaceCompletionHandler, IAgileObject)]
struct Done(mpsc::Sender<()>);
impl IActivateAudioInterfaceCompletionHandler_Impl for Done_Impl {
    fn ActivateCompleted(&self, _: Ref<IActivateAudioInterfaceAsyncOperation>) -> Result<()> {
        _ = self.0.send(());
        Ok(())
    }
}
impl IAgileObject_Impl for Done_Impl {}

/// The audio of one process and everything it started, or of all processes except that one.
fn open_process(pid: u32, mode: PROCESS_LOOPBACK_MODE) -> Result<Source> {
    unsafe {
        let mut par = AUDIOCLIENT_ACTIVATION_PARAMS {
            ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
            Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
                ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS { TargetProcessId: pid, ProcessLoopbackMode: mode },
            },
        };
        // ManuallyDrop: the blob lives on our stack and Windows must not free it.
        let mut pv = ManuallyDrop::new(PROPVARIANT::default());
        let inner = &mut *pv.Anonymous.Anonymous;
        inner.vt = VT_BLOB;
        inner.Anonymous.blob = BLOB { cbSize: size_of_val(&par) as u32, pBlobData: &mut par as *mut _ as *mut u8 };

        let (tx, rx) = mpsc::channel();
        let done: IActivateAudioInterfaceCompletionHandler = Done(tx).into();
        let op = ActivateAudioInterfaceAsync(VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK, &IAudioClient::IID, Some(&*pv), &done)?;
        if rx.recv_timeout(Duration::from_secs(5)).is_err() {
            return Err(Error::new(ERROR_TIMEOUT.to_hresult(), "opening the audio took too long"));
        }
        let (mut hr, mut obj) = (HRESULT(0), None);
        op.GetActivateResult(&mut hr, &mut obj)?;
        hr.ok()?;
        let client: IAudioClient = obj.ok_or_else(Error::empty)?.cast()?;
        Source::open(client, 2, AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_EVENTCALLBACK)
    }
}

pub fn property(d: &IMMDevice, key: &windows::Win32::Foundation::PROPERTYKEY) -> String {
    unsafe {
        d.OpenPropertyStore(STGM_READ)
            .and_then(|s| s.GetValue(key))
            .and_then(|v| BSTR::try_from(&v))
            .map(|b| String::from_utf16_lossy(&b))
            .unwrap_or_default()
    }
}

pub fn name(d: &IMMDevice) -> String {
    property(d, &PKEY_Device_FriendlyName)
}

fn id(d: &IMMDevice) -> String {
    unsafe {
        d.GetId().map_or(String::new(), |p| {
            let s = p.to_string().unwrap_or_default();
            CoTaskMemFree(Some(p.0 as _));
            s
        })
    }
}

pub fn devices() -> Result<IMMDeviceEnumerator> {
    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
}

/// The names of all microphones you can use right now.
pub fn microphones() -> Vec<String> {
    let all = devices().and_then(|d| unsafe { d.EnumAudioEndpoints(eCapture, DEVICE_STATE_ACTIVE) });
    let Ok(all) = all else { return vec![] };
    unsafe { (0..all.GetCount().unwrap_or(0)).filter_map(|i| all.Item(i).ok()).map(|d| name(&d)).collect() }
}

/// Pick the microphone: `choice` is "auto", "off" or part of the name.
fn pick_mic(choice: &str) -> Option<IMMDevice> {
    let list = devices().ok()?;
    unsafe {
        match choice {
            "off" => None,
            "auto" => {
                // A GoXLR goes first: that has the real microphone, even if Windows has something else
                // (such as the virtual microphone of a VR program) as its default.
                if let Some(d) = pick_mic("chat mic (tc-helicon goxlr") {
                    return Some(d);
                }
                let d = list.GetDefaultAudioEndpoint(eCapture, eCommunications).ok()?;
                // Opening a Bluetooth microphone puts the whole headset in call quality. Don't.
                (!property(&d, &PKEY_Device_EnumeratorName).starts_with("BTH")).then_some(d)
            }
            part => {
                let all = list.EnumAudioEndpoints(eCapture, DEVICE_STATE_ACTIVE).ok()?;
                let part = part.to_lowercase();
                (0..all.GetCount().ok()?).filter_map(|i| all.Item(i).ok()).find(|d| name(d).to_lowercase().contains(&part))
            }
        }
    }
}

fn open_mic(d: &IMMDevice) -> Result<Source> {
    let client: IAudioClient = unsafe { d.Activate(CLSCTX_ALL, None)? };
    Source::open(client, 1, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY)
}

/// The Discord app and its variants. In a browser we can't tell Discord from the other tabs.
const DISCORD: [&str; 5] = ["discord.exe", "discordptb.exe", "discordcanary.exe", "discorddevelopment.exe", "vesktop.exe"];

/// Discord runs as a handful of processes. This finds the one that started the others.
fn first_discord(all: impl Iterator<Item = (u32, u32, String)>) -> Option<u32> {
    let found: Vec<_> = all.filter(|p| DISCORD.contains(&p.2.to_lowercase().as_str())).collect();
    found.iter().find(|p| !found.iter().any(|q| q.0 == p.1)).map(|p| p.0)
}

pub fn discord() -> Option<u32> {
    unsafe {
        let list = Owned::new(CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0).ok()?);
        let mut e = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut more = Process32FirstW(*list, &mut e).is_ok();
        first_discord(std::iter::from_fn(|| {
            let p = more.then(|| {
                let n = e.szExeFile.iter().position(|c| *c == 0).unwrap_or(e.szExeFile.len());
                (e.th32ProcessID, e.th32ParentProcessID, String::from_utf16_lossy(&e.szExeFile[..n]))
            });
            more = more && Process32NextW(*list, &mut e).is_ok();
            p
        }))
    }
}

/// Where the sound of a part comes from right now.
enum Origin {
    AllExcept(u32),
    Process(u32),
    Device(IMMDevice),
}

impl Origin {
    fn find(part: Part, game: u32, mic: &str) -> Option<Self> {
        match part {
            Part::Everything => Some(Self::AllExcept(std::process::id())),
            Part::Game => Some(Self::Process(game)),
            Part::Discord => discord().map(Self::Process),
            Part::Microphone => pick_mic(mic).map(Self::Device),
        }
    }

    /// Different once the sound comes from somewhere else.
    fn id(&self) -> String {
        match self {
            Self::AllExcept(pid) | Self::Process(pid) => pid.to_string(),
            Self::Device(d) => id(d),
        }
    }

    fn describe(&self) -> String {
        match self {
            Self::AllExcept(_) => "running (all output devices)".into(),
            Self::Process(pid) => format!("running (process {pid})"),
            Self::Device(d) => name(d),
        }
    }

    fn open(&self) -> Result<Source> {
        match self {
            Self::AllExcept(pid) => open_process(*pid, PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE),
            Self::Process(pid) => open_process(*pid, PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE),
            Self::Device(d) => open_mic(d),
        }
    }
}

/// Is there nothing to hear? Not exactly zero: Windows adds a bit of noise of 1 to silence.
pub fn is_silent(sound: &[i16]) -> bool {
    sound.iter().all(|s| s.unsigned_abs() <= 16)
}

/// The last seconds of every part we record.
#[derive(Clone)]
pub struct Tracks(Vec<(Part, Arc<Mutex<Track>>)>);

impl Tracks {
    fn new(sound: Sound, mic: bool, seconds: i64) -> Self {
        let parts = sound.clips().iter().flat_map(|c| c.1).copied().filter(|p| mic || *p != Part::Microphone);
        let channels = |p| if p == Part::Microphone { 1 } else { 2 };
        Self(parts.map(|p| (p, Arc::new(Mutex::new(Track::new(channels(p), seconds))))).collect())
    }

    /// The sound of a clip between two moments: first these parts together, and if you can hear more
    /// than one of them also each on its own.
    pub fn layers(&self, parts: &[Part], from: i64, to: i64) -> Vec<Layer> {
        let cut = |t: &Mutex<Track>| {
            let t = t.lock().unwrap();
            (t.channels, t.cut(from, to))
        };
        let (names, cuts): (Vec<_>, Vec<_>) = self.0.iter().filter(|t| parts.contains(&t.0)).map(|t| (t.0, cut(&t.1))).unzip();
        let pcm = clip::mix(&cuts);
        let mut own: Vec<_> = names.into_iter().zip(cuts).filter(|(_, c)| !is_silent(&c.1)).collect();
        let name = if own.len() == 1 { own.remove(0).0.name() } else { MIX };
        let stereo = |(channels, s): (usize, Vec<i16>)| if channels == 2 { s } else { s.iter().flat_map(|v| [*v; 2]).collect() };
        let own = own.into_iter().map(|(p, c)| Layer { name: p.name().into(), bps: p.bps(), pcm: stereo(c) });
        [Layer { name: name.into(), bps: AUDIO_BPS, pcm }].into_iter().chain(own).collect()
    }
}

pub struct Audio {
    pub tracks: Tracks,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Audio {
    /// `game` is the process of the game, `mic` which microphone to use.
    pub fn start(sound: Sound, game: u32, seconds: i64, mic: &str, log: impl Fn(String) + Send + 'static) -> Self {
        let mic = mic.to_lowercase();
        let tracks = Tracks::new(sound, mic != "off", seconds);
        let stop = Arc::new(AtomicBool::new(false));
        let (t, s) = (tracks.clone(), stop.clone());
        let thread = std::thread::Builder::new().name("audio".into()).spawn(move || run_loop(t, &s, game, &mic, log));
        Self { tracks, stop, thread: thread.ok() }
    }
}

impl Drop for Audio {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(d) = self.thread.take() {
            _ = d.join();
        }
    }
}

/// The PC audio arrives through a buffer of only 30 ms, however large you ask for. Be late and
/// that audio is gone. So we wait for the signal, and this thread runs with priority.
fn run_loop(tracks: Tracks, stop: &AtomicBool, game: u32, mic: &str, log: impl Fn(String)) {
    struct Feed {
        part: Part,
        track: Arc<Mutex<Track>>,
        source: Option<Source>,
        origin: String,
    }
    let mut feeds: Vec<Feed> =
        tracks.0.into_iter().map(|(part, track)| Feed { part, track, source: None, origin: String::new() }).collect();
    let mut checked: Option<Instant> = None;
    let mut task = 0;
    unsafe { _ = AvSetMmThreadCharacteristicsW(w!("Pro Audio"), &mut task) };
    while !stop.load(Ordering::Relaxed) {
        // Every 3 seconds: did something drop out, did the microphone change, did Discord (re)start?
        if checked.is_none_or(|t| t.elapsed() > Duration::from_secs(3)) {
            checked = Some(Instant::now());
            for f in &mut feeds {
                let origin = Origin::find(f.part, game, mic);
                let new = origin.as_ref().map(Origin::id).unwrap_or_default();
                if new == f.origin && (f.source.is_some() || origin.is_none()) {
                    continue;
                }
                (f.source, f.origin) = (None, new);
                if let Some(o) = origin {
                    match o.open() {
                        Ok(s) => {
                            log(format!("sound of {:?}: {}", f.part, o.describe()));
                            f.source = Some(s);
                        }
                        Err(e) => log(format!("could not open sound of {:?}: {e}", f.part)),
                    }
                }
            }
        }
        for f in &mut feeds {
            if let Some(Err(e)) = f.source.as_ref().map(|s| s.drain(&f.track)) {
                log(format!("sound of {:?} dropped out: {e}", f.part));
                f.source = None;
            }
        }
        let signals: Vec<HANDLE> = feeds.iter().filter_map(|f| f.source.as_ref()?.signal.as_deref().copied()).collect();
        if signals.is_empty() {
            std::thread::sleep(Duration::from_millis(100));
        } else {
            unsafe { _ = WaitForMultipleObjects(&signals, false, 200) };
        }
    }
}

#[cfg(test)]
mod test {
    use super::*;
    #[test]
    fn finds_the_discord_that_started_the_others() {
        let p = |id, parent, name: &str| (id, parent, name.to_string());
        let all = [p(4, 0, "System"), p(30, 20, "Discord.exe"), p(20, 9, "Discord.exe"), p(31, 20, "Discord.exe")];
        assert_eq!(first_discord(all.into_iter()), Some(20));
        assert_eq!(first_discord([p(5, 4, "discord-notes.exe")].into_iter()), None);
    }
    #[test]
    fn every_choice_records_what_it_says() {
        assert_eq!((Sound::Game.bps(), Sound::Discord.bps(), Sound::GameAndDiscord.bps()), (160_000, 352_000, 480_000));
        let parts = |s, mic| Tracks::new(s, mic, 1).0.iter().map(|t| t.0).collect::<Vec<_>>();
        assert_eq!(parts(Sound::Everything, true), [Part::Everything, Part::Microphone]);
        assert_eq!(parts(Sound::Game, true), [Part::Game]);
        assert_eq!(parts(Sound::TwoClips, true), [Part::Game, Part::Discord, Part::Microphone]);
        assert_eq!(parts(Sound::Discord, false), [Part::Discord]);
        for (s, _) in Sound::ALL {
            let mut parts = parts(s, true);
            parts.dedup();
            assert_eq!(parts.len(), Tracks::new(s, true, 1).0.len(), "{s:?} records something twice");
        }
    }
    #[test]
    fn noise_from_windows_is_still_silence() {
        assert!(is_silent(&[0, 1, -1, 2]) && is_silent(&[]));
        assert!(!is_silent(&[0, 1, -200, 1]) && !is_silent(&[i16::MIN]));
    }
    #[test]
    fn a_mix_only_has_the_parts_you_ask_for() {
        let t = Tracks::new(Sound::TwoClips, true, 1);
        for (i, (part, track)) in t.0.iter().enumerate() {
            let v = 100 * 10i16.pow(i as u32);
            track.lock().unwrap().write(0, Some(&vec![v; if *part == Part::Microphone { 480 } else { 960 }]), 480);
        }
        let layers = |parts| -> Vec<(String, [i16; 2])> {
            t.layers(parts, 0, SEC / 100).into_iter().map(|l| (l.name, [l.pcm[0], l.pcm[1]])).collect()
        };
        assert_eq!(layers(&[Part::Game]), [("Game".into(), [100, 100])]);
        let both = [(MIX.into(), [11000, 11000]), ("Discord".into(), [1000, 1000]), ("Microphone".into(), [10000, 10000])];
        assert_eq!(layers(&[Part::Discord, Part::Microphone]), both);
    }
    #[test]
    fn a_part_you_cannot_hear_gets_no_slider() {
        let t = Tracks::new(Sound::GameAndDiscord, true, 1);
        assert_eq!(t.layers(&[Part::Game, Part::Discord], 0, SEC / 100).len(), 1);
        t.0[0].1.lock().unwrap().write(0, Some(&[500; 960]), 480);
        let l = t.layers(&[Part::Game, Part::Discord], 0, SEC / 100);
        assert_eq!((l.len(), l[0].name.as_str(), l[0].pcm[0]), (1, "Game", 500));
    }
}
