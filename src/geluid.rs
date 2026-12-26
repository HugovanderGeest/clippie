//! Geluid opnemen: alles wat de pc afspeelt (op elk uitvoerapparaat tegelijk) plus de microfoon.
//!
//! Voor het pc-geluid gebruiken we "process loopback" met uitsluiting van onszelf. Dat hangt niet
//! aan één apparaat, dus Game, Chat, Music, System en Sample van een GoXLR zitten er allemaal in.
use crate::tijd::{MS, SEC};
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

/// Ringbuffer met geluid waarvan we precies weten op welk moment elk sample klonk.
pub struct Spoor {
    /// Hoeveel samples we zelf met stilte moesten opvullen, om verlies te kunnen zien.
    pub gevuld: u64,
    kanalen: usize,
    data: Vec<i16>,
    cap: u64,
    pos: u64,
    ankers: VecDeque<(u64, i64)>,
}

impl Spoor {
    pub fn nieuw(kanalen: usize, seconden: i64) -> Self {
        let cap = (seconden * HZ) as u64;
        Self { gevuld: 0, kanalen, data: vec![0; cap as usize * kanalen], cap, pos: 0, ankers: VecDeque::new() }
    }

    fn zet(&mut self, bron: Option<&[i16]>, frames: u64) {
        // Alleen het deel dat in de ring past telt; de rest zou toch meteen overschreven worden.
        let overslaan = frames.saturating_sub(self.cap);
        for f in overslaan..frames {
            let doel = ((self.pos + f) % self.cap) as usize * self.kanalen;
            let vak = &mut self.data[doel..doel + self.kanalen];
            match bron {
                Some(b) => vak.copy_from_slice(&b[f as usize * self.kanalen..][..self.kanalen]),
                None => vak.fill(0),
            }
        }
        self.pos += frames;
    }

    /// `bron` is None bij stilte.
    pub fn schrijf(&mut self, tijd: i64, bron: Option<&[i16]>, frames: u64) {
        match self.ankers.back().copied() {
            None => self.ankers.push_back((self.pos, tijd)),
            Some((p, t)) => {
                let verwacht = t + (self.pos - p) as i64 * SEC / HZ;
                let gat = tijd - verwacht;
                if gat > 50 * MS {
                    // Er ontbreekt geluid (apparaat weg, of niets te melden): vul op met stilte.
                    let n = (gat * HZ / SEC) as u64;
                    self.zet(None, n);
                    self.gevuld += n;
                    self.ankers.push_back((self.pos, tijd));
                } else if gat < -50 * MS || self.pos - p >= HZ as u64 {
                    self.ankers.push_back((self.pos, tijd));
                }
            }
        }
        while self.ankers.len() > 2 && self.ankers[1].0 + self.cap < self.pos {
            self.ankers.pop_front();
        }
        self.zet(bron, frames);
    }

    /// Het geluid tussen twee tijdstippen; wat ontbreekt is stilte.
    pub fn knip(&self, van: i64, tot: i64) -> Vec<i16> {
        let n = ((tot - van).max(0) * HZ / SEC) as usize;
        let mut uit = vec![0i16; n * self.kanalen];
        let Some(&(p, t)) = self.ankers.iter().rev().find(|a| a.1 <= van).or(self.ankers.front()) else {
            return uit;
        };
        let begin = p as i64 + (van - t) * HZ / SEC;
        let oudste = self.pos.saturating_sub(self.cap) as i64;
        for i in 0..n {
            let f = begin + i as i64;
            if f >= oudste && f < self.pos as i64 {
                let b = (f as u64 % self.cap) as usize * self.kanalen;
                uit[i * self.kanalen..][..self.kanalen].copy_from_slice(&self.data[b..b + self.kanalen]);
            }
        }
        uit
    }
}

fn formaat(kanalen: u16) -> WAVEFORMATEX {
    WAVEFORMATEX {
        wFormatTag: WAVE_FORMAT_PCM as u16,
        nChannels: kanalen,
        nSamplesPerSec: HZ as u32,
        nAvgBytesPerSec: HZ as u32 * kanalen as u32 * 2,
        nBlockAlign: kanalen * 2,
        wBitsPerSample: 16,
        cbSize: 0,
    }
}

/// Een lopende opname van één bron.
struct Bron {
    client: IAudioClient,
    vang: IAudioCaptureClient,
    kanalen: usize,
    /// Seintje van Windows dat er geluid klaarstaat (alleen bij het pc-geluid).
    sein: Option<Owned<HANDLE>>,
}

impl Bron {
    fn open(client: IAudioClient, kanalen: u16, vlaggen: u32) -> Result<Self> {
        unsafe {
            client.Initialize(AUDCLNT_SHAREMODE_SHARED, vlaggen, SEC, 0, &formaat(kanalen), None)?;
            let sein = if vlaggen & AUDCLNT_STREAMFLAGS_EVENTCALLBACK != 0 {
                let h = Owned::new(CreateEventW(None, false, false, None)?);
                client.SetEventHandle(*h)?;
                Some(h)
            } else {
                None
            };
            let vang = client.GetService()?;
            client.Start()?;
            Ok(Self { client, vang, kanalen: kanalen as usize, sein })
        }
    }

    /// Haal alles op wat klaarstaat.
    fn leeg(&self, spoor: &Mutex<Spoor>) -> Result<()> {
        unsafe {
            while self.vang.GetNextPacketSize()? > 0 {
                let (mut p, mut n, mut vlag, mut qpc) = (std::ptr::null_mut(), 0u32, 0u32, 0u64);
                self.vang.GetBuffer(&mut p, &mut n, &mut vlag, None, Some(&mut qpc))?;
                if n == 0 {
                    break;
                }
                let stil = vlag & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0;
                let bron = (!stil).then(|| std::slice::from_raw_parts(p as *const i16, n as usize * self.kanalen));
                spoor.lock().unwrap().schrijf(qpc as i64, bron, n as u64);
                self.vang.ReleaseBuffer(n)?;
            }
        }
        Ok(())
    }
}

impl Drop for Bron {
    fn drop(&mut self) {
        unsafe { _ = self.client.Stop() };
    }
}

#[implement(IActivateAudioInterfaceCompletionHandler, IAgileObject)]
struct Klaar(mpsc::Sender<()>);
impl IActivateAudioInterfaceCompletionHandler_Impl for Klaar_Impl {
    fn ActivateCompleted(&self, _: Ref<IActivateAudioInterfaceAsyncOperation>) -> Result<()> {
        _ = self.0.send(());
        Ok(())
    }
}
impl IAgileObject_Impl for Klaar_Impl {}

/// Al het geluid van de pc, behalve dat van ons eigen proces.
fn open_systeem() -> Result<Bron> {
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
        // ManuallyDrop: de blob staat op onze stack en mag niet door Windows vrijgegeven worden.
        let mut pv = ManuallyDrop::new(PROPVARIANT::default());
        let binnen = &mut *pv.Anonymous.Anonymous;
        binnen.vt = VT_BLOB;
        binnen.Anonymous.blob = BLOB { cbSize: size_of_val(&par) as u32, pBlobData: &mut par as *mut _ as *mut u8 };

        let (tx, rx) = mpsc::channel();
        let klaar: IActivateAudioInterfaceCompletionHandler = Klaar(tx).into();
        let op = ActivateAudioInterfaceAsync(VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK, &IAudioClient::IID, Some(&*pv), &klaar)?;
        if rx.recv_timeout(Duration::from_secs(5)).is_err() {
            return Err(Error::new(HRESULT(0x800705B4_u32 as _), "geluid openen duurde te lang"));
        }
        let (mut hr, mut obj) = (HRESULT(0), None);
        op.GetActivateResult(&mut hr, &mut obj)?;
        hr.ok()?;
        let client: IAudioClient = obj.ok_or_else(Error::empty)?.cast()?;
        Bron::open(client, 2, AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_EVENTCALLBACK)
    }
}

pub fn eigenschap(d: &IMMDevice, sleutel: &windows::Win32::Foundation::PROPERTYKEY) -> String {
    unsafe {
        d.OpenPropertyStore(STGM_READ)
            .and_then(|s| s.GetValue(sleutel))
            .and_then(|v| BSTR::try_from(&v))
            .map(|b| String::from_utf16_lossy(&b))
            .unwrap_or_default()
    }
}

pub fn naam(d: &IMMDevice) -> String {
    eigenschap(d, &PKEY_Device_FriendlyName)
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

pub fn apparaten() -> Result<IMMDeviceEnumerator> {
    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
}

/// Kies de microfoon: `keuze` is "auto", "uit" of een stuk van de naam.
fn kies_mic(keuze: &str) -> Option<IMMDevice> {
    let lijst = apparaten().ok()?;
    unsafe {
        match keuze {
            "uit" => None,
            "auto" => {
                // Een GoXLR gaat voor: daar zit de echte microfoon op, ook als Windows iets anders
                // (zoals een virtuele microfoon van een VR-programma) als standaard heeft staan.
                if let Some(d) = kies_mic("chat mic (tc-helicon goxlr") {
                    return Some(d);
                }
                let d = lijst.GetDefaultAudioEndpoint(eCapture, eCommunications).ok()?;
                // Een Bluetooth-microfoon openen zet de hele koptelefoon in belkwaliteit. Niet doen.
                (!eigenschap(&d, &PKEY_Device_EnumeratorName).starts_with("BTH")).then_some(d)
            }
            stuk => {
                let alle = lijst.EnumAudioEndpoints(eCapture, DEVICE_STATE_ACTIVE).ok()?;
                let stuk = stuk.to_lowercase();
                (0..alle.GetCount().ok()?).filter_map(|i| alle.Item(i).ok()).find(|d| naam(d).to_lowercase().contains(&stuk))
            }
        }
    }
}

fn open_mic(d: &IMMDevice) -> Result<Bron> {
    let client: IAudioClient = unsafe { d.Activate(CLSCTX_ALL, None)? };
    Bron::open(client, 1, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY)
}

pub struct Geluid {
    pub systeem: Arc<Mutex<Spoor>>,
    pub mic: Arc<Mutex<Spoor>>,
    stop: Arc<AtomicBool>,
    draad: Option<JoinHandle<()>>,
}

impl Geluid {
    pub fn start(seconden: i64, mic_keuze: &str, log: impl Fn(String) + Send + 'static) -> Self {
        let systeem = Arc::new(Mutex::new(Spoor::nieuw(2, seconden)));
        let mic = Arc::new(Mutex::new(Spoor::nieuw(1, seconden)));
        let stop = Arc::new(AtomicBool::new(false));
        let (s, m, st, keuze) = (systeem.clone(), mic.clone(), stop.clone(), mic_keuze.to_lowercase());
        let draad = std::thread::Builder::new().name("geluid".into()).spawn(move || lus(&s, &m, &st, &keuze, log));
        Self { systeem, mic, stop, draad: draad.ok() }
    }
}

impl Drop for Geluid {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(d) = self.draad.take() {
            _ = d.join();
        }
    }
}

/// Het pc-geluid komt via een buffertje van maar 30 ms, hoe groot je hem ook aanvraagt. Wie te laat
/// is, is dat geluid kwijt. Daarom wachten we op het seintje en draait deze draad met voorrang.
fn lus(systeem: &Mutex<Spoor>, mic: &Mutex<Spoor>, stop: &AtomicBool, keuze: &str, log: impl Fn(String)) {
    let (mut sys, mut mik, mut mik_id): (Option<Bron>, Option<Bron>, String) = (None, None, String::new());
    let mut controle: Option<Instant> = None;
    let mut taak = 0;
    unsafe { _ = AvSetMmThreadCharacteristicsW(w!("Pro Audio"), &mut taak) };
    while !stop.load(Ordering::Relaxed) {
        // Elke 3 seconden: is er iets weggevallen of van microfoon gewisseld?
        if controle.is_none_or(|t| t.elapsed() > Duration::from_secs(3)) {
            controle = Some(Instant::now());
            if sys.is_none() {
                match open_systeem() {
                    Ok(b) => {
                        log("pc-geluid: loopt (alle uitvoerapparaten)".into());
                        sys = Some(b);
                    }
                    Err(e) => log(format!("pc-geluid openen mislukt: {e}")),
                }
            }
            let d = kies_mic(keuze);
            let nieuw = d.as_ref().map(id).unwrap_or_default();
            if nieuw != mik_id || (mik.is_none() && d.is_some()) {
                mik = None;
                mik_id = nieuw;
                if let Some(d) = d {
                    match open_mic(&d) {
                        Ok(b) => {
                            log(format!("microfoon: {}", naam(&d)));
                            mik = Some(b);
                        }
                        Err(e) => log(format!("microfoon {} openen mislukt: {e}", naam(&d))),
                    }
                }
            }
        }
        for (bron, spoor, wat) in [(&mut sys, systeem, "pc-geluid"), (&mut mik, mic, "microfoon")] {
            if let Some(Err(e)) = bron.as_ref().map(|b| b.leeg(spoor)) {
                log(format!("{wat} viel weg: {e}"));
                *bron = None;
            }
        }
        match sys.as_ref().and_then(|b| b.sein.as_ref()) {
            Some(h) => unsafe { _ = WaitForSingleObject(**h, 200) },
            None => std::thread::sleep(Duration::from_millis(100)),
        }
    }
}
