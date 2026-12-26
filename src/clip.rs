//! Een clip wegschrijven als mp4: het beeld gaat er ongewijzigd in, het geluid wordt nu pas AAC.
use crate::geluid::HZ;
use crate::opname::{FPS, Greep, beeldkenmerken};
use crate::tijd::SEC;
use std::path::Path;
use windows::Win32::Media::MediaFoundation::*;
use windows::core::*;

/// Ruimte voor geluid. AAC in Windows kent 96, 128, 160 en 192 kbit/s.
pub const GELUID_BPS: u32 = 160_000;

/// Hoeveel bit per seconde er voor beeld is als `seconden` in `max_mb` moet passen.
pub fn beeld_budget(max_mb: f64, seconden: i64) -> u32 {
    // Een clip begint op een sleutelbeeld en kan dus ruim een seconde langer zijn. 5% is marge.
    let totaal = max_mb * 1e6 * 8.0 * 0.95 / (seconden as f64 + 1.3);
    (totaal - GELUID_BPS as f64).max(300_000.0) as u32
}

/// Hoeveel bytes beeld er in een clip mogen.
pub fn beeld_bytes(max_mb: f64, seconden: i64) -> usize {
    (max_mb * 1e6 * 0.98 - (seconden + 2) as f64 * GELUID_BPS as f64 / 8.0) as usize
}

/// Pc-geluid (stereo) en microfoon (mono) samen, met zachte begrenzing in plaats van kraken.
pub fn meng(pc: &[i16], mic: &[i16]) -> Vec<i16> {
    const KNIE: f32 = 26_000.0;
    const RUIMTE: f32 = 32_767.0 - KNIE;
    pc.as_chunks::<2>()
        .0
        .iter()
        .enumerate()
        .flat_map(|(i, s)| {
            let m = mic.get(i).copied().unwrap_or(0) as i32;
            [s[0], s[1]].map(|v| {
                let v = (v as i32 + m) as f32;
                if v.abs() <= KNIE {
                    v as i16
                } else {
                    (v.signum() * (KNIE + RUIMTE * ((v.abs() - KNIE) / RUIMTE).tanh())) as i16
                }
            })
        })
        .collect()
}

fn monster(data: &[u8], tijd: i64, duur: i64) -> Result<IMFSample> {
    unsafe {
        let b = MFCreateMemoryBuffer(data.len() as u32)?;
        let mut p = std::ptr::null_mut();
        b.Lock(&mut p, None, None)?;
        std::ptr::copy_nonoverlapping(data.as_ptr(), p, data.len());
        b.Unlock()?;
        b.SetCurrentLength(data.len() as u32)?;
        let s = MFCreateSample()?;
        s.AddBuffer(&b)?;
        s.SetSampleTime(tijd)?;
        s.SetSampleDuration(duur)?;
        Ok(s)
    }
}

/// Het geluid bij een clip.
pub enum Klank<'a> {
    /// Stereo, begint op hetzelfde moment als het eerste beeldje.
    Pcm(&'a [i16]),
    /// Al gecodeerd: het type en de blokjes, met tijden vanaf het begin van de clip.
    Aac(Option<IMFMediaType>, Vec<IMFSample>),
}

/// Open een mp4 om te schrijven. Afsluiten met `sluit`.
fn open(doel: &Path) -> Result<IMFSinkWriter> {
    unsafe {
        let mut a = None;
        MFCreateAttributes(&mut a, 2)?;
        let a = a.unwrap();
        a.SetGUID(&MF_TRANSCODE_CONTAINERTYPE, &MFTranscodeContainerType_MPEG4)?;
        a.SetUINT32(&MF_SINK_WRITER_DISABLE_THROTTLING, 1)?;
        MFCreateSinkWriterFromURL(&HSTRING::from(doel.with_extension("ruw").as_path()), None, &a)
    }
}

/// Pas als alles klopt krijgt het bestand zijn echte naam, dus een halve clip bestaat niet.
fn sluit(w: IMFSinkWriter, doel: &Path) -> Result<()> {
    unsafe { w.Finalize()? };
    drop(w);
    let ruw = doel.with_extension("ruw");
    let d = std::fs::read(&ruw);
    _ = std::fs::remove_file(&ruw);
    std::fs::write(doel, inhoud_vooraan(d?))?;
    Ok(())
}

fn audiotype(soort: &GUID, bytes_per_sec: u32) -> Result<IMFMediaType> {
    unsafe {
        let t = MFCreateMediaType()?;
        t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
        t.SetGUID(&MF_MT_SUBTYPE, soort)?;
        t.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, HZ as u32)?;
        t.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 2)?;
        t.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
        t.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, bytes_per_sec)?;
        Ok(t)
    }
}

pub fn schrijf(doel: &Path, g: &Greep, klank: Klank) -> Result<()> {
    unsafe {
        let w = open(doel)?;
        let v = MFCreateMediaType()?;
        v.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        v.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)?;
        beeldkenmerken(&v, (g.breed, g.hoog), g.bitrate)?;
        v.SetBlob(&MF_MT_MPEG_SEQUENCE_HEADER, &g.kop)?;
        let vs = w.AddStream(&v)?;
        w.SetInputMediaType(vs, &v, None)?;

        let mut gs = None;
        let mut geluid: Vec<IMFSample> = vec![];
        match klank {
            Klank::Pcm(pcm) => {
                let rauw = audiotype(&MFAudioFormat_PCM, HZ as u32 * 4)?;
                rauw.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, 4)?;
                let s = w.AddStream(&audiotype(&MFAudioFormat_AAC, GELUID_BPS / 8)?)?;
                w.SetInputMediaType(s, &rauw, None)?;
                gs = Some(s);
                for (n, blok) in pcm.chunks(HZ as usize / 10 * 2).enumerate() {
                    let bytes = std::slice::from_raw_parts(blok.as_ptr() as *const u8, size_of_val(blok));
                    geluid.push(monster(bytes, n as i64 * SEC / 10, blok.len() as i64 / 2 * SEC / HZ)?);
                }
            }
            Klank::Aac(Some(t), blokjes) => {
                let s = w.AddStream(&t)?;
                w.SetInputMediaType(s, &t, None)?;
                gs = Some(s);
                geluid = blokjes;
            }
            Klank::Aac(None, _) => {}
        }
        w.BeginWriting()?;

        let begin = g.pakketten[0].tijd;
        let mut geluid = geluid.into_iter().peekable();
        for (i, p) in g.pakketten.iter().enumerate() {
            let t = p.tijd - begin;
            // Geluid steeds net voor het beeld uit, anders houdt Windows alles in het geheugen.
            while let Some(s) = geluid.next_if(|s| s.GetSampleTime().unwrap_or(0) <= t) {
                w.WriteSample(gs.unwrap_or(0), &s)?;
            }
            let duur = g.pakketten.get(i + 1).map_or(SEC / FPS as i64, |v| v.tijd - p.tijd);
            let s = monster(&p.data, t, duur)?;
            s.SetUINT32(&MFSampleExtension_CleanPoint, p.sleutel as u32)?;
            w.WriteSample(vs, &s)?;
        }
        for s in geluid {
            w.WriteSample(gs.unwrap_or(0), &s)?;
        }
        sluit(w, doel)
    }
}

/// Zet de inhoudsopgave (moov) voor het beeld (mdat), zodat een clip in Discord meteen begint te
/// spelen. Windows heeft hier een optie voor, maar die levert op deze bouw kapotte bestanden op.
fn inhoud_vooraan(d: Vec<u8>) -> Vec<u8> {
    let vakken = |van: usize, tot: usize| {
        let mut uit = vec![];
        let mut i = van;
        while i + 8 <= tot {
            let mut n = u32::from_be_bytes(d[i..i + 4].try_into().unwrap()) as usize;
            if n == 1 && i + 16 <= tot {
                n = u64::from_be_bytes(d[i + 8..i + 16].try_into().unwrap()) as usize;
            }
            if n < 8 || i + n > tot {
                return None;
            }
            uit.push((<[u8; 4]>::try_from(&d[i + 4..i + 8]).unwrap(), i, n));
            i += n;
        }
        Some(uit)
    };
    let Some(top) = vakken(0, d.len()) else { return d };
    let zoek = |s: &[u8; 4]| top.iter().find(|v| &v.0 == s).copied();
    let (Some((_, m, mn)), Some((_, data, _))) = (zoek(b"moov"), zoek(b"mdat")) else { return d };
    if m < data {
        return d;
    }
    // De moov schuift voor de data, dus elk verwijzend adres schuift precies zijn lengte op.
    let mut moov = d[m..m + mn].to_vec();
    let mut open = vec![(m + 8, m + mn)];
    while let Some((van, tot)) = open.pop() {
        let Some(binnen) = vakken(van, tot) else { return d };
        for (soort, i, n) in binnen {
            match &soort {
                b"trak" | b"mdia" | b"minf" | b"stbl" => open.push((i + 8, i + n)),
                b"stco" | b"co64" => {
                    let breed = if &soort == b"stco" { 4 } else { 8 };
                    for vak in moov[i - m + 16..i - m + n].chunks_exact_mut(breed) {
                        let oud = vak.iter().fold(0u64, |a, b| a << 8 | *b as u64);
                        vak.copy_from_slice(&(oud + mn as u64).to_be_bytes()[8 - breed..]);
                    }
                }
                _ => {}
            }
        }
    }
    [&d[..data], &moov, &d[data..m], &d[m + mn..]].concat()
}
