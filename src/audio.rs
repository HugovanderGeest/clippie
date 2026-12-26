//! Record audio: everything the PC plays (on every output device at once) plus the microphone.
//!
//! For the PC audio we use "process loopback" and exclude ourselves. That is not tied to one
//! device, so Game, Chat, Music, System and Sample of a GoXLR are all in there.
use crate::clock::{MS, SEC};
use std::collections::VecDeque;
use std::mem::ManuallyDrop;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use windows::Win32::Devices::FunctionDiscovery::{PKEY_Device_EnumeratorName, PKEY_Device_FriendlyName};
use windows::Win32::Foundation::HANDLE;
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::StructuredStorage::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Threading::{AvSetMmThreadCharacteristicsW, CreateEventW, WaitForSingleObject};
use windows::Win32::System::Variant::VT_BLOB;
use windows::core::*;

pub const HZ: i64 = 48_000;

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

fn format(channels: u16) -> WAVEFORMATEX {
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

/// All audio of the PC, except that of our own process.
fn open_system() -> Result<Source> {
    unsafe {
        let mut par = AUDIOCLIENT_ACTIVATION_PARAMS {
            ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
            Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
                ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                    TargetProcessId: std::process::id(),
                    ProcessLoopbackMode: PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE,
                },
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
            return Err(Error::new(HRESULT(0x800705B4_u32 as _), "opening the audio took too long"));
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

pub struct Audio {
    pub system: Arc<Mutex<Track>>,
    pub mic: Arc<Mutex<Track>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Audio {
    pub fn start(seconds: i64, mic_choice: &str, log: impl Fn(String) + Send + 'static) -> Self {
        let system = Arc::new(Mutex::new(Track::new(2, seconds)));
        let mic = Arc::new(Mutex::new(Track::new(1, seconds)));
        let stop = Arc::new(AtomicBool::new(false));
        let (s, m, st, choice) = (system.clone(), mic.clone(), stop.clone(), mic_choice.to_lowercase());
        let thread = std::thread::Builder::new().name("audio".into()).spawn(move || run_loop(&s, &m, &st, &choice, log));
        Self { system, mic, stop, thread: thread.ok() }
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
fn run_loop(system: &Mutex<Track>, mic: &Mutex<Track>, stop: &AtomicBool, choice: &str, log: impl Fn(String)) {
    let (mut sys, mut mic_source, mut mic_id): (Option<Source>, Option<Source>, String) = (None, None, String::new());
    let mut checked: Option<Instant> = None;
    let mut task = 0;
    unsafe { _ = AvSetMmThreadCharacteristicsW(w!("Pro Audio"), &mut task) };
    while !stop.load(Ordering::Relaxed) {
        // Every 3 seconds: did something drop out, or did the microphone change?
        if checked.is_none_or(|t| t.elapsed() > Duration::from_secs(3)) {
            checked = Some(Instant::now());
            if sys.is_none() {
                match open_system() {
                    Ok(b) => {
                        log("pc audio: running (all output devices)".into());
                        sys = Some(b);
                    }
                    Err(e) => log(format!("could not open pc audio: {e}")),
                }
            }
            let d = pick_mic(choice);
            let new = d.as_ref().map(id).unwrap_or_default();
            if new != mic_id || (mic_source.is_none() && d.is_some()) {
                mic_source = None;
                mic_id = new;
                if let Some(d) = d {
                    match open_mic(&d) {
                        Ok(b) => {
                            log(format!("microphone: {}", name(&d)));
                            mic_source = Some(b);
                        }
                        Err(e) => log(format!("could not open microphone {}: {e}", name(&d))),
                    }
                }
            }
        }
        for (source, track, what) in [(&mut sys, system, "pc audio"), (&mut mic_source, mic, "microphone")] {
            if let Some(Err(e)) = source.as_ref().map(|b| b.drain(track)) {
                log(format!("{what} dropped out: {e}"));
                *source = None;
            }
        }
        match sys.as_ref().and_then(|b| b.signal.as_ref()) {
            Some(h) => unsafe { _ = WaitForSingleObject(**h, 200) },
            None => std::thread::sleep(Duration::from_millis(100)),
        }
    }
}
