//! Shorten a clip and optionally zoom in on part of the picture.
use crate::capture::*;
use crate::clip::{AUDIO_BPS, Audio, write};
use crate::clock::SEC;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use windows::Win32::Foundation::{E_FAIL, RECT};
use windows::Win32::Graphics::Direct3D11::ID3D11Texture2D;
use windows::Win32::Graphics::Dxgi::Common::DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709;
use windows::Win32::Graphics::Gdi::HMONITOR;
use windows::Win32::Media::MediaFoundation::*;
use windows::core::*;

/// Zoom in between two moments on one spot (center of the frame, 0..1).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Zoom {
    pub from: i64,
    pub to: i64,
    pub x: f32,
    pub y: f32,
    pub strength: f32,
}

impl Zoom {
    /// The visible part (x, y, width, height) at time t. Zooming in and out is smooth.
    pub fn part(&self, t: i64) -> (f32, f32, f32, f32) {
        let ease = (SEC * 3 / 10).min((self.to - self.from) / 2).max(1) as f32;
        let k = ((t - self.from).min(self.to - t) as f32 / ease).clamp(0.0, 1.0);
        let k = k * k * (3.0 - 2.0 * k);
        self.crop(1.0 + (self.strength - 1.0) * k)
    }

    pub fn crop(&self, f: f32) -> (f32, f32, f32, f32) {
        let m = 1.0 / f.max(1.0);
        ((self.x - m / 2.0).clamp(0.0, 1.0 - m), (self.y - m / 2.0).clamp(0.0, 1.0 - m), m, m)
    }
}

/// What we need to know about a clip to be able to trim it.
pub struct Info {
    pub duration: i64,
    pub width: u32,
    pub height: u32,
    /// A cut can start here without encoding again (roughly every second).
    pub keyframes: Vec<i64>,
    /// Time and size in bytes of every frame.
    pub frames: Vec<(i64, usize)>,
}

impl Info {
    /// How many MB the part between `from` and `to` will be.
    pub fn mb(&self, from: i64, to: i64, zoomed: bool, max_mb: f64) -> f64 {
        let video = if zoomed {
            let sec = (to - from) as f64 / SEC as f64;
            zoom_bitrate(self.pixels_per_second(), to - from, max_mb) as f64 / 8.0 * sec
        } else {
            self.frames.iter().filter(|f| f.0 >= from && f.0 < to).map(|f| f.1 as f64).sum()
        };
        (video + (to - from) as f64 / SEC as f64 * AUDIO_BPS as f64 / 8.0) / 1e6
    }

    fn pixels_per_second(&self) -> f64 {
        self.width as f64 * self.height as f64 * average_fps(self.frames.len(), self.duration) as f64
    }
}

fn average_fps(frames: usize, duration: i64) -> u32 {
    ((frames as f64 * SEC as f64 / duration.max(1) as f64).round() as u32).clamp(1, 240)
}

/// A short cut can use more space per second, so encoding again costs hardly any sharpness.
fn zoom_bitrate(pixels_per_second: f64, duration: i64, max_mb: f64) -> u32 {
    let sec = duration.max(SEC / 2) as f64 / SEC as f64;
    let budget = max_mb * 1e6 * 8.0 * 0.92 / sec - AUDIO_BPS as f64;
    budget.min(pixels_per_second * 0.16).max(300_000.0) as u32
}

struct Content {
    /// Size and frame rate; the bitrate follows from the part that gets saved.
    format: Format,
    duration: i64,
    frames: Vec<Arc<Packet>>,
    header: Vec<u8>,
    audio_type: Option<IMFMediaType>,
    audio: Vec<IMFSample>,
}

/// Read the whole clip, still compressed (a few dozen MB at most).
fn load(source: &Path) -> Result<Content> {
    unsafe {
        let r = MFCreateSourceReaderFromURL(&HSTRING::from(source), None)?;
        let mut out =
            Content { format: Format::default(), duration: 0, frames: vec![], header: vec![], audio_type: None, audio: vec![] };
        for i in 0..8 {
            let Ok(t) = r.GetNativeMediaType(i, 0) else { break };
            let kind = t.GetGUID(&MF_MT_MAJOR_TYPE)?;
            let is_video = kind == MFMediaType_Video && out.frames.is_empty();
            if !is_video && (kind != MFMediaType_Audio || out.audio_type.is_some()) {
                continue;
            }
            r.SetStreamSelection(i, true)?;
            r.SetCurrentMediaType(i, None, &t)?;
            if is_video {
                if t.GetGUID(&MF_MT_SUBTYPE)? != MFVideoFormat_H264 {
                    return Err(Error::new(E_FAIL, "this video was not made by Clipper"));
                }
                let m = t.GetUINT64(&MF_MT_FRAME_SIZE)?;
                (out.format.width, out.format.height) = ((m >> 32) as u32, m as u32);
                let n = t.GetBlobSize(&MF_MT_MPEG_SEQUENCE_HEADER).unwrap_or(0);
                out.header = vec![0; n as usize];
                if n > 0 {
                    t.GetBlob(&MF_MT_MPEG_SEQUENCE_HEADER, &mut out.header, None)?;
                }
            } else {
                out.audio_type = Some(t);
            }
            loop {
                let (mut flags, mut s) = (0, None);
                r.ReadSample(i, 0, None, Some(&mut flags), None, Some(&mut s))?;
                if let Some(s) = s {
                    if is_video {
                        let b = s.ConvertToContiguousBuffer()?;
                        let (mut p, mut n) = (std::ptr::null_mut(), 0);
                        b.Lock(&mut p, None, Some(&mut n))?;
                        let data = std::slice::from_raw_parts(p, n as usize).to_vec();
                        b.Unlock()?;
                        let keyframe = s.GetUINT32(&MFSampleExtension_CleanPoint).unwrap_or(0) != 0;
                        out.frames.push(Arc::new(Packet { time: s.GetSampleTime()?, keyframe, data }));
                    } else {
                        out.audio.push(s);
                    }
                }
                if flags & (MF_SOURCE_READERF_ENDOFSTREAM.0 | MF_SOURCE_READERF_ERROR.0) as u32 != 0 {
                    break;
                }
            }
            r.SetStreamSelection(i, false)?;
        }
        let (Some(first), Some(last)) = (out.frames.first(), out.frames.last()) else {
            return Err(Error::new(E_FAIL, "no picture in this file"));
        };
        // The last frame lasts as long as the others do on average.
        let gaps = (out.frames.len() as i64 - 1).max(1);
        out.duration = last.time + ((last.time - first.time) / gaps).clamp(SEC / 240, SEC / 10);
        out.format.fps = average_fps(out.frames.len(), out.duration);
        Ok(out)
    }
}

pub fn info(source: &Path) -> Result<Info> {
    let d = load(source)?;
    Ok(Info {
        duration: d.duration,
        width: d.format.width,
        height: d.format.height,
        keyframes: d.frames.iter().filter(|p| p.keyframe).map(|p| p.time).collect(),
        frames: d.frames.iter().map(|p| (p.time, p.data.len())).collect(),
    })
}

/// Save the part between `from` and `to`. Without zoom this is a lossless cut;
/// with zoom the picture is encoded again.
pub fn save(source: &Path, target: &Path, from: i64, to: i64, zoom: Option<Zoom>, max_mb: f64, mon: HMONITOR) -> Result<()> {
    let d = load(source)?;
    let begin = d.frames.iter().filter(|p| p.keyframe && p.time <= from + SEC / 50).map(|p| p.time).max().unwrap_or(0);
    let zoom = zoom.filter(|z| z.to > begin && z.from < to);
    let snapshot = match zoom {
        None => {
            let packets: Vec<_> = d.frames.into_iter().filter(|p| p.time >= begin && p.time < to).collect();
            let bytes: usize = packets.iter().map(|p| p.data.len()).sum();
            let bitrate = (bytes as i64 * 8 * SEC / (to - begin).max(1)) as u32;
            Snapshot { packets, format: Format { bitrate, ..d.format }, header: d.header }
        }
        Some(z) => zoom_in(source, d.format, begin, to, z, max_mb, mon)?,
    };
    // Audio from the same moment as the first frame.
    let mut audio = vec![];
    for s in d.audio {
        let t = unsafe { s.GetSampleTime()? };
        if t >= begin && t < to {
            unsafe { s.SetSampleTime(t - begin)? };
            audio.push(s);
        }
    }
    write(target, &snapshot, Audio::Aac(d.audio_type, audio))
}

/// Decode, enlarge the crop and encode again, all on the GPU.
fn zoom_in(source: &Path, format: Format, begin: i64, to: i64, z: Zoom, max_mb: f64, mon: HMONITOR) -> Result<Snapshot> {
    unsafe {
        let gpu = gpu_for(mon)?;
        let (d3d, manager) = gpu_device(&gpu)?;
        let mut a = None;
        MFCreateAttributes(&mut a, 2)?;
        let a = a.unwrap();
        a.SetUnknown(&MF_SOURCE_READER_D3D_MANAGER, &manager)?;
        a.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1)?;
        let r = MFCreateSourceReaderFromURL(&HSTRING::from(source), &a)?;
        const VIDEO: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
        r.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)?;
        r.SetStreamSelection(VIDEO, true)?;
        let t = MFCreateMediaType()?;
        t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        t.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
        r.SetCurrentMediaType(VIDEO, None, &t)?;

        let format = Format { bitrate: zoom_bitrate(format.pixels_per_second(), to - begin, max_mb), ..format };
        let size = (format.width, format.height);
        let mut c = Codec::new(&manager, gpu.GetDesc1()?.AdapterLuid, format)?;
        let s = Scaler::new(&d3d, (size.0 as i32, size.1 as i32), size, DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709)?;
        let mut out: Vec<Arc<Packet>> = vec![];
        let patience = |n: &mut u32| -> Result<()> {
            *n += 1;
            std::thread::sleep(Duration::from_millis(1));
            if *n > 5000 { Err(Error::new(E_FAIL, "the encoder does not respond")) } else { Ok(()) }
        };
        loop {
            let (mut flags, mut time, mut sample) = (0, 0, None);
            r.ReadSample(VIDEO, 0, None, Some(&mut flags), Some(&mut time), Some(&mut sample))?;
            if flags & (MF_SOURCE_READERF_ENDOFSTREAM.0 | MF_SOURCE_READERF_ERROR.0) as u32 != 0 || time >= to {
                break;
            }
            let Some(m) = sample.filter(|_| time >= begin) else { continue };
            let mut n = 0;
            let slot = loop {
                c.pump(&mut |p| out.push(Arc::new(p)))?;
                if c.credit > 0
                    && let Ok(b) = c.slots.AllocateSample()
                {
                    break b;
                }
                patience(&mut n)?;
            };
            let texture = |s: &IMFSample| -> Result<(ID3D11Texture2D, u32)> {
                let b: IMFDXGIBuffer = s.GetBufferByIndex(0)?.cast()?;
                let mut p = std::ptr::null_mut();
                b.GetResource(&ID3D11Texture2D::IID, &mut p)?;
                Ok((ID3D11Texture2D::from_raw(p), b.GetSubresourceIndex()?))
            };
            let ((from, from_layer), (dest, dest_layer)) = (texture(&m)?, texture(&slot)?);
            let (x, y, w, h) = z.part(time);
            let (full_w, full_h) = (size.0 as f32, size.1 as f32);
            s.set_crop(RECT {
                left: (x * full_w) as i32,
                top: (y * full_h) as i32,
                right: ((x + w) * full_w).round() as i32,
                bottom: ((y + h) * full_h).round() as i32,
            });
            s.convert((&from, from_layer), &dest, dest_layer)?;
            slot.SetSampleTime(time - begin)?;
            slot.SetSampleDuration(format.slot())?;
            c.mft.ProcessInput(0, &slot, 0)?;
            c.credit -= 1;
        }
        c.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0)?;
        c.mft.ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0)?;
        let mut n = 0;
        while !c.drained {
            c.pump(&mut |p| out.push(Arc::new(p)))?;
            patience(&mut n)?;
        }
        let header = out.iter().find(|p| p.keyframe).map(|p| parameter_sets(&p.data)).unwrap_or_default();
        if out.is_empty() || header.is_empty() {
            return Err(Error::new(E_FAIL, "zooming gave no picture"));
        }
        Ok(Snapshot { packets: out, format, header })
    }
}

#[cfg(test)]
mod test {
    use super::*;
    #[test]
    fn zoom_stays_in_the_picture_and_eases() {
        let z = Zoom { from: 2 * SEC, to: 4 * SEC, x: 0.95, y: 0.1, strength: 2.0 };
        assert_eq!(z.part(0), (0.0, 0.0, 1.0, 1.0));
        assert_eq!(z.part(3 * SEC), (0.5, 0.0, 0.5, 0.5));
        assert_eq!(z.part(5 * SEC), (0.0, 0.0, 1.0, 1.0));
        let half = z.part(2 * SEC + SEC * 15 / 100);
        assert!(half.2 < 1.0 && half.2 > 0.5 && half.0 + half.2 <= 1.0001);
    }
    #[test]
    fn size_of_a_cut_is_known_beforehand() {
        let frames = (0..600).map(|i| (i * SEC / 60, 10_000)).collect();
        let i = Info { duration: 10 * SEC, width: 1280, height: 720, keyframes: vec![], frames };
        assert!((i.mb(0, 10 * SEC, false, 20.0) - 6.2).abs() < 0.01);
        assert!((i.mb(0, 5 * SEC, false, 20.0) - 3.1).abs() < 0.01);
        // Zoomed in it is encoded again, but never past the limit.
        assert!(i.mb(0, 10 * SEC, true, 5.0) <= 5.0);
        assert!((i.mb(0, 10 * SEC, true, 500.0) - 11.26).abs() < 0.01);
    }
}
