//! Een clip inkorten en eventueel op een stuk van het beeld inzoomen.
use crate::clip::{GELUID_BPS, Klank, schrijf};
use crate::opname::*;
use crate::tijd::SEC;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D11::ID3D11Texture2D;
use windows::Win32::Graphics::Dxgi::Common::DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709;
use windows::Win32::Graphics::Gdi::HMONITOR;
use windows::Win32::Media::MediaFoundation::*;
use windows::core::*;

/// Inzoomen tussen twee momenten op één plek (midden van het kader, 0..1).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Zoom {
    pub van: i64,
    pub tot: i64,
    pub x: f32,
    pub y: f32,
    pub sterkte: f32,
}

impl Zoom {
    /// Het zichtbare stuk (x, y, breedte, hoogte) op tijdstip t. In- en uitzoomen gaat vloeiend.
    pub fn stuk(&self, t: i64) -> (f32, f32, f32, f32) {
        let glijden = (SEC * 3 / 10).min((self.tot - self.van) / 2).max(1) as f32;
        let k = ((t - self.van).min(self.tot - t) as f32 / glijden).clamp(0.0, 1.0);
        let k = k * k * (3.0 - 2.0 * k);
        self.kader(1.0 + (self.sterkte - 1.0) * k)
    }

    pub fn kader(&self, f: f32) -> (f32, f32, f32, f32) {
        let m = 1.0 / f.max(1.0);
        ((self.x - m / 2.0).clamp(0.0, 1.0 - m), (self.y - m / 2.0).clamp(0.0, 1.0 - m), m, m)
    }
}

/// Wat we van een clip moeten weten om hem te kunnen knippen.
pub struct Info {
    pub duur: i64,
    pub breed: u32,
    pub hoog: u32,
    /// Hier kan een stukje beginnen zonder opnieuw te coderen (ongeveer elke seconde).
    pub sleutels: Vec<i64>,
}

struct Inhoud {
    maat: (u32, u32),
    beeld: Vec<Arc<Pakket>>,
    kop: Vec<u8>,
    geluidstype: Option<IMFMediaType>,
    geluid: Vec<IMFSample>,
}

/// Lees de hele clip in, nog gecomprimeerd (hooguit een paar tientallen MB).
fn lees(bron: &Path) -> Result<Inhoud> {
    unsafe {
        let r = MFCreateSourceReaderFromURL(&HSTRING::from(bron), None)?;
        let mut uit = Inhoud { maat: (0, 0), beeld: vec![], kop: vec![], geluidstype: None, geluid: vec![] };
        for i in 0..8 {
            let Ok(t) = r.GetNativeMediaType(i, 0) else { break };
            let soort = t.GetGUID(&MF_MT_MAJOR_TYPE)?;
            let is_beeld = soort == MFMediaType_Video && uit.beeld.is_empty();
            if !is_beeld && (soort != MFMediaType_Audio || uit.geluidstype.is_some()) {
                continue;
            }
            r.SetStreamSelection(i, true)?;
            r.SetCurrentMediaType(i, None, &t)?;
            if is_beeld {
                if t.GetGUID(&MF_MT_SUBTYPE)? != MFVideoFormat_H264 {
                    return Err(Error::new(windows::Win32::Foundation::E_FAIL, "deze video is niet door Clipper gemaakt"));
                }
                let m = t.GetUINT64(&MF_MT_FRAME_SIZE)?;
                uit.maat = ((m >> 32) as u32, m as u32);
                let n = t.GetBlobSize(&MF_MT_MPEG_SEQUENCE_HEADER).unwrap_or(0);
                uit.kop = vec![0; n as usize];
                if n > 0 {
                    t.GetBlob(&MF_MT_MPEG_SEQUENCE_HEADER, &mut uit.kop, None)?;
                }
            } else {
                uit.geluidstype = Some(t);
            }
            loop {
                let (mut vlag, mut s) = (0, None);
                r.ReadSample(i, 0, None, Some(&mut vlag), None, Some(&mut s))?;
                if let Some(s) = s {
                    if is_beeld {
                        let b = s.ConvertToContiguousBuffer()?;
                        let (mut p, mut n) = (std::ptr::null_mut(), 0);
                        b.Lock(&mut p, None, Some(&mut n))?;
                        let data = std::slice::from_raw_parts(p, n as usize).to_vec();
                        b.Unlock()?;
                        let sleutel = s.GetUINT32(&MFSampleExtension_CleanPoint).unwrap_or(0) != 0;
                        uit.beeld.push(Arc::new(Pakket { tijd: s.GetSampleTime()?, sleutel, data }));
                    } else {
                        uit.geluid.push(s);
                    }
                }
                if vlag & (MF_SOURCE_READERF_ENDOFSTREAM.0 | MF_SOURCE_READERF_ERROR.0) as u32 != 0 {
                    break;
                }
            }
            r.SetStreamSelection(i, false)?;
        }
        if uit.beeld.is_empty() {
            return Err(Error::new(windows::Win32::Foundation::E_FAIL, "geen beeld in dit bestand"));
        }
        Ok(uit)
    }
}

pub fn info(bron: &Path) -> Result<Info> {
    let d = lees(bron)?;
    Ok(Info {
        duur: d.beeld.last().unwrap().tijd + SEC / FPS as i64,
        breed: d.maat.0,
        hoog: d.maat.1,
        sleutels: d.beeld.iter().filter(|p| p.sleutel).map(|p| p.tijd).collect(),
    })
}

/// Bewaar het stukje van `van` tot `tot`. Zonder zoom is dat knippen en plakken zonder verlies;
/// met zoom wordt het beeld opnieuw gecodeerd.
pub fn bewaar(bron: &Path, doel: &Path, van: i64, tot: i64, zoom: Option<Zoom>, max_mb: f64, mon: HMONITOR) -> Result<()> {
    let d = lees(bron)?;
    let begin = d.beeld.iter().filter(|p| p.sleutel && p.tijd <= van + SEC / 50).map(|p| p.tijd).max().unwrap_or(0);
    let zoom = zoom.filter(|z| z.tot > begin && z.van < tot);
    let greep = match zoom {
        None => {
            let pakketten: Vec<_> = d.beeld.into_iter().filter(|p| p.tijd >= begin && p.tijd < tot).collect();
            let bytes: usize = pakketten.iter().map(|p| p.data.len()).sum();
            let bitrate = (bytes as i64 * 8 * SEC / (tot - begin).max(1)) as u32;
            Greep { pakketten, breed: d.maat.0, hoog: d.maat.1, bitrate, kop: d.kop }
        }
        Some(z) => zoomen(bron, d.maat, begin, tot, z, max_mb, mon)?,
    };
    // Geluid vanaf hetzelfde moment als het eerste beeldje.
    let mut geluid = vec![];
    for s in d.geluid {
        let t = unsafe { s.GetSampleTime()? };
        if t >= begin && t < tot {
            unsafe { s.SetSampleTime(t - begin)? };
            geluid.push(s);
        }
    }
    schrijf(doel, &greep, Klank::Aac(d.geluidstype, geluid))
}

/// Decoderen, uitsnede vergroten en opnieuw coderen, allemaal op de videokaart.
fn zoomen(bron: &Path, maat: (u32, u32), begin: i64, tot: i64, z: Zoom, max_mb: f64, mon: HMONITOR) -> Result<Greep> {
    unsafe {
        let kaart = kaart_bij(mon)?;
        let (d3d, manager) = videokaart(&kaart)?;
        let mut a = None;
        MFCreateAttributes(&mut a, 2)?;
        let a = a.unwrap();
        a.SetUnknown(&MF_SOURCE_READER_D3D_MANAGER, &manager)?;
        a.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1)?;
        let r = MFCreateSourceReaderFromURL(&HSTRING::from(bron), &a)?;
        const BEELD: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
        r.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)?;
        r.SetStreamSelection(BEELD, true)?;
        let t = MFCreateMediaType()?;
        t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        t.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
        r.SetCurrentMediaType(BEELD, None, &t)?;

        // Een kort stukje mag per seconde meer ruimte hebben, dus opnieuw coderen kost nauwelijks scherpte.
        let sec = (tot - begin).max(SEC / 2) as f64 / SEC as f64;
        let budget = (max_mb * 1e6 * 8.0 * 0.92 / sec) - GELUID_BPS as f64;
        let genoeg = maat.0 as f64 * maat.1 as f64 * FPS as f64 * 0.16;
        let bitrate = budget.min(genoeg) as u32;
        let mut c = Codec::nieuw(&manager, kaart.GetDesc1()?.AdapterLuid, maat, bitrate)?;
        let s = Schaler::nieuw(&d3d, (maat.0 as i32, maat.1 as i32), maat, DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709)?;
        let mut uit: Vec<Arc<Pakket>> = vec![];
        let geduld = |n: &mut u32| -> Result<()> {
            *n += 1;
            std::thread::sleep(Duration::from_millis(1));
            if *n > 5000 { Err(Error::new(windows::Win32::Foundation::E_FAIL, "de encoder reageert niet")) } else { Ok(()) }
        };
        loop {
            let (mut vlag, mut tijd, mut monster) = (0, 0, None);
            r.ReadSample(BEELD, 0, None, Some(&mut vlag), Some(&mut tijd), Some(&mut monster))?;
            if vlag & (MF_SOURCE_READERF_ENDOFSTREAM.0 | MF_SOURCE_READERF_ERROR.0) as u32 != 0 || tijd >= tot {
                break;
            }
            let Some(m) = monster.filter(|_| tijd >= begin) else { continue };
            let mut n = 0;
            let bakje = loop {
                c.pomp(&mut |p| uit.push(Arc::new(p)))?;
                if c.tegoed > 0
                    && let Ok(b) = c.bakjes.AllocateSample()
                {
                    break b;
                }
                geduld(&mut n)?;
            };
            let textuur = |s: &IMFSample| -> Result<(ID3D11Texture2D, u32)> {
                let b: IMFDXGIBuffer = s.GetBufferByIndex(0)?.cast()?;
                let mut p = std::ptr::null_mut();
                b.GetResource(&ID3D11Texture2D::IID, &mut p)?;
                Ok((ID3D11Texture2D::from_raw(p), b.GetSubresourceIndex()?))
            };
            let ((van, vl), (naar, nl)) = (textuur(&m)?, textuur(&bakje)?);
            let (x, y, b, h) = z.stuk(tijd);
            let (mb, mh) = (maat.0 as f32, maat.1 as f32);
            s.uitsnede(RECT {
                left: (x * mb) as i32,
                top: (y * mh) as i32,
                right: ((x + b) * mb).round() as i32,
                bottom: ((y + h) * mh).round() as i32,
            });
            s.zet_om((&van, vl), &naar, nl)?;
            bakje.SetSampleTime(tijd - begin)?;
            bakje.SetSampleDuration(SEC / FPS as i64)?;
            c.mft.ProcessInput(0, &bakje, 0)?;
            c.tegoed -= 1;
        }
        c.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0)?;
        c.mft.ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0)?;
        let mut n = 0;
        while !c.leeg {
            c.pomp(&mut |p| uit.push(Arc::new(p)))?;
            geduld(&mut n)?;
        }
        let kop = uit.iter().find(|p| p.sleutel).map(|p| parameter_sets(&p.data)).unwrap_or_default();
        if uit.is_empty() || kop.is_empty() {
            return Err(Error::new(windows::Win32::Foundation::E_FAIL, "inzoomen gaf geen beeld"));
        }
        Ok(Greep { pakketten: uit, breed: maat.0, hoog: maat.1, bitrate, kop })
    }
}

#[cfg(test)]
mod test {
    use super::*;
    #[test]
    fn zoom_blijft_in_beeld_en_glijdt() {
        let z = Zoom { van: 2 * SEC, tot: 4 * SEC, x: 0.95, y: 0.1, sterkte: 2.0 };
        assert_eq!(z.stuk(0), (0.0, 0.0, 1.0, 1.0));
        assert_eq!(z.stuk(3 * SEC), (0.5, 0.0, 0.5, 0.5));
        assert_eq!(z.stuk(5 * SEC), (0.0, 0.0, 1.0, 1.0));
        let half = z.stuk(2 * SEC + SEC * 15 / 100);
        assert!(half.2 < 1.0 && half.2 > 0.5 && half.0 + half.2 <= 1.0001);
    }
}
