//! Write a clip as mp4: the picture goes in untouched, the audio only becomes AAC now.
use crate::audio::HZ;
use crate::capture::{Format, Snapshot, video_attributes};
use crate::clock::SEC;
use std::path::Path;
use windows::Win32::Media::MediaFoundation::*;
use windows::core::*;

/// Room for audio. AAC in Windows knows 96, 128, 160 and 192 kbit/s.
pub const AUDIO_BPS: u32 = 160_000;

/// How many bits per second are left for the picture if `seconds` has to fit in `max_mb`.
pub fn video_budget(max_mb: f64, seconds: i64) -> u32 {
    // A clip starts on a keyframe, so it can be over a second longer. 5% is margin.
    let total = max_mb * 1e6 * 8.0 * 0.95 / (seconds as f64 + 1.3);
    (total - AUDIO_BPS as f64).max(300_000.0) as u32
}

/// The largest file Discord accepts, in MB, per kind of account.
pub const DISCORD: [(&str, f64); 3] = [("Free", 20.0), ("Nitro Basic", 50.0), ("Nitro", 500.0)];

/// The Nitro someone needs to share this many MB on Discord. None: it is fine without.
pub fn needs_nitro(mb: f64) -> Option<&'static str> {
    if mb <= DISCORD[0].1 { None } else { Some(if mb <= DISCORD[1].1 { DISCORD[1].0 } else { DISCORD[2].0 }) }
}

/// What a clip will be like with these settings.
#[derive(Debug, PartialEq)]
pub struct Forecast {
    pub mb: f64,
    /// Too few bits for this many pixels: fast scenes turn into blocks.
    pub blurry: bool,
}

pub fn forecast(max_mb: f64, seconds: i64, format: Format) -> Forecast {
    let f = format.with_budget(video_budget(max_mb, seconds));
    Forecast {
        mb: (f.bitrate + AUDIO_BPS) as f64 / 8.0 * (seconds as f64 + 0.5) / 1e6,
        blurry: (f.bitrate as f64) < f.pixels_per_second() * 0.04,
    }
}

/// How many bytes of picture a clip may hold.
pub fn video_bytes(max_mb: f64, seconds: i64) -> usize {
    (max_mb * 1e6 * 0.98 - (seconds + 2) as f64 * AUDIO_BPS as f64 / 8.0) as usize
}

/// Sounds (how many channels, the samples) together in stereo, with soft limiting instead of crackling.
pub fn mix(sounds: &[(usize, Vec<i16>)]) -> Vec<i16> {
    const KNEE: f32 = 26_000.0;
    const ROOM: f32 = 32_767.0 - KNEE;
    let frames = sounds.iter().map(|(channels, s)| s.len() / channels).max().unwrap_or(0);
    (0..frames * 2)
        .map(|i| {
            // Mono goes to both sides.
            let one = |(channels, s): &(usize, Vec<i16>)| s.get(i * channels / 2).copied().unwrap_or(0) as i32;
            let v = sounds.iter().map(one).sum::<i32>() as f32;
            if v.abs() <= KNEE { v as i16 } else { (v.signum() * (KNEE + ROOM * ((v.abs() - KNEE) / ROOM).tanh())) as i16 }
        })
        .collect()
}

fn sample(data: &[u8], time: i64, duration: i64) -> Result<IMFSample> {
    unsafe {
        let b = MFCreateMemoryBuffer(data.len() as u32)?;
        let mut p = std::ptr::null_mut();
        b.Lock(&mut p, None, None)?;
        std::ptr::copy_nonoverlapping(data.as_ptr(), p, data.len());
        b.Unlock()?;
        b.SetCurrentLength(data.len() as u32)?;
        let s = MFCreateSample()?;
        s.AddBuffer(&b)?;
        s.SetSampleTime(time)?;
        s.SetSampleDuration(duration)?;
        Ok(s)
    }
}

/// The audio that goes with a clip.
pub enum Audio<'a> {
    /// Stereo, starts at the same moment as the first frame.
    Pcm(&'a [i16]),
    /// Already encoded: the type and the samples, timed from the start of the clip.
    Aac(Option<IMFMediaType>, Vec<IMFSample>),
}

/// Open an mp4 for writing. Finish it with `close`.
fn open(target: &Path) -> Result<IMFSinkWriter> {
    unsafe {
        let mut a = None;
        MFCreateAttributes(&mut a, 2)?;
        let a = a.unwrap();
        a.SetGUID(&MF_TRANSCODE_CONTAINERTYPE, &MFTranscodeContainerType_MPEG4)?;
        a.SetUINT32(&MF_SINK_WRITER_DISABLE_THROTTLING, 1)?;
        MFCreateSinkWriterFromURL(&HSTRING::from(target.with_extension("tmp").as_path()), None, &a)
    }
}

/// The file only gets its real name once everything is right, so half a clip never exists.
fn finish(w: IMFSinkWriter, target: &Path) -> Result<()> {
    unsafe { w.Finalize()? };
    drop(w);
    let tmp = target.with_extension("tmp");
    let d = std::fs::read(&tmp);
    _ = std::fs::remove_file(&tmp);
    std::fs::write(target, moov_first(d?))?;
    Ok(())
}

fn audio_type(kind: &GUID, bytes_per_sec: u32) -> Result<IMFMediaType> {
    unsafe {
        let t = MFCreateMediaType()?;
        t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
        t.SetGUID(&MF_MT_SUBTYPE, kind)?;
        t.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, HZ as u32)?;
        t.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 2)?;
        t.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
        t.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, bytes_per_sec)?;
        Ok(t)
    }
}

pub fn write(target: &Path, g: &Snapshot, audio: Audio) -> Result<()> {
    unsafe {
        let w = open(target)?;
        let v = MFCreateMediaType()?;
        v.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        v.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)?;
        video_attributes(&v, g.format)?;
        v.SetBlob(&MF_MT_MPEG_SEQUENCE_HEADER, &g.header)?;
        let video_stream = w.AddStream(&v)?;
        w.SetInputMediaType(video_stream, &v, None)?;

        let mut audio_stream = None;
        let mut samples: Vec<IMFSample> = vec![];
        match audio {
            Audio::Pcm(pcm) => {
                let raw = audio_type(&MFAudioFormat_PCM, HZ as u32 * 4)?;
                raw.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, 4)?;
                let s = w.AddStream(&audio_type(&MFAudioFormat_AAC, AUDIO_BPS / 8)?)?;
                w.SetInputMediaType(s, &raw, None)?;
                audio_stream = Some(s);
                for (n, block) in pcm.chunks(HZ as usize / 10 * 2).enumerate() {
                    let bytes = std::slice::from_raw_parts(block.as_ptr() as *const u8, size_of_val(block));
                    samples.push(sample(bytes, n as i64 * SEC / 10, block.len() as i64 / 2 * SEC / HZ)?);
                }
            }
            Audio::Aac(Some(t), encoded) => {
                let s = w.AddStream(&t)?;
                w.SetInputMediaType(s, &t, None)?;
                audio_stream = Some(s);
                samples = encoded;
            }
            Audio::Aac(None, _) => {}
        }
        w.BeginWriting()?;

        let begin = g.packets[0].time;
        let mut samples = samples.into_iter().peekable();
        for (i, p) in g.packets.iter().enumerate() {
            let t = p.time - begin;
            // Keep the audio just ahead of the picture, otherwise Windows holds everything in memory.
            while let Some(s) = samples.next_if(|s| s.GetSampleTime().unwrap_or(0) <= t) {
                w.WriteSample(audio_stream.unwrap_or(0), &s)?;
            }
            let duration = g.packets.get(i + 1).map_or(g.format.slot(), |v| v.time - p.time);
            let s = sample(&p.data, t, duration)?;
            s.SetUINT32(&MFSampleExtension_CleanPoint, p.keyframe as u32)?;
            w.WriteSample(video_stream, &s)?;
        }
        for s in samples {
            w.WriteSample(audio_stream.unwrap_or(0), &s)?;
        }
        finish(w, target)
    }
}

/// Put the table of contents (moov) before the picture (mdat), so a clip starts playing right away
/// in Discord. Windows has an option for this, but on this build it produces broken files.
fn moov_first(d: Vec<u8>) -> Vec<u8> {
    let boxes = |from: usize, to: usize| {
        let mut out = vec![];
        let mut i = from;
        while i + 8 <= to {
            let mut n = u32::from_be_bytes(d[i..i + 4].try_into().unwrap()) as usize;
            if n == 1 && i + 16 <= to {
                n = u64::from_be_bytes(d[i + 8..i + 16].try_into().unwrap()) as usize;
            }
            if n < 8 || i + n > to {
                return None;
            }
            out.push((<[u8; 4]>::try_from(&d[i + 4..i + 8]).unwrap(), i, n));
            i += n;
        }
        Some(out)
    };
    let Some(top) = boxes(0, d.len()) else { return d };
    let seek = |s: &[u8; 4]| top.iter().find(|v| &v.0 == s).copied();
    let (Some((_, m, mn)), Some((_, data, _))) = (seek(b"moov"), seek(b"mdat")) else { return d };
    if m < data {
        return d;
    }
    // The moov moves in front of the data, so every address in it shifts by exactly its length.
    let mut moov = d[m..m + mn].to_vec();
    let mut open = vec![(m + 8, m + mn)];
    while let Some((from, to)) = open.pop() {
        let Some(inner) = boxes(from, to) else { return d };
        for (kind, i, n) in inner {
            match &kind {
                b"trak" | b"mdia" | b"minf" | b"stbl" => open.push((i + 8, i + n)),
                b"stco" | b"co64" => {
                    let width = if &kind == b"stco" { 4 } else { 8 };
                    for rect in moov[i - m + 16..i - m + n].chunks_exact_mut(width) {
                        let old = rect.iter().fold(0u64, |a, b| a << 8 | *b as u64);
                        rect.copy_from_slice(&(old + mn as u64).to_be_bytes()[8 - width..]);
                    }
                }
                _ => {}
            }
        }
    }
    [&d[..data], &moov, &d[data..m], &d[m + mn..]].concat()
}

#[cfg(test)]
mod test {
    use super::*;
    fn at(height: u32, fps: u32, max_mb: f64) -> Forecast {
        forecast(max_mb, 30, Format { width: height * 16 / 9, height, fps, bitrate: 0 })
    }
    #[test]
    fn free_discord_wants_720p_or_30_frames() {
        assert!(!at(720, 60, 20.0).blurry);
        assert!(!at(1080, 30, 20.0).blurry);
        assert!(at(1080, 60, 20.0).blurry);
        assert!(!at(1080, 60, 50.0).blurry);
        assert!(at(720, 60, 20.0).mb <= 20.0);
    }
    #[test]
    fn warns_only_when_free_is_too_small() {
        assert_eq!(needs_nitro(19.9), None);
        assert_eq!(needs_nitro(at(1080, 60, 50.0).mb), Some("Nitro Basic"));
        assert_eq!(needs_nitro(at(1080, 60, 500.0).mb), Some("Nitro"));
        assert_eq!(needs_nitro(at(720, 30, 500.0).mb), None); // small enough by itself
    }
}
