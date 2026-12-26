//! Beeld opnemen: Windows Graphics Capture -> verkleinen op de videokaart -> hardware-encoder -> RAM.
//!
//! Er gaat geen beeld door de processor en er wordt niets in het spel geladen, dus ook een
//! anticheat heeft hier geen last van.
use crate::hdr;
use crate::tijd::{MS, SEC, nu};
use std::collections::VecDeque;
use std::ffi::c_void;
use std::mem::ManuallyDrop;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;
use windows::Foundation::TypedEventHandler;
use windows::Graphics::Capture::*;
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Graphics::SizeInt32;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::Threading::*;
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::System::WinRT::Direct3D11::*;
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, IsIconic};
use windows::core::*;

pub const FPS: u32 = 60;
const SLOT: i64 = SEC / FPS as i64;

/// Eén gecomprimeerd beeldje.
pub struct Pakket {
    pub tijd: i64,
    pub sleutel: bool,
    pub data: Vec<u8>,
}

/// De laatste seconden gecomprimeerd beeld, in RAM.
#[derive(Default)]
pub struct Band {
    q: VecDeque<Arc<Pakket>>,
    pub breed: u32,
    pub hoog: u32,
    pub bitrate: u32,
    /// SPS en PPS: zonder dit weet een speler niet hoe hij het beeld moet lezen.
    pub kop: Vec<u8>,
}

/// Een momentopname van de band, klaar om weg te schrijven.
pub struct Greep {
    pub pakketten: Vec<Arc<Pakket>>,
    pub breed: u32,
    pub hoog: u32,
    pub bitrate: u32,
    pub kop: Vec<u8>,
}

impl Band {
    fn opnieuw(&mut self, breed: u32, hoog: u32, bitrate: u32) {
        *self = Self { breed, hoog, bitrate, ..Default::default() };
    }

    fn erbij(&mut self, p: Pakket, lengte: i64) {
        if p.sleutel {
            if self.kop.is_empty() {
                self.kop = parameter_sets(&p.data);
            }
            // Gooi een heel blok weg zodra het blok erna ook al oud genoeg is om mee te beginnen.
            while let Some(i) = self.q.iter().skip(1).position(|x| x.sleutel).map(|i| i + 1) {
                if self.q[i].tijd > p.tijd - lengte {
                    break;
                }
                self.q.drain(..i);
            }
        }
        if p.sleutel || !self.q.is_empty() {
            self.q.push_back(Arc::new(p));
        }
    }

    /// Alles vanaf `van`, maar nooit meer dan `max_bytes`: dan begint de clip iets later.
    pub fn grijp(&self, van: i64, max_bytes: usize) -> Greep {
        let mut begin = self.q.iter().rposition(|p| p.sleutel && p.tijd <= van).unwrap_or(0);
        let mut som: usize = self.q.iter().skip(begin).map(|p| p.data.len()).sum();
        while som > max_bytes
            && let Some(n) = self.q.iter().skip(begin + 1).position(|p| p.sleutel)
        {
            som -= self.q.iter().skip(begin).take(n + 1).map(|p| p.data.len()).sum::<usize>();
            begin += n + 1;
        }
        Greep {
            pakketten: self.q.iter().skip(begin).cloned().collect(),
            breed: self.breed,
            hoog: self.hoog,
            bitrate: self.bitrate,
            kop: self.kop.clone(),
        }
    }

    pub fn bytes(&self) -> usize {
        self.q.iter().map(|p| p.data.len()).sum()
    }
    pub fn aantal(&self) -> usize {
        self.q.len()
    }
}

/// Haal SPS (7) en PPS (8) uit een H.264-sleutelbeeld.
pub(crate) fn parameter_sets(d: &[u8]) -> Vec<u8> {
    let starts: Vec<usize> = (0..d.len().saturating_sub(3)).filter(|&i| d[i..i + 3] == [0, 0, 1]).collect();
    let mut uit = vec![];
    for (n, &s) in starts.iter().enumerate() {
        let mut eind = starts.get(n + 1).copied().unwrap_or(d.len());
        if matches!(d[s + 3] & 31, 7 | 8) {
            while eind > s + 4 && d[eind - 1] == 0 {
                eind -= 1;
            }
            uit.extend([0, 0, 0, 1]);
            uit.extend(&d[s + 3..eind]);
        }
    }
    uit
}

/// Hooguit zoveel beeldlijnen, in de verhouding van het spel (3440x1440 wordt dus 1720x720).
fn doelmaat(b: i32, h: i32, lijnen: u32) -> (u32, u32) {
    let (b, h) = (b.max(2) as u32, h.max(2) as u32);
    let hoog = h.min(lijnen) & !1;
    (((b * hoog + h / 2) / h).min(3840) & !1, hoog)
}

/// Welk deel van een textuur je mag lezen. Vlak na een wissel tussen venster en volledig scherm geeft
/// Windows soms nog een beeld in de oude, kleinere maat. Lees je daar te ver, dan stopt de opname.
fn zichtbaar(inhoud: SizeInt32, textuur: (u32, u32)) -> (i32, i32) {
    (inhoud.Width.min(textuur.0 as i32), inhoud.Height.min(textuur.1 as i32))
}

fn u32x2(a: u32, b: u32) -> u64 {
    (a as u64) << 32 | b as u64
}

pub(crate) struct Codec {
    pub mft: IMFTransform,
    gebeurtenis: IMFMediaEventGenerator,
    pub bakjes: IMFVideoSampleAllocatorEx,
    maat: (u32, u32),
    bitrate: u32,
    /// Hoeveel beeldjes de encoder nu wil hebben.
    pub tegoed: u32,
    pub leeg: bool,
    leverbakjes: bool,
}

impl Codec {
    pub fn nieuw(manager: &IMFDXGIDeviceManager, luid: LUID, maat: (u32, u32), bitrate: u32) -> Result<Self> {
        unsafe {
            // Zoek de encoder die op dezelfde videokaart zit als het beeld.
            let mut a = None;
            MFCreateAttributes(&mut a, 1)?;
            let a = a.unwrap();
            a.SetBlob(&MFT_ENUM_ADAPTER_LUID, std::slice::from_raw_parts(&luid as *const _ as *const u8, 8))?;
            let info = |g| MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: g };
            let (mut lijst, mut n) = (std::ptr::null_mut(), 0);
            MFTEnum2(
                MFT_CATEGORY_VIDEO_ENCODER,
                MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER,
                Some(&info(MFVideoFormat_NV12)),
                Some(&info(MFVideoFormat_H264)),
                &a,
                &mut lijst,
                &mut n,
            )?;
            let mut gevonden: Vec<IMFActivate> = vec![];
            for i in 0..n as usize {
                gevonden.extend((*lijst.add(i)).take());
            }
            CoTaskMemFree(Some(lijst as *const c_void));
            let eerste = gevonden.first().ok_or_else(|| Error::new(E_FAIL, "geen hardware-encoder op deze videokaart"))?;
            let mft: IMFTransform = eerste.ActivateObject()?;
            mft.GetAttributes()?.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1)?;
            mft.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, manager.as_raw() as usize)?;

            if let Ok(c) = mft.cast::<ICodecAPI>() {
                // Niet elke encoder kent elke instelling; wat hij niet kent slaan we over.
                _ = c.SetValue(&CODECAPI_AVEncCommonRateControlMode, &VARIANT::from(eAVEncCommonRateControlMode_CBR.0 as u32));
                _ = c.SetValue(&CODECAPI_AVEncCommonMeanBitRate, &VARIANT::from(bitrate));
                _ = c.SetValue(&CODECAPI_AVEncCommonMaxBitRate, &VARIANT::from(bitrate));
                _ = c.SetValue(&CODECAPI_AVEncMPVGOPSize, &VARIANT::from(FPS));
                _ = c.SetValue(&CODECAPI_AVEncMPVDefaultBPictureCount, &VARIANT::from(0u32));
                _ = c.SetValue(&CODECAPI_AVLowLatencyMode, &VARIANT::from(true));
            }
            let soort = |g: &GUID| -> Result<IMFMediaType> {
                let t = MFCreateMediaType()?;
                t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
                t.SetGUID(&MF_MT_SUBTYPE, g)?;
                beeldkenmerken(&t, maat, bitrate)?;
                Ok(t)
            };
            let uit = soort(&MFVideoFormat_H264)?;
            uit.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_High.0 as u32)?;
            mft.SetOutputType(0, &uit, 0)?;
            let inn = soort(&MFVideoFormat_NV12)?;
            mft.SetInputType(0, &inn, 0)?;

            // Herbruikbare texturen; de encoder geeft ze vanzelf terug.
            let mut p = std::ptr::null_mut();
            MFCreateVideoSampleAllocatorEx(&IMFVideoSampleAllocatorEx::IID, &mut p)?;
            let bakjes = IMFVideoSampleAllocatorEx::from_raw(p);
            bakjes.SetDirectXManager(manager)?;
            let mut a = None;
            MFCreateAttributes(&mut a, 1)?;
            let a = a.unwrap();
            a.SetUINT32(&MF_SA_D3D11_BINDFLAGS, D3D11_BIND_RENDER_TARGET.0 as u32 | D3D11_BIND_VIDEO_ENCODER.0 as u32)?;
            if bakjes.InitializeSampleAllocatorEx(4, 10, &a, &inn).is_err() {
                a.SetUINT32(&MF_SA_D3D11_BINDFLAGS, D3D11_BIND_RENDER_TARGET.0 as u32)?;
                bakjes.InitializeSampleAllocatorEx(4, 10, &a, &inn)?;
            }

            let vlag = mft.GetOutputStreamInfo(0)?.dwFlags;
            let leverbakjes = vlag & MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32 != 0;
            mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
            Ok(Self { gebeurtenis: mft.cast()?, mft, bakjes, maat, bitrate, tegoed: 0, leeg: false, leverbakjes })
        }
    }

    /// Verwerk wat de encoder te melden heeft.
    pub fn pomp(&mut self, uit: &mut dyn FnMut(Pakket)) -> Result<()> {
        loop {
            let g = match unsafe { self.gebeurtenis.GetEvent(MF_EVENT_FLAG_NO_WAIT) } {
                Ok(g) => g,
                Err(e) if e.code() == MF_E_NO_EVENTS_AVAILABLE => return Ok(()),
                Err(e) => return Err(e),
            };
            unsafe { g.GetStatus()?.ok()? };
            #[allow(non_upper_case_globals)] // zo heten ze bij Windows
            match MF_EVENT_TYPE(unsafe { g.GetType()? } as _) {
                METransformNeedInput => self.tegoed += 1,
                METransformHaveOutput => {
                    if let Some(p) = self.haal()? {
                        uit(p);
                    }
                }
                METransformDrainComplete => self.leeg = true,
                _ => {}
            }
        }
    }

    fn haal(&mut self) -> Result<Option<Pakket>> {
        unsafe {
            let mut uit = [MFT_OUTPUT_DATA_BUFFER::default()];
            if !self.leverbakjes {
                let s = MFCreateSample()?;
                s.AddBuffer(&MFCreateMemoryBuffer(self.mft.GetOutputStreamInfo(0)?.cbSize.max(1 << 20))?)?;
                uit[0].pSample = ManuallyDrop::new(Some(s));
            }
            let mut status = 0;
            let r = self.mft.ProcessOutput(0, &mut uit, &mut status);
            let s = ManuallyDrop::take(&mut uit[0].pSample);
            drop(ManuallyDrop::take(&mut uit[0].pEvents));
            match r {
                Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                    self.mft.SetOutputType(0, &self.mft.GetOutputAvailableType(0, 0)?, 0)?;
                    return Ok(None);
                }
                Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(None),
                r => r?,
            }
            let Some(s) = s else { return Ok(None) };
            let b = s.ConvertToContiguousBuffer()?;
            let (mut p, mut n) = (std::ptr::null_mut(), 0);
            b.Lock(&mut p, None, Some(&mut n))?;
            let data = std::slice::from_raw_parts(p, n as usize).to_vec();
            b.Unlock()?;
            Ok(Some(Pakket {
                tijd: s.GetSampleTime()?,
                sleutel: s.GetUINT32(&MFSampleExtension_CleanPoint).unwrap_or(0) != 0,
                data,
            }))
        }
    }
}

/// Maat, snelheid en kleur (gewone SDR-kleuren, BT.709) op een mediatype zetten.
pub fn beeldkenmerken(t: &IMFMediaType, maat: (u32, u32), bitrate: u32) -> Result<()> {
    unsafe {
        t.SetUINT64(&MF_MT_FRAME_SIZE, u32x2(maat.0, maat.1))?;
        t.SetUINT64(&MF_MT_FRAME_RATE, u32x2(FPS, 1))?;
        t.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, u32x2(1, 1))?;
        t.SetUINT32(&MF_MT_AVG_BITRATE, bitrate)?;
        t.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        t.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0 as u32)?;
        t.SetUINT32(&MF_MT_VIDEO_PRIMARIES, MFVideoPrimaries_BT709.0 as u32)?;
        t.SetUINT32(&MF_MT_TRANSFER_FUNCTION, MFVideoTransFunc_709.0 as u32)?;
        t.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0 as u32)
    }
}

/// Verkleint en zet kleuren om, in één stap op de videokaart.
pub(crate) struct Schaler {
    dev: ID3D11VideoDevice,
    ctx: ID3D11VideoContext1,
    keuze: ID3D11VideoProcessorEnumerator,
    vp: ID3D11VideoProcessor,
    bron: (i32, i32),
    doel: (u32, u32),
}

impl Schaler {
    pub fn nieuw(d3d: &ID3D11Device, bron: (i32, i32), doel: (u32, u32), kleur: DXGI_COLOR_SPACE_TYPE) -> Result<Self> {
        unsafe {
            let dev: ID3D11VideoDevice = d3d.cast()?;
            let ctx: ID3D11VideoContext1 = d3d.GetImmediateContext()?.cast()?;
            let tempo = DXGI_RATIONAL { Numerator: FPS, Denominator: 1 };
            let keuze = dev.CreateVideoProcessorEnumerator(&D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
                InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
                InputFrameRate: tempo,
                InputWidth: bron.0 as u32,
                InputHeight: bron.1 as u32,
                OutputFrameRate: tempo,
                OutputWidth: doel.0,
                OutputHeight: doel.1,
                Usage: D3D11_VIDEO_USAGE_PLAYBACK_NORMAL,
            })?;
            let vp = dev.CreateVideoProcessor(&keuze, 0)?;
            // Geen "verbeteringen" van de driver: gewoon het beeld zoals het is.
            ctx.VideoProcessorSetStreamAutoProcessingMode(&vp, 0, false);
            ctx.VideoProcessorSetStreamFrameFormat(&vp, 0, D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE);
            ctx.VideoProcessorSetStreamColorSpace1(&vp, 0, kleur);
            ctx.VideoProcessorSetOutputColorSpace1(&vp, DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709);
            let zwart = D3D11_VIDEO_COLOR {
                Anonymous: D3D11_VIDEO_COLOR_0 { RGBA: D3D11_VIDEO_COLOR_RGBA { R: 0.0, G: 0.0, B: 0.0, A: 1.0 } },
            };
            ctx.VideoProcessorSetOutputBackgroundColor(&vp, false, &zwart);
            ctx.VideoProcessorSetStreamSourceRect(&vp, 0, true, Some(&RECT { left: 0, top: 0, right: bron.0, bottom: bron.1 }));
            // Past de verhouding even niet (tijdens een resolutiewissel), dan met zwarte randen.
            let s = (doel.0 as f64 / bron.0 as f64).min(doel.1 as f64 / bron.1 as f64);
            let vul = |b: i32, d: u32| {
                let v = (b as f64 * s).round() as i32;
                if (v - d as i32).abs() <= 2 { (0, d as i32) } else { ((d as i32 - v) / 2, (d as i32 + v) / 2) }
            };
            let ((l, r), (t, b)) = (vul(bron.0, doel.0), vul(bron.1, doel.1));
            ctx.VideoProcessorSetStreamDestRect(&vp, 0, true, Some(&RECT { left: l, top: t, right: r, bottom: b }));
            Ok(Self { dev, ctx, keuze, vp, bron, doel })
        }
    }

    /// Neem voortaan alleen dit stuk van het beeld (voor inzoomen).
    pub fn uitsnede(&self, r: RECT) {
        unsafe { self.ctx.VideoProcessorSetStreamSourceRect(&self.vp, 0, true, Some(&r)) };
    }

    pub fn zet_om(&self, van: (&ID3D11Texture2D, u32), naar: &ID3D11Texture2D, laag: u32) -> Result<()> {
        unsafe {
            let (mut inn, mut uit) = (None, None);
            let mut d =
                D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC { ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D, ..Default::default() };
            d.Anonymous.Texture2D.ArraySlice = van.1;
            self.dev.CreateVideoProcessorInputView(van.0, &self.keuze, &d, Some(&mut inn))?;
            let mut d = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC::default();
            let mut t = D3D11_TEXTURE2D_DESC::default();
            naar.GetDesc(&mut t);
            if t.ArraySize > 1 {
                d.ViewDimension = D3D11_VPOV_DIMENSION_TEXTURE2DARRAY;
                d.Anonymous.Texture2DArray = D3D11_TEX2D_ARRAY_VPOV { MipSlice: 0, FirstArraySlice: laag, ArraySize: 1 };
            } else {
                d.ViewDimension = D3D11_VPOV_DIMENSION_TEXTURE2D;
            }
            self.dev.CreateVideoProcessorOutputView(naar, &self.keuze, &d, Some(&mut uit))?;
            let mut stroom =
                D3D11_VIDEO_PROCESSOR_STREAM { Enable: true.into(), pInputSurface: ManuallyDrop::new(inn), ..Default::default() };
            let r = self.ctx.VideoProcessorBlt(&self.vp, uit.as_ref(), 0, std::slice::from_ref(&stroom));
            ManuallyDrop::drop(&mut stroom.pInputSurface);
            r
        }
    }
}

/// Kiest uit alles wat het spel tekent 60 beelden per seconde, zo gelijkmatig mogelijk.
///
/// Kijkt één beeld vooruit: pas als er een beeld op of na het ideale moment binnenkomt, weten we of
/// dat of het vorige er het dichtst bij ligt. Getest op echte aanlevertijden van 60 tot 240 per seconde.
struct Ritme<T> {
    volgende: i64,
    vast: Option<(T, i64)>,
}

impl<T> Ritme<T> {
    fn gekozen(&mut self, t: i64) {
        // Schuif rustig mee met het spel, zodat een spel op 60 geen enkel beeld verliest.
        let ernaast = (t - self.volgende).clamp(-SLOT / 2, SLOT / 2);
        self.volgende = (self.volgende + SLOT + ernaast / 20).max(t + SLOT / 2);
    }

    /// Bied een nieuw beeld aan; terug komt wat er nu opgenomen moet worden (meestal niets of één).
    fn bied(&mut self, beeld: T, t: i64) -> [Option<(T, i64)>; 2] {
        if t < self.volgende {
            self.vast = Some((beeld, t));
            return [None, None];
        }
        match self.vast.take() {
            Some((vorig, tv)) if self.volgende - tv <= t - self.volgende => {
                self.gekozen(tv);
                if t >= self.volgende {
                    self.gekozen(t);
                    return [Some((vorig, tv)), Some((beeld, t))];
                }
                self.vast = Some((beeld, t));
                [Some((vorig, tv)), None]
            }
            _ => {
                self.gekozen(t);
                [Some((beeld, t)), None]
            }
        }
    }
}

/// De verbinding met het venster (of, als noodgreep, het hele scherm).
struct Vangst {
    pool: Direct3D11CaptureFramePool,
    sessie: GraphicsCaptureSession,
    maat: SizeInt32,
}

/// Het venster van het spel, of als noodgreep het hele scherm.
fn item(hwnd: HWND, scherm: bool, mon: HMONITOR) -> Result<GraphicsCaptureItem> {
    let interop = factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
    unsafe { if scherm { interop.CreateForMonitor(mon) } else { interop.CreateForWindow(hwnd) } }
}

/// Eentje die we vasthouden, eentje die we verwerken en eentje die Windows vult.
const BUFFERS: i32 = 3;

impl Vangst {
    fn nieuw(dev: &IDirect3DDevice, item: &GraphicsCaptureItem, sein: HANDLE, soort: DirectXPixelFormat) -> Result<Self> {
        let sein = sein.0 as isize; // een HANDLE mag niet naar een andere draad, het getal wel
        let maat = item.Size()?;
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(dev, soort, BUFFERS, maat)?;
        pool.FrameArrived(&TypedEventHandler::new(move |_, _| unsafe { SetEvent(HANDLE(sein as *mut c_void)) }))?;
        let sessie = pool.CreateCaptureSession(item)?;
        // Geen gele rand om het spel, en niet onnodig vaak een beeld (max 250 per sec; met 8 ms
        // miste een spel op 60 beelden er een paar per seconde).
        _ = sessie.SetIsBorderRequired(false);
        _ = sessie.SetMinUpdateInterval(windows_time::TimeSpan { duration: 4 * MS });
        sessie.StartCapture()?;
        Ok(Self { pool, sessie, maat })
    }
}

impl Drop for Vangst {
    fn drop(&mut self) {
        _ = self.sessie.Close();
        _ = self.pool.Close();
    }
}

/// Wat er opgenomen moet worden.
#[derive(Clone, Copy)]
pub struct Wens {
    pub lengte: i64,
    pub lijnen: u32,
    /// Ruimte per seconde voor het beeld, zodat de hele clip binnen de limiet blijft.
    pub bitrate: u32,
    /// Sla het venster over en neem meteen het scherm op.
    pub via_scherm: bool,
}

pub struct Opname {
    pub band: Arc<Mutex<Band>>,
    stop: Arc<AtomicBool>,
    draad: Option<JoinHandle<Result<()>>>,
}

impl Opname {
    pub fn start(hwnd: HWND, wens: Wens, log: impl Fn(String) + Send + 'static) -> Self {
        let band = Arc::new(Mutex::new(Band::default()));
        let stop = Arc::new(AtomicBool::new(false));
        let (b, s, h) = (band.clone(), stop.clone(), hwnd.0 as isize);
        let draad =
            std::thread::Builder::new().name("beeld".into()).spawn(move || lus(HWND(h as *mut c_void), &b, &s, wens, log));
        Self { band, stop, draad: draad.ok() }
    }

    /// Is de opname vanzelf gestopt? Dan met welke fout.
    pub fn klaar(&mut self) -> Option<Result<()>> {
        if self.draad.as_ref().is_none_or(|d| d.is_finished()) {
            return Some(self.draad.take().map_or(Ok(()), |d| d.join().unwrap_or_else(|_| Err(Error::empty()))));
        }
        None
    }
}

impl Drop for Opname {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(d) = self.draad.take() {
            _ = d.join();
        }
    }
}

/// Een verbinding met de videokaart die Media Foundation ook mag gebruiken.
pub(crate) fn videokaart(kaart: &IDXGIAdapter1) -> Result<(ID3D11Device, IMFDXGIDeviceManager)> {
    unsafe {
        let mut d3d = None;
        D3D11CreateDevice(
            kaart,
            D3D_DRIVER_TYPE_UNKNOWN,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut d3d),
            None,
            None,
        )?;
        let d3d = d3d.unwrap();
        _ = d3d.cast::<ID3D11Multithread>()?.SetMultithreadProtected(true);
        let (mut token, mut manager) = (0, None);
        MFCreateDXGIDeviceManager(&mut token, &mut manager)?;
        let manager = manager.unwrap();
        manager.ResetDevice(&d3d, token)?;
        Ok((d3d, manager))
    }
}

/// De videokaart waar het scherm van dit venster aan hangt.
pub(crate) fn kaart_bij(mon: HMONITOR) -> Result<IDXGIAdapter1> {
    unsafe {
        let f: IDXGIFactory1 = CreateDXGIFactory1()?;
        let mut i = 0;
        while let Ok(a) = f.EnumAdapters1(i) {
            let mut j = 0;
            while let Ok(o) = a.EnumOutputs(j) {
                if o.GetDesc()?.Monitor == mon {
                    return Ok(a);
                }
                j += 1;
            }
            i += 1;
        }
        f.EnumAdapters1(0)
    }
}

/// Neem op tot `stop`. Draait op een eigen draad.
fn lus(hwnd: HWND, band: &Mutex<Band>, stop: &AtomicBool, wens: Wens, log: impl Fn(String)) -> Result<()> {
    unsafe { _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL) };
    let mut o = Opnamelus::nieuw(hwnd, band, wens, &log)?;
    while !stop.load(Ordering::Relaxed) {
        if let Err(e) = o.ronde() {
            o.herstel(e)?;
        }
    }
    Ok(())
}

/// Zo vaak achter elkaar mag het misgaan voordat we het opgeven en helemaal opnieuw beginnen.
const MAX_MIS: u32 = 10;
/// Kleinere vensters zijn geen spel, en de encoder weigert ze.
const MIN_MAAT: (i32, i32) = (320, 200);

/// Zet bij een fout welke stap het was, anders zegt "parameter onjuist" in het logboek niets.
fn stap<T>(naam: &str, r: Result<T>) -> Result<T> {
    r.map_err(|e| Error::new(e.code(), format!("{naam}: {}", e.message())))
}

/// Het scherm waar het spel op staat, en of HDR daar aan is.
struct Kleur {
    mon: HMONITOR,
    hdr: Option<hdr::Scherm>,
    /// Windows kon het de laatste keer niet zeggen; zo nog eens kijken.
    onzeker: bool,
    /// Is deze niet meer actueel, dan is er iets aan de schermen veranderd.
    schermen: IDXGIFactory1,
    gekeken: i64,
}

impl Kleur {
    fn nieuw(mon: HMONITOR) -> Result<Self> {
        let gevonden = hdr::scherm(mon);
        Ok(Self {
            mon,
            hdr: gevonden.flatten(),
            onzeker: gevonden.is_none(),
            schermen: unsafe { CreateDXGIFactory1()? },
            gekeken: nu(),
        })
    }

    /// Op een HDR-scherm nemen we 16 bit op, anders kapt Windows alles wat fel is af tot wit.
    fn soort(&self) -> DirectXPixelFormat {
        if self.hdr.is_some() { DirectXPixelFormat::R16G16B16A16Float } else { DirectXPixelFormat::B8G8R8A8UIntNormalized }
    }

    /// Kijk of er iets veranderd is aan het scherm van dit venster.
    fn ververs(&mut self, hwnd: HWND) -> Result<bool> {
        let mon = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
        if mon == self.mon && !self.onzeker && unsafe { self.schermen.IsCurrent().as_bool() } {
            return Ok(self.hdr.as_mut().is_some_and(|s| s.ververs()));
        }
        self.schermen = unsafe { CreateDXGIFactory1()? };
        self.mon = mon;
        let gevonden = hdr::scherm(mon);
        // Weten we het even niet, dan blijft alles zoals het was.
        self.onzeker = gevonden.is_none();
        if let Some(h) = gevonden {
            self.hdr = h;
        }
        Ok(gevonden.is_some())
    }
}

impl std::fmt::Display for Kleur {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.hdr {
            Some(s) => write!(f, "HDR-scherm, wit op {:.0} nits", s.wit * 80.0),
            None => write!(f, "gewoon scherm"),
        }
    }
}

/// Alles wat bij het opnemen van één spel hoort.
struct Opnamelus<'a> {
    hwnd: HWND,
    wens: Wens,
    band: &'a Mutex<Band>,
    log: &'a dyn Fn(String),

    d3d: ID3D11Device,
    manager: IMFDXGIDeviceManager,
    luid: LUID,
    rt: IDirect3DDevice,
    /// Gaat af zodra Windows een beeld klaar heeft.
    sein: Owned<HANDLE>,

    kleur: Kleur,
    vangst: Vangst,
    via_scherm: bool,
    laatste_beeld: i64,
    /// Hoe vaak we opnieuw verbonden hebben zonder een beeld te krijgen.
    opnieuw: u32,
    mis: u32,

    ritme: Ritme<Direct3D11CaptureFrame>,
    omzetter: Option<hdr::Omzetter>,
    schaler: Option<Schaler>,
    codec: Option<Codec>,
    andere_maat_sinds: Option<i64>,
}

impl<'a> Opnamelus<'a> {
    fn nieuw(hwnd: HWND, band: &'a Mutex<Band>, wens: Wens, log: &'a dyn Fn(String)) -> Result<Self> {
        unsafe {
            let kleur = Kleur::nieuw(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST))?;
            let kaart = kaart_bij(kleur.mon)?;
            let over = kaart.GetDesc1()?;
            let (d3d, manager) = videokaart(&kaart)?;
            let dxgi: IDXGIDevice = d3d.cast()?;
            _ = dxgi.SetGPUThreadPriority(7);
            let rt: IDirect3DDevice = CreateDirect3D11DeviceFromDXGIDevice(&dxgi)?.cast()?;
            let sein = Owned::new(CreateEventW(None, false, false, None)?);
            let vangst = Vangst::nieuw(&rt, &item(hwnd, wens.via_scherm, kleur.mon)?, *sein, kleur.soort())?;
            let naam = String::from_utf16_lossy(&over.Description);
            log(format!("beeld: {}x{} op {} ({kleur})", vangst.maat.Width, vangst.maat.Height, naam.trim_end_matches('\0')));
            Ok(Self {
                hwnd,
                wens,
                band,
                log,
                d3d,
                manager,
                luid: over.AdapterLuid,
                rt,
                sein,
                kleur,
                vangst,
                via_scherm: wens.via_scherm,
                laatste_beeld: nu(),
                opnieuw: 0,
                mis: 0,
                ritme: Ritme { volgende: 0, vast: None },
                omzetter: None,
                schaler: None,
                codec: None,
                andere_maat_sinds: None,
            })
        }
    }

    /// Wacht op een beeld en verwerk het.
    fn ronde(&mut self) -> Result<()> {
        let mut beeld = self.vangst.pool.TryGetNextFrame().ok();
        if beeld.is_none() {
            unsafe { WaitForSingleObject(*self.sein, 100) };
            self.pomp()?;
            beeld = self.vangst.pool.TryGetNextFrame().ok();
        }
        let nu = nu();
        let vooraan = unsafe { GetForegroundWindow() } == self.hwnd;
        let klein = unsafe { IsIconic(self.hwnd) }.as_bool();
        if nu - self.kleur.gekeken > 2 * SEC && !klein {
            self.kleur.gekeken = nu;
            if self.kijk_naar_kleur()? {
                return Ok(()); // dit beeld heeft nog de oude kleuren
            }
        }
        let Some(beeld) = beeld else {
            if !self.via_scherm && vooraan && !klein && nu - self.laatste_beeld > 3 * SEC {
                self.geen_beeld()?;
            }
            return Ok(());
        };
        self.laatste_beeld = nu;
        self.opnieuw = 0;
        // Neem je het scherm op, dan nooit je bureaublad als je even uit het spel bent.
        if self.via_scherm && !vooraan {
            return Ok(());
        }
        let maat = beeld.ContentSize()?;
        if maat.Width < MIN_MAAT.0 || maat.Height < MIN_MAAT.1 {
            return Ok(());
        }
        if maat != self.vangst.maat {
            drop(beeld);
            return self.andere_buffers(maat);
        }
        self.kies_encoder(maat, nu, vooraan)?;
        let t = beeld.SystemRelativeTime()?.duration;
        for (beeld, t) in self.ritme.bied(beeld, t).into_iter().flatten() {
            self.neem_op(&beeld, t)?;
        }
        Ok(())
    }

    /// Eén mislukt beeld mag de laatste 30 seconden niet kosten: verbind opnieuw en ga door.
    fn herstel(&mut self, e: Error) -> Result<()> {
        self.mis += 1;
        if self.mis > MAX_MIS {
            return Err(e);
        }
        if self.mis == 1 {
            (self.log)(format!("ging even mis, ik verbind opnieuw ({e})"));
        }
        std::thread::sleep(Duration::from_millis(100));
        if self.mis > MAX_MIS / 2 {
            self.codec = None; // dan ligt het misschien aan de encoder
        }
        // Lukt dit niet, dan levert de volgende ronde ook niets op en tellen we verder.
        match self.verbind() {
            Err(e) if self.mis == MAX_MIS => Err(e),
            _ => Ok(()),
        }
    }

    fn verbind(&mut self) -> Result<()> {
        self.ritme.vast = None;
        self.schaler = None;
        self.omzetter = None;
        let item = item(self.hwnd, self.via_scherm, self.kleur.mon);
        self.vangst = stap("verbinden", item.and_then(|i| Vangst::nieuw(&self.rt, &i, *self.sein, self.kleur.soort())))?;
        Ok(())
    }

    /// Drie tellen niets terwijl het spel wel in beeld is. Dat gebeurt als een spel wisselt tussen
    /// volledig scherm en venster: dan helpt opnieuw verbinden. Blijft het daarna stil, dan geeft dit
    /// spel zijn venster niet prijs en nemen we het scherm op.
    fn geen_beeld(&mut self) -> Result<()> {
        self.via_scherm = self.opnieuw == 2;
        self.opnieuw += 1;
        if self.via_scherm {
            (self.log)("venster geeft geen beeld, ik neem het scherm op".into());
        }
        self.laatste_beeld = nu();
        self.verbind()
    }

    /// Andere kleuren (HDR aan of uit)? Dan ook andere buffers, en is het huidige beeld niet meer bruikbaar.
    fn kijk_naar_kleur(&mut self) -> Result<bool> {
        let was = self.kleur.soort();
        if self.kleur.ververs(self.hwnd)? {
            self.omzetter = None;
        }
        if self.kleur.soort() == was {
            return Ok(false);
        }
        (self.log)(format!("kleur: {}", self.kleur));
        self.andere_buffers(self.vangst.maat)?;
        Ok(true)
    }

    fn andere_buffers(&mut self, maat: SizeInt32) -> Result<()> {
        self.ritme.vast = None;
        self.schaler = None;
        stap("andere buffers", self.vangst.pool.Recreate(&self.rt, self.kleur.soort(), BUFFERS, maat))?;
        self.vangst.maat = maat;
        Ok(())
    }

    /// Andere resolutie? Wacht tot hij twee tellen stabiel is en begin dan met een nieuwe encoder.
    fn kies_encoder(&mut self, maat: SizeInt32, nu: i64, vooraan: bool) -> Result<()> {
        let wil = doelmaat(maat.Width, maat.Height, self.wens.lijnen);
        if let Some(c) = &self.codec {
            if c.maat == wil {
                self.andere_maat_sinds = None;
                return Ok(());
            }
            let sinds = *self.andere_maat_sinds.get_or_insert(nu);
            if nu - sinds < 2 * SEC || !vooraan {
                return Ok(());
            }
        }
        self.codec = None;
        // Meer dan 0,12 bit per pixel zie je niet terug, dus klein beeld hoeft niet het hele budget.
        let genoeg = (wil.0 as u64 * wil.1 as u64 * FPS as u64 * 12 / 100) as u32;
        let c = stap("encoder", Codec::nieuw(&self.manager, self.luid, wil, self.wens.bitrate.min(genoeg)))?;
        (self.log)(format!("opname: {}x{} op {FPS} beelden/s, {:.1} Mbit/s", wil.0, wil.1, c.bitrate as f32 / 1e6));
        self.band.lock().unwrap().opnieuw(wil.0, wil.1, c.bitrate);
        self.codec = Some(c);
        self.schaler = None;
        self.andere_maat_sinds = None;
        Ok(())
    }

    /// Haal op wat de encoder klaar heeft.
    fn pomp(&mut self) -> Result<()> {
        let (band, lengte) = (self.band, self.wens.lengte);
        match &mut self.codec {
            Some(c) => stap("encoder uitlezen", c.pomp(&mut |p| band.lock().unwrap().erbij(p, lengte))),
            None => Ok(()),
        }
    }

    /// Komen er twee beelden vlak na elkaar, dan is de encoder soms nog even bezig. Wij kunnen rustig
    /// wachten, het spel merkt daar niets van.
    fn wacht_op_encoder(&mut self) -> Result<bool> {
        for poging in 0..12 {
            if poging > 0 {
                std::thread::sleep(Duration::from_millis(1));
            }
            self.pomp()?;
            if self.codec.as_ref().is_some_and(|c| c.tegoed > 0) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Verklein dit beeld en geef het aan de encoder.
    fn neem_op(&mut self, beeld: &Direct3D11CaptureFrame, t: i64) -> Result<()> {
        if !self.wacht_op_encoder()? {
            return Ok(()); // hij zit echt vol, dan missen we er een
        }
        unsafe {
            let mut van: ID3D11Texture2D = beeld.Surface()?.cast::<IDirect3DDxgiInterfaceAccess>()?.GetInterface()?;
            let mut d = D3D11_TEXTURE2D_DESC::default();
            van.GetDesc(&mut d);
            if let (Some(scherm), DXGI_FORMAT_R16G16B16A16_FLOAT) = (self.kleur.hdr, d.Format) {
                van = stap("hdr", self.naar_gewoon_beeld(&van, (d.Width, d.Height), scherm))?;
            }
            let bron = zichtbaar(self.vangst.maat, (d.Width, d.Height));

            let c = self.codec.as_mut().unwrap();
            if self.schaler.as_ref().is_none_or(|s| s.bron != bron || s.doel != c.maat) {
                self.schaler =
                    Some(stap("schaler", Schaler::nieuw(&self.d3d, bron, c.maat, DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709))?);
            }
            let monster = match c.bakjes.AllocateSample() {
                Ok(m) => m,
                Err(e) if e.code() == MF_E_SAMPLEALLOCATOR_EMPTY => return Ok(()),
                Err(e) => return stap("bakje", Err(e)),
            };
            let buf: IMFDXGIBuffer = monster.GetBufferByIndex(0)?.cast()?;
            let mut p = std::ptr::null_mut();
            buf.GetResource(&ID3D11Texture2D::IID, &mut p)?;
            let doel = ID3D11Texture2D::from_raw(p);
            let omgezet = self.schaler.as_ref().unwrap().zet_om((&van, 0), &doel, buf.GetSubresourceIndex()?);
            stap(&format!("verkleinen van {}x{}", bron.0, bron.1), omgezet)?;
            monster.SetSampleTime(t)?;
            monster.SetSampleDuration(SLOT)?;
            stap("encoder voeden", c.mft.ProcessInput(0, &monster, 0))?;
            c.tegoed -= 1;
        }
        self.mis = 0;
        Ok(())
    }

    fn naar_gewoon_beeld(&mut self, van: &ID3D11Texture2D, maat: (u32, u32), scherm: hdr::Scherm) -> Result<ID3D11Texture2D> {
        if self.omzetter.as_ref().is_none_or(|o| o.maat() != maat) {
            let gezien = self.omzetter.as_ref().map_or(1.0, |o| o.gezien);
            self.omzetter = Some(hdr::Omzetter::nieuw(&self.d3d, maat, gezien)?);
        }
        self.omzetter.as_mut().unwrap().doe(van, scherm).cloned()
    }
}

#[cfg(test)]
mod test {
    use super::*;
    /// Een band met één sleutelbeeld per seconde en 60 beelden per seconde van elk 1000 bytes.
    fn band(seconden: i64, lengte: i64) -> Band {
        let mut b = Band::default();
        for i in 0..seconden * 60 {
            b.erbij(Pakket { tijd: i * SLOT, sleutel: i % 60 == 0, data: vec![9; 1000] }, lengte * SEC);
        }
        b
    }
    #[test]
    fn band_bewaart_net_genoeg() {
        let b = band(100, 30);
        assert!((30 * 60..=32 * 60).contains(&b.aantal()), "{}", b.aantal());
        let eind = (100 * 60 - 1) * SLOT;
        let g = b.grijp(eind - 30 * SEC, usize::MAX);
        assert!(g.pakketten[0].sleutel && g.pakketten[0].tijd <= eind - 30 * SEC);
        assert!(eind - g.pakketten[0].tijd <= 31 * SEC);
    }
    #[test]
    fn clip_blijft_onder_de_limiet() {
        let g = band(100, 30).grijp(70 * SEC, 900_000);
        assert!(g.pakketten[0].sleutel);
        let som: usize = g.pakketten.iter().map(|p| p.data.len()).sum();
        assert!(som <= 900_000 && som > 800_000, "{som}");
    }
    #[test]
    fn stilstaand_beeld_houdt_het_laatste_blok() {
        let mut b = band(5, 30);
        b.erbij(Pakket { tijd: 500 * SEC, sleutel: true, data: vec![] }, 30 * SEC);
        assert!(b.grijp(480 * SEC, usize::MAX).pakketten[0].tijd <= 480 * SEC);
    }
    fn kies(stap: i64, seconden: i64) -> Vec<i64> {
        let mut r = Ritme { volgende: 0, vast: None };
        (0..seconden * SEC / stap).flat_map(|i| r.bied((), 5 * SEC + i * stap)).flatten().map(|b| b.1).collect()
    }
    #[test]
    fn ritme_mist_niets_op_60_en_dunt_gelijkmatig_uit() {
        assert!(kies(SLOT, 10).len() >= 599);
        assert_eq!(kies(SEC / 30, 10).len(), 300);
        for fps in [75, 90, 120, 144, 165, 240, 360] {
            let k = kies(SEC / fps, 10);
            assert!((595..=605).contains(&k.len()), "{fps}: {}", k.len());
            assert!(k.windows(2).skip(5).all(|w| w[1] > w[0] && w[1] - w[0] <= SLOT + SEC / fps), "{fps}");
        }
    }
    #[test]
    fn ritme_na_een_pauze() {
        let mut r = Ritme { volgende: 100 * MS, vast: None };
        assert!(r.bied('a', 95 * MS).iter().all(|b| b.is_none()));
        let k: Vec<char> = r.bied('b', 900 * MS).into_iter().flatten().map(|b| b.0).collect();
        assert_eq!(k, ['a', 'b']);
    }
    #[test]
    fn maten() {
        assert_eq!(doelmaat(3440, 1440, 720), (1720, 720));
        assert_eq!(doelmaat(2560, 1600, 1080), (1728, 1080));
        assert_eq!(doelmaat(1280, 719, 720), (1278, 718)); // zelfde verhouding, altijd even
    }
    #[test]
    #[ignore = "heeft een videokaart met videoprocessor nodig"]
    fn verkleinen_kan_tegen_een_oude_maat() {
        unsafe {
            let (d3d, _m) = videokaart(&CreateDXGIFactory1::<IDXGIFactory1>().unwrap().EnumAdapters1(0).unwrap()).unwrap();
            let tex = |b, h, f| {
                let d = D3D11_TEXTURE2D_DESC {
                    Width: b,
                    Height: h,
                    MipLevels: 1,
                    ArraySize: 1,
                    Format: f,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
                    ..Default::default()
                };
                let mut t = None;
                d3d.CreateTexture2D(&d, None, Some(&mut t)).unwrap();
                t.unwrap()
            };
            let uit = tex(1720, 720, DXGI_FORMAT_NV12);
            for (inhoud, echt) in [
                ((3440, 1440), (3440, 1440)),
                ((3440, 1440), (3426, 1433)),
                ((3440, 1440), (1280, 720)),
                ((1280, 720), (3440, 1440)),
            ] {
                let bron = zichtbaar(SizeInt32 { Width: inhoud.0, Height: inhoud.1 }, echt);
                let s = Schaler::nieuw(&d3d, bron, (1720, 720), DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709).unwrap();
                s.zet_om((&tex(echt.0, echt.1, DXGI_FORMAT_B8G8R8A8_UNORM), 0), &uit, 0).unwrap();
            }
        }
    }
}
