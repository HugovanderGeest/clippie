//! Shorten a clip. Optionally zoom in on part of the picture, play a moment in slow motion or make
//! one of the sounds louder.
use crate::capture::*;
use crate::clip::{AUDIO_BPS, Audio, Layer, MIX, write};
use crate::clock::SEC;
use crate::{mixer, mp4};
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

/// Slow motion between two moments: everything there takes this many times as long.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Slow {
    pub from: i64,
    pub to: i64,
    pub times: i64,
}

impl Slow {
    /// How much later the moment t comes, because of the slow part before it.
    pub fn delay(&self, t: i64) -> i64 {
        (t.clamp(self.from, self.to) - self.from) * (self.times - 1)
    }

    pub fn speed(&self, t: i64) -> f64 {
        if t >= self.from && t < self.to { 1.0 / self.times as f64 } else { 1.0 }
    }
}

/// Everything you can change about a clip.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Edit {
    pub from: i64,
    pub to: i64,
    pub zoom: Option<Zoom>,
    pub slow: Option<Slow>,
    /// How loud each sound is; 1 is how it was recorded.
    pub volumes: Vec<f32>,
}

impl Edit {
    /// How long the result is.
    pub fn duration(&self) -> i64 {
        self.to - self.from + self.slow.map_or(0, |s| s.delay(self.to) - s.delay(self.from))
    }

    /// Does the sound have to be made again?
    fn new_sound(&self) -> bool {
        self.slow.is_some() || self.volumes.iter().any(|v| *v != 1.0)
    }

    /// Is the result anything else than this whole clip of `duration`?
    pub fn changes(&self, duration: i64) -> bool {
        self.from > 0 || self.to < duration || self.zoom.is_some() || self.new_sound()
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
    /// How many MB the result will be.
    pub fn mb(&self, e: &Edit, max_mb: f64) -> f64 {
        let seconds = |t: i64| t as f64 / SEC as f64;
        let sound = seconds(e.duration()) * AUDIO_BPS as f64 / 8.0;
        let video = if e.zoom.is_some() {
            let length = e.to - e.from;
            zoom_bitrate(self.pixels_per_second(), length, max_mb * 1e6 - sound) as f64 / 8.0 * seconds(length)
        } else {
            self.frames.iter().filter(|f| f.0 >= e.from && f.0 < e.to).map(|f| f.1 as f64).sum()
        };
        (video + sound) / 1e6
    }

    fn pixels_per_second(&self) -> f64 {
        self.width as f64 * self.height as f64 * average_fps(self.frames.len(), self.duration) as f64
    }
}

fn average_fps(frames: usize, duration: i64) -> u32 {
    ((frames as f64 * SEC as f64 / duration.max(1) as f64).round() as u32).clamp(1, 240)
}

/// A short cut can use more space per second, so encoding again costs hardly any sharpness. The
/// picture has to fit in this many bytes.
fn zoom_bitrate(pixels_per_second: f64, duration: i64, bytes: f64) -> u32 {
    let sec = duration.max(SEC / 2) as f64 / SEC as f64;
    let budget = bytes * 8.0 * 0.92 / sec;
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
            // Of the sounds Windows only picks the one that everyone hears.
            let is_main = kind == MFMediaType_Audio && out.audio_type.is_none() && r.GetStreamSelection(i)?.as_bool();
            if !is_video && !is_main {
                continue;
            }
            r.SetStreamSelection(i, true)?;
            r.SetCurrentMediaType(i, None, &t)?;
            if is_video {
                if t.GetGUID(&MF_MT_SUBTYPE)? != MFVideoFormat_H264 {
                    return Err(Error::new(E_FAIL, "this video was not made by Clippie"));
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

/// Save the result. Shortening and slow motion leave the picture as it is, so they lose nothing; only
/// with zoom it is encoded again.
pub fn save(source: &Path, target: &Path, e: &Edit, max_mb: f64, mon: HMONITOR) -> Result<()> {
    let d = load(source)?;
    let to = e.to;
    let begin = d.frames.iter().filter(|p| p.keyframe && p.time <= e.from + SEC / 50).map(|p| p.time).max().unwrap_or(0);
    let mut snapshot = match e.zoom.filter(|z| z.to > begin && z.from < to) {
        None => {
            let packets: Vec<_> = d.frames.into_iter().filter(|p| p.time >= begin && p.time < to).collect();
            let bytes: usize = packets.iter().map(|p| p.data.len()).sum();
            let bitrate = (bytes as i64 * 8 * SEC / (to - begin).max(1)) as u32;
            Snapshot { packets, format: Format { bitrate, ..d.format }, header: d.header }
        }
        Some(z) => {
            let sound = Edit { from: begin, ..e.clone() }.duration() as f64 / SEC as f64 * AUDIO_BPS as f64 / 8.0;
            zoom_in(source, d.format, begin, to, z, max_mb * 1e6 - sound, mon)?
        }
    };
    if let Some(s) = e.slow {
        for p in &mut snapshot.packets {
            let p = Arc::make_mut(p);
            p.time += s.delay(p.time);
        }
    }
    let audio = if e.new_sound() {
        let voices = mixer::voices(source)?;
        let name = if let [one] = &voices[..] { one.name.clone() } else { MIX.into() };
        let pcm = mixer::render(&voices, &e.volumes, e.slow, begin, to);
        let layer = Layer { name, bps: AUDIO_BPS, pcm };
        Audio::Pcm(if voices.is_empty() { vec![] } else { vec![layer] })
    } else {
        // Audio from the same moment as the first frame.
        let mut audio = vec![];
        for s in d.audio {
            let t = unsafe { s.GetSampleTime()? };
            if t >= begin && t < to {
                unsafe { s.SetSampleTime(t - begin)? };
                audio.push(s);
            }
        }
        let name = mp4::sounds(source)?.into_iter().next().map_or(MIX.into(), |s| s.1);
        Audio::Aac(name, d.audio_type, audio)
    };
    write(target, &snapshot, audio)
}

/// Decode, enlarge the crop and encode again, all on the GPU.
fn zoom_in(source: &Path, format: Format, begin: i64, to: i64, z: Zoom, bytes: f64, mon: HMONITOR) -> Result<Snapshot> {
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

        let format = Format { bitrate: zoom_bitrate(format.pixels_per_second(), to - begin, bytes), ..format };
        let size = (format.width, format.height);
        let mut c = Codec::new(&manager, gpu.GetDesc1()?.AdapterLuid, format)?;
        let s = Scaler::new(&d3d, (size.0 as i32, size.1 as i32), size, DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709)?;
        let mut out: Vec<Arc<Packet>> = vec![];
        // The encoder counts from zero, but we want to know which moment of the clip it is.
        let packet = |p: Packet| Arc::new(Packet { time: p.time + begin, ..p });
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
                c.pump(&mut |p| out.push(packet(p)))?;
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
            c.pump(&mut |p| out.push(packet(p)))?;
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
        let all = Edit { to: 10 * SEC, ..Default::default() };
        assert!((i.mb(&all, 20.0) - 6.2).abs() < 0.01);
        assert!((i.mb(&Edit { to: 5 * SEC, ..all.clone() }, 20.0) - 3.1).abs() < 0.01);
        // In slow motion there is more sound, but the picture is the same.
        let slow = Some(Slow { from: 0, to: 10 * SEC, times: 2 });
        assert!((i.mb(&Edit { slow, ..all.clone() }, 20.0) - 6.4).abs() < 0.01);
        // Zoomed in it is encoded again, but never past the limit.
        let zoom = Edit { zoom: Some(Zoom { from: 0, to: SEC, x: 0.5, y: 0.5, strength: 2.0 }), ..all };
        assert!(i.mb(&zoom, 5.0) <= 5.0 && i.mb(&Edit { slow, ..zoom.clone() }, 5.0) <= 5.0);
        assert!((i.mb(&zoom, 500.0) - 11.26).abs() < 0.01);
    }
    #[test]
    fn slow_motion_makes_a_clip_longer() {
        let s = Slow { from: 2 * SEC, to: 3 * SEC, times: 4 };
        assert_eq!([0, 2 * SEC, 5 * SEC / 2, 3 * SEC, 9 * SEC].map(|t| s.delay(t) * 10 / SEC), [0, 0, 15, 30, 30]);
        assert_eq!((s.speed(0), s.speed(2 * SEC), s.speed(3 * SEC)), (1.0, 0.25, 1.0));
        let e = Edit { from: SEC, to: 4 * SEC, slow: Some(s), ..Default::default() };
        assert_eq!(e.duration(), 6 * SEC);
    }
    #[test]
    fn knows_when_nothing_changed() {
        let e = Edit { to: SEC, volumes: vec![1.0, 1.0], ..Default::default() };
        assert!(!e.changes(SEC) && e.changes(2 * SEC));
        assert!(Edit { volumes: vec![1.0, 0.0], ..e.clone() }.changes(SEC));
        assert!(Edit { slow: Some(Slow { from: 0, to: SEC, times: 2 }), ..e }.changes(SEC));
    }
}
