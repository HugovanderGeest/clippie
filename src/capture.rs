//! Record video: Windows Graphics Capture -> scale down on the GPU -> hardware encoder -> RAM.
//!
//! No picture ever passes through the CPU and nothing is loaded into the game, so an anti-cheat
//! has nothing to complain about either.
use crate::clock::{MS, SEC, now};
use crate::convert::Converter;
use crate::hdr;
use crate::window::screen_of;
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
use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowRect, IsIconic};
use windows::core::*;

/// What the video looks like: size, frame rate and bits per second.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Format {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate: u32,
}

impl Format {
    /// How long one frame lasts.
    pub fn slot(&self) -> i64 {
        SEC / self.fps.max(1) as i64
    }

    pub fn pixels_per_second(&self) -> f64 {
        self.width as f64 * self.height as f64 * self.fps as f64
    }

    /// You can't see more than 0.12 bits per pixel, so a small picture does not need the whole budget.
    pub fn with_budget(self, bitrate: u32) -> Self {
        Self { bitrate: bitrate.min((self.pixels_per_second() * 0.12) as u32), ..self }
    }
}

/// One compressed frame.
#[derive(Clone)]
pub struct Packet {
    pub time: i64,
    pub keyframe: bool,
    pub data: Vec<u8>,
}

/// The last seconds of compressed video, in RAM.
#[derive(Default)]
pub struct Buffer {
    q: VecDeque<Arc<Packet>>,
    pub format: Format,
    /// SPS and PPS: without these a player does not know how to read the video.
    pub header: Vec<u8>,
}

/// A copy of the buffer at one moment, ready to be written.
pub struct Snapshot {
    pub packets: Vec<Arc<Packet>>,
    pub format: Format,
    pub header: Vec<u8>,
}

impl Buffer {
    fn restart(&mut self, format: Format) {
        *self = Self { format, ..Default::default() };
    }

    fn push(&mut self, p: Packet, length: i64) {
        if p.keyframe {
            if self.header.is_empty() {
                self.header = parameter_sets(&p.data);
            }
            // Drop a whole block once the block after it is old enough to start with.
            while let Some(i) = self.q.iter().skip(1).position(|x| x.keyframe).map(|i| i + 1) {
                if self.q[i].time > p.time - length {
                    break;
                }
                self.q.drain(..i);
            }
        }
        if p.keyframe || !self.q.is_empty() {
            self.q.push_back(Arc::new(p));
        }
    }

    /// Everything since `from`, but never more than `max_bytes`: then the clip starts a bit later.
    pub fn grab(&self, from: i64, max_bytes: usize) -> Snapshot {
        let mut begin = self.q.iter().rposition(|p| p.keyframe && p.time <= from).unwrap_or(0);
        let mut sum: usize = self.q.iter().skip(begin).map(|p| p.data.len()).sum();
        while sum > max_bytes
            && let Some(n) = self.q.iter().skip(begin + 1).position(|p| p.keyframe)
        {
            sum -= self.q.iter().skip(begin).take(n + 1).map(|p| p.data.len()).sum::<usize>();
            begin += n + 1;
        }
        Snapshot { packets: self.q.iter().skip(begin).cloned().collect(), format: self.format, header: self.header.clone() }
    }

    pub fn bytes(&self) -> usize {
        self.q.iter().map(|p| p.data.len()).sum()
    }
    pub fn count(&self) -> usize {
        self.q.len()
    }
}

/// Take SPS (7) and PPS (8) out of an H.264 keyframe.
pub(crate) fn parameter_sets(d: &[u8]) -> Vec<u8> {
    let starts: Vec<usize> = (0..d.len().saturating_sub(3)).filter(|&i| d[i..i + 3] == [0, 0, 1]).collect();
    let mut out = vec![];
    for (n, &s) in starts.iter().enumerate() {
        let mut end = starts.get(n + 1).copied().unwrap_or(d.len());
        if matches!(d[s + 3] & 31, 7 | 8) {
            while end > s + 4 && d[end - 1] == 0 {
                end -= 1;
            }
            out.extend([0, 0, 0, 1]);
            out.extend(&d[s + 3..end]);
        }
    }
    out
}

/// At most this many lines, in the shape of the game (so 3440x1440 becomes 1720x720).
pub fn target_size(w: i32, h: i32, max_height: u32) -> (u32, u32) {
    let (w, h) = (w.max(2) as u32, h.max(2) as u32);
    let height = h.min(max_height) & !1;
    (((w * height + h / 2) / h).min(3840) & !1, height)
}

/// Which part of a texture we may read. Right after a switch between window and fullscreen Windows
/// can still hand out a frame in the old, smaller size. Read too far there and the recording stops.
fn visible(content: SizeInt32, texture: (u32, u32)) -> (i32, i32) {
    (content.Width.min(texture.0 as i32), content.Height.min(texture.1 as i32))
}

fn u32x2(a: u32, b: u32) -> u64 {
    (a as u64) << 32 | b as u64
}

pub(crate) struct Codec {
    pub mft: IMFTransform,
    event: IMFMediaEventGenerator,
    pub slots: IMFVideoSampleAllocatorEx,
    format: Format,
    /// How many frames the encoder wants right now.
    pub credit: u32,
    pub drained: bool,
    brings_samples: bool,
}

impl Codec {
    pub fn new(manager: &IMFDXGIDeviceManager, luid: LUID, format: Format) -> Result<Self> {
        unsafe {
            // Find the encoder on the same GPU as the picture.
            let mut a = None;
            MFCreateAttributes(&mut a, 1)?;
            let a = a.unwrap();
            a.SetBlob(&MFT_ENUM_ADAPTER_LUID, std::slice::from_raw_parts(&luid as *const _ as *const u8, 8))?;
            let kind = |g| MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: g };
            let (mut list, mut n) = (std::ptr::null_mut(), 0);
            MFTEnum2(
                MFT_CATEGORY_VIDEO_ENCODER,
                MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER,
                Some(&kind(MFVideoFormat_NV12)),
                Some(&kind(MFVideoFormat_H264)),
                &a,
                &mut list,
                &mut n,
            )?;
            let mut found: Vec<IMFActivate> = vec![];
            for i in 0..n as usize {
                found.extend((*list.add(i)).take());
            }
            CoTaskMemFree(Some(list as *const c_void));
            let first = found.first().ok_or_else(|| Error::new(E_FAIL, "no hardware encoder on this GPU"))?;
            let mft: IMFTransform = first.ActivateObject()?;
            mft.GetAttributes()?.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1)?;
            mft.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, manager.as_raw() as usize)?;

            if let Ok(c) = mft.cast::<ICodecAPI>() {
                // Not every encoder knows every setting; we skip what it does not know.
                _ = c.SetValue(&CODECAPI_AVEncCommonRateControlMode, &VARIANT::from(eAVEncCommonRateControlMode_CBR.0 as u32));
                _ = c.SetValue(&CODECAPI_AVEncCommonMeanBitRate, &VARIANT::from(format.bitrate));
                _ = c.SetValue(&CODECAPI_AVEncCommonMaxBitRate, &VARIANT::from(format.bitrate));
                _ = c.SetValue(&CODECAPI_AVEncMPVGOPSize, &VARIANT::from(format.fps));
                _ = c.SetValue(&CODECAPI_AVEncMPVDefaultBPictureCount, &VARIANT::from(0u32));
                _ = c.SetValue(&CODECAPI_AVLowLatencyMode, &VARIANT::from(true));
            }
            let media = |g: &GUID| -> Result<IMFMediaType> {
                let t = MFCreateMediaType()?;
                t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
                t.SetGUID(&MF_MT_SUBTYPE, g)?;
                video_attributes(&t, format)?;
                Ok(t)
            };
            let out = media(&MFVideoFormat_H264)?;
            out.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_High.0 as u32)?;
            mft.SetOutputType(0, &out, 0)?;
            let inn = media(&MFVideoFormat_NV12)?;
            mft.SetInputType(0, &inn, 0)?;

            // Reusable textures; the encoder hands them back by itself.
            let mut p = std::ptr::null_mut();
            MFCreateVideoSampleAllocatorEx(&IMFVideoSampleAllocatorEx::IID, &mut p)?;
            let slots = IMFVideoSampleAllocatorEx::from_raw(p);
            slots.SetDirectXManager(manager)?;
            let mut a = None;
            MFCreateAttributes(&mut a, 1)?;
            let a = a.unwrap();
            a.SetUINT32(&MF_SA_D3D11_BINDFLAGS, D3D11_BIND_RENDER_TARGET.0 as u32 | D3D11_BIND_VIDEO_ENCODER.0 as u32)?;
            if slots.InitializeSampleAllocatorEx(4, 10, &a, &inn).is_err() {
                a.SetUINT32(&MF_SA_D3D11_BINDFLAGS, D3D11_BIND_RENDER_TARGET.0 as u32)?;
                slots.InitializeSampleAllocatorEx(4, 10, &a, &inn)?;
            }

            let flags = mft.GetOutputStreamInfo(0)?.dwFlags;
            let brings_samples = flags & MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32 != 0;
            mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
            Ok(Self { event: mft.cast()?, mft, slots, format, credit: 0, drained: false, brings_samples })
        }
    }

    /// Handle whatever the encoder has to report.
    pub fn pump(&mut self, out: &mut dyn FnMut(Packet)) -> Result<()> {
        loop {
            let g = match unsafe { self.event.GetEvent(MF_EVENT_FLAG_NO_WAIT) } {
                Ok(g) => g,
                Err(e) if e.code() == MF_E_NO_EVENTS_AVAILABLE => return Ok(()),
                Err(e) => return Err(e),
            };
            unsafe { g.GetStatus()?.ok()? };
            #[allow(non_upper_case_globals)] // that is what Windows calls them
            match MF_EVENT_TYPE(unsafe { g.GetType()? } as _) {
                METransformNeedInput => self.credit += 1,
                METransformHaveOutput => {
                    if let Some(p) = self.take_output()? {
                        out(p);
                    }
                }
                METransformDrainComplete => self.drained = true,
                _ => {}
            }
        }
    }

    fn take_output(&mut self) -> Result<Option<Packet>> {
        unsafe {
            let mut out = [MFT_OUTPUT_DATA_BUFFER::default()];
            if !self.brings_samples {
                let s = MFCreateSample()?;
                s.AddBuffer(&MFCreateMemoryBuffer(self.mft.GetOutputStreamInfo(0)?.cbSize.max(1 << 20))?)?;
                out[0].pSample = ManuallyDrop::new(Some(s));
            }
            let mut status = 0;
            let r = self.mft.ProcessOutput(0, &mut out, &mut status);
            let s = ManuallyDrop::take(&mut out[0].pSample);
            drop(ManuallyDrop::take(&mut out[0].pEvents));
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
            Ok(Some(Packet {
                time: s.GetSampleTime()?,
                keyframe: s.GetUINT32(&MFSampleExtension_CleanPoint).unwrap_or(0) != 0,
                data,
            }))
        }
    }
}

/// Put size, frame rate and color (normal SDR colors, BT.709) on a media type.
pub fn video_attributes(t: &IMFMediaType, f: Format) -> Result<()> {
    unsafe {
        t.SetUINT64(&MF_MT_FRAME_SIZE, u32x2(f.width, f.height))?;
        t.SetUINT64(&MF_MT_FRAME_RATE, u32x2(f.fps, 1))?;
        t.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, u32x2(1, 1))?;
        t.SetUINT32(&MF_MT_AVG_BITRATE, f.bitrate)?;
        t.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        t.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0 as u32)?;
        t.SetUINT32(&MF_MT_VIDEO_PRIMARIES, MFVideoPrimaries_BT709.0 as u32)?;
        t.SetUINT32(&MF_MT_TRANSFER_FUNCTION, MFVideoTransFunc_709.0 as u32)?;
        t.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0 as u32)
    }
}

/// Cuts a part out of a finished video and makes it as big as the whole, on the GPU.
pub(crate) struct Zoomer {
    dev: ID3D11VideoDevice,
    ctx: ID3D11VideoContext1,
    views: ID3D11VideoProcessorEnumerator,
    vp: ID3D11VideoProcessor,
}

impl Zoomer {
    pub fn new(d3d: &ID3D11Device, (width, height): (u32, u32)) -> Result<Self> {
        unsafe {
            let dev: ID3D11VideoDevice = d3d.cast()?;
            let ctx: ID3D11VideoContext1 = d3d.GetImmediateContext()?.cast()?;
            let rate = DXGI_RATIONAL { Numerator: 60, Denominator: 1 };
            let views = dev.CreateVideoProcessorEnumerator(&D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
                InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
                InputFrameRate: rate,
                InputWidth: width,
                InputHeight: height,
                OutputFrameRate: rate,
                OutputWidth: width,
                OutputHeight: height,
                Usage: D3D11_VIDEO_USAGE_PLAYBACK_NORMAL,
            })?;
            let vp = dev.CreateVideoProcessor(&views, 0)?;
            // No "enhancements" by the driver: just the picture as it is.
            ctx.VideoProcessorSetStreamAutoProcessingMode(&vp, 0, false);
            ctx.VideoProcessorSetStreamFrameFormat(&vp, 0, D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE);
            ctx.VideoProcessorSetStreamColorSpace1(&vp, 0, DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709);
            ctx.VideoProcessorSetOutputColorSpace1(&vp, DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709);
            let all = RECT { left: 0, top: 0, right: width as i32, bottom: height as i32 };
            ctx.VideoProcessorSetStreamSourceRect(&vp, 0, true, Some(&all));
            ctx.VideoProcessorSetStreamDestRect(&vp, 0, true, Some(&all));
            Ok(Self { dev, ctx, views, vp })
        }
    }

    /// From now on only take this part of the picture.
    pub fn set_crop(&self, r: RECT) {
        unsafe { self.ctx.VideoProcessorSetStreamSourceRect(&self.vp, 0, true, Some(&r)) };
    }

    pub fn convert(&self, from: (&ID3D11Texture2D, u32), dest: &ID3D11Texture2D, layer: u32) -> Result<()> {
        unsafe {
            let (mut inn, mut out) = (None, None);
            let mut d =
                D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC { ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D, ..Default::default() };
            d.Anonymous.Texture2D.ArraySlice = from.1;
            self.dev.CreateVideoProcessorInputView(from.0, &self.views, &d, Some(&mut inn))?;
            let mut d = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC::default();
            let mut t = D3D11_TEXTURE2D_DESC::default();
            dest.GetDesc(&mut t);
            if t.ArraySize > 1 {
                d.ViewDimension = D3D11_VPOV_DIMENSION_TEXTURE2DARRAY;
                d.Anonymous.Texture2DArray = D3D11_TEX2D_ARRAY_VPOV { MipSlice: 0, FirstArraySlice: layer, ArraySize: 1 };
            } else {
                d.ViewDimension = D3D11_VPOV_DIMENSION_TEXTURE2D;
            }
            self.dev.CreateVideoProcessorOutputView(dest, &self.views, &d, Some(&mut out))?;
            let mut stream =
                D3D11_VIDEO_PROCESSOR_STREAM { Enable: true.into(), pInputSurface: ManuallyDrop::new(inn), ..Default::default() };
            let r = self.ctx.VideoProcessorBlt(&self.vp, out.as_ref(), 0, std::slice::from_ref(&stream));
            ManuallyDrop::drop(&mut stream.pInputSurface);
            r
        }
    }
}

/// Blends incoming frames on the GPU using the D3D11 video processor for smooth temporal motion blur.
struct MotionBlur {
    ctx: ID3D11DeviceContext,
    vdev: ID3D11VideoDevice,
    vctx: ID3D11VideoContext1,
    views: ID3D11VideoProcessorEnumerator,
    vp: ID3D11VideoProcessor,
    prev: ID3D11Texture2D,
    out: ID3D11Texture2D,
    size: (u32, u32),
    primed: bool,
    /// How much of the new frame shows through (lower = longer, smoother trails).
    blend_alpha: f32,
    level: u8,
}

impl MotionBlur {
    fn alpha_for(level: u8) -> f32 {
        match level {
            1 => 0.72,
            2 => 0.56,
            3 => 0.42,
            4 => 0.30,
            _ => 0.20,
        }
    }

    fn new(d3d: &ID3D11Device, size: (u32, u32), level: u8) -> Result<Self> {
        unsafe {
            let vdev: ID3D11VideoDevice = d3d.cast()?;
            let ctx = d3d.GetImmediateContext()?;
            let vctx: ID3D11VideoContext1 = ctx.cast()?;
            let rate = DXGI_RATIONAL { Numerator: 144, Denominator: 1 };
            let views = vdev.CreateVideoProcessorEnumerator(&D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
                InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
                InputFrameRate: rate,
                InputWidth: size.0,
                InputHeight: size.1,
                OutputFrameRate: rate,
                OutputWidth: size.0,
                OutputHeight: size.1,
                Usage: D3D11_VIDEO_USAGE_PLAYBACK_NORMAL,
            })?;
            let vp = vdev.CreateVideoProcessor(&views, 0)?;
            vctx.VideoProcessorSetStreamAutoProcessingMode(&vp, 0, false);
            vctx.VideoProcessorSetStreamAutoProcessingMode(&vp, 1, false);
            vctx.VideoProcessorSetStreamFrameFormat(&vp, 0, D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE);
            vctx.VideoProcessorSetStreamFrameFormat(&vp, 1, D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE);
            let color = DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709;
            vctx.VideoProcessorSetStreamColorSpace1(&vp, 0, color);
            vctx.VideoProcessorSetStreamColorSpace1(&vp, 1, color);
            vctx.VideoProcessorSetOutputColorSpace1(&vp, color);
            let desc = D3D11_TEXTURE2D_DESC {
                Width: size.0,
                Height: size.1,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
                ..Default::default()
            };
            let (mut prev, mut out) = (None, None);
            d3d.CreateTexture2D(&desc, None, Some(&mut prev))?;
            d3d.CreateTexture2D(&desc, None, Some(&mut out))?;
            let blend_alpha = Self::alpha_for(level);
            vctx.VideoProcessorSetStreamAlpha(&vp, 0, true, 1.0);
            vctx.VideoProcessorSetStreamAlpha(&vp, 1, true, blend_alpha);
            Ok(Self {
                ctx,
                vdev,
                vctx,
                views,
                vp,
                prev: prev.unwrap(),
                out: out.unwrap(),
                size,
                primed: false,
                blend_alpha,
                level,
            })
        }
    }

    fn set_level(&mut self, level: u8) {
        if self.level != level {
            self.level = level;
            self.blend_alpha = Self::alpha_for(level);
            unsafe {
                self.vctx.VideoProcessorSetStreamAlpha(&self.vp, 1, true, self.blend_alpha);
            }
        }
    }

    fn blend(&mut self, from: &ID3D11Texture2D) -> Result<ID3D11Texture2D> {
        unsafe {
            if !self.primed {
                self.ctx.CopyResource(&self.prev, from);
                self.primed = true;
                return Ok(self.prev.clone());
            }
            let (mut in_prev, mut in_curr, mut out_view) = (None, None, None);
            let ivd = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
                ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
                ..Default::default()
            };
            self.vdev.CreateVideoProcessorInputView(&self.prev, &self.views, &ivd, Some(&mut in_prev))?;
            self.vdev.CreateVideoProcessorInputView(from, &self.views, &ivd, Some(&mut in_curr))?;
            let ovd = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
                ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
                ..Default::default()
            };
            self.vdev.CreateVideoProcessorOutputView(&self.out, &self.views, &ovd, Some(&mut out_view))?;
            let mut streams = [
                D3D11_VIDEO_PROCESSOR_STREAM { Enable: true.into(), pInputSurface: ManuallyDrop::new(in_prev), ..Default::default() },
                D3D11_VIDEO_PROCESSOR_STREAM { Enable: true.into(), pInputSurface: ManuallyDrop::new(in_curr), ..Default::default() },
            ];
            let r = self.vctx.VideoProcessorBlt(&self.vp, out_view.as_ref(), 0, &streams);
            for s in &mut streams {
                ManuallyDrop::drop(&mut s.pInputSurface);
            }
            r?;
            std::mem::swap(&mut self.prev, &mut self.out);
            let _ = self.blend_alpha;
            Ok(self.prev.clone())
        }
    }
}

/// Lightweight local GPU frame interpolator (60 fps -> 144 fps) using D3D11 video processor blending.
struct Interpolator {
    ctx: ID3D11DeviceContext,
    vdev: ID3D11VideoDevice,
    vctx: ID3D11VideoContext1,
    views: ID3D11VideoProcessorEnumerator,
    vp: ID3D11VideoProcessor,
    prev: ID3D11Texture2D,
    out: ID3D11Texture2D,
    size: (u32, u32),
    prev_t: Option<i64>,
    next_due: i64,
    slot: i64,
}

impl Interpolator {
    fn new(d3d: &ID3D11Device, size: (u32, u32), out_fps: u32) -> Result<Self> {
        unsafe {
            let vdev: ID3D11VideoDevice = d3d.cast()?;
            let ctx = d3d.GetImmediateContext()?;
            let vctx: ID3D11VideoContext1 = ctx.cast()?;
            let rate = DXGI_RATIONAL { Numerator: out_fps, Denominator: 1 };
            let views = vdev.CreateVideoProcessorEnumerator(&D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
                InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
                InputFrameRate: DXGI_RATIONAL { Numerator: 60, Denominator: 1 },
                InputWidth: size.0,
                InputHeight: size.1,
                OutputFrameRate: rate,
                OutputWidth: size.0,
                OutputHeight: size.1,
                Usage: D3D11_VIDEO_USAGE_PLAYBACK_NORMAL,
            })?;
            let vp = vdev.CreateVideoProcessor(&views, 0)?;
            vctx.VideoProcessorSetStreamAutoProcessingMode(&vp, 0, false);
            vctx.VideoProcessorSetStreamAutoProcessingMode(&vp, 1, false);
            vctx.VideoProcessorSetStreamFrameFormat(&vp, 0, D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE);
            vctx.VideoProcessorSetStreamFrameFormat(&vp, 1, D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE);
            let color = DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709;
            vctx.VideoProcessorSetStreamColorSpace1(&vp, 0, color);
            vctx.VideoProcessorSetStreamColorSpace1(&vp, 1, color);
            vctx.VideoProcessorSetOutputColorSpace1(&vp, color);
            let desc = D3D11_TEXTURE2D_DESC {
                Width: size.0,
                Height: size.1,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
                ..Default::default()
            };
            let (mut prev, mut out) = (None, None);
            d3d.CreateTexture2D(&desc, None, Some(&mut prev))?;
            d3d.CreateTexture2D(&desc, None, Some(&mut out))?;
            Ok(Self {
                ctx,
                vdev,
                vctx,
                views,
                vp,
                prev: prev.unwrap(),
                out: out.unwrap(),
                size,
                prev_t: None,
                next_due: 0,
                slot: SEC / out_fps.max(1) as i64,
            })
        }
    }

    /// Generate interpolated frames between the previous frame and `curr` at timestamp `t`.
    fn push(&mut self, curr: &ID3D11Texture2D, t: i64) -> Result<Vec<(ID3D11Texture2D, i64)>> {
        let mut results = Vec::new();
        unsafe {
            let Some(prev_t) = self.prev_t else {
                self.ctx.CopyResource(&self.prev, curr);
                self.prev_t = Some(t);
                self.next_due = t;
                return Ok(results);
            };
            let span = (t - prev_t).max(1);
            // Guard against huge pauses (e.g. minimized window) by resetting.
            if span > SEC / 2 {
                self.ctx.CopyResource(&self.prev, curr);
                self.prev_t = Some(t);
                self.next_due = t;
                return Ok(results);
            }
            while self.next_due <= t {
                let alpha = ((self.next_due - prev_t) as f32 / span as f32).clamp(0.0, 1.0);
                self.vctx.VideoProcessorSetStreamAlpha(&self.vp, 0, true, 1.0);
                self.vctx.VideoProcessorSetStreamAlpha(&self.vp, 1, true, alpha);
                let (mut in_prev, mut in_curr, mut out_view) = (None, None, None);
                let ivd = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
                    ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
                    ..Default::default()
                };
                self.vdev.CreateVideoProcessorInputView(&self.prev, &self.views, &ivd, Some(&mut in_prev))?;
                self.vdev.CreateVideoProcessorInputView(curr, &self.views, &ivd, Some(&mut in_curr))?;
                let ovd = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
                    ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
                    ..Default::default()
                };
                self.vdev.CreateVideoProcessorOutputView(&self.out, &self.views, &ovd, Some(&mut out_view))?;
                let mut streams = [
                    D3D11_VIDEO_PROCESSOR_STREAM { Enable: true.into(), pInputSurface: ManuallyDrop::new(in_prev), ..Default::default() },
                    D3D11_VIDEO_PROCESSOR_STREAM { Enable: true.into(), pInputSurface: ManuallyDrop::new(in_curr), ..Default::default() },
                ];
                let r = self.vctx.VideoProcessorBlt(&self.vp, out_view.as_ref(), 0, &streams);
                for s in &mut streams {
                    ManuallyDrop::drop(&mut s.pInputSurface);
                }
                r?;
                results.push((self.out.clone(), self.next_due));
                self.next_due += self.slot;
            }
            self.ctx.CopyResource(&self.prev, curr);
            self.prev_t = Some(t);
        }
        Ok(results)
    }
}

/// Picks 30, 60 or 144 frames per second out of everything the game draws, as evenly as possible.
///
/// Normally it sees every frame and looks one ahead: only when a frame arrives at or after the ideal
/// moment do we know whether that one or the previous one is closest. Tested on real arrival times
/// from 60 to 240 per second.
///
/// With a fast game that is a waste, because Windows copies the whole picture for every frame we see.
/// So then we hold on to every buffer until just before the ideal moment, and only then let go of the
/// oldest. Windows can't copy anything before that: one frame in the clip, one copy.
///
/// What it picked comes out in pairs. Next to a game most of the cost is getting a turn on the GPU at
/// all, not what we do with it, so two frames in one turn cost half as much.
struct Pacer<T> {
    /// Time between two frames in the clip.
    slot: i64,
    due: i64,
    held: Option<(T, i64)>,
    /// Picked, but still waiting for the other half of the pair.
    batch: Vec<(T, i64)>,
    /// With a fast game: the buffers in our hands, oldest first.
    kept: VecDeque<(T, i64)>,
    /// With a fast game: let go this long before the ideal moment.
    lead: Option<i64>,
    /// How many frames we have seen since when, to know how fast the game is.
    seen: (i64, i64),
}

impl<T: Clone> Pacer<T> {
    fn new(fps: u32) -> Self {
        Self { slot: SEC / fps as i64, due: 0, held: None, batch: vec![], kept: VecDeque::new(), lead: None, seen: (0, 0) }
    }

    /// Give all buffers back and start looking at every frame again.
    fn reset(&mut self) {
        (self.held, self.lead, self.seen) = (None, None, (0, 0));
        self.kept.clear();
        self.batch.clear();
    }

    fn advance(&mut self, t: i64) {
        // Drift along with the game, so a game running at 60 does not lose a single frame.
        let drift = (t - self.due).clamp(-self.slot / 2, self.slot / 2);
        self.due = (self.due + self.slot + drift / 20).max(t + self.slot / 2);
    }

    /// Every half second: is this game so much faster than the clip that we can skip frames?
    fn look_at_speed(&mut self, t: i64) {
        let (n, since) = self.seen;
        if n == 0 {
            self.seen = (1, t);
        } else if n < 30 {
            self.seen.0 += 1;
        } else {
            let gap = (t - since) / n;
            self.lead = (gap < self.slot * 6 / 10).then_some((gap / 2).max(MS));
            self.seen = (0, 0);
        }
    }

    /// Are all buffers in our hands? Then this is when to `release` one.
    fn release_at(&self) -> Option<i64> {
        self.lead.filter(|_| self.kept.len() >= BUFFERS).map(|lead| self.due - lead)
    }

    /// Give the oldest one back, unless it still has to be drawn.
    fn release(&mut self) {
        let waits = |t: i64| self.batch.iter().any(|b| b.1 == t);
        if let Some(i) = self.kept.iter().position(|k| !waits(k.1)) {
            self.kept.remove(i);
        }
    }

    /// Offer a new frame; returns what has to be recorded now: usually nothing or a pair.
    fn offer(&mut self, frame: T, t: i64) -> Vec<(T, i64)> {
        let fast = self.lead.is_some();
        let picked = self.pick(frame, t);
        self.batch.extend(picked.into_iter().flatten());
        // From fast to slow or back? Then half a pair goes too, or its buffer stays behind.
        if self.batch.len() >= BATCH || fast != self.lead.is_some() { self.rest() } else { vec![] }
    }

    /// What is still waiting, for when no new frames arrive.
    fn rest(&mut self) -> Vec<(T, i64)> {
        std::mem::take(&mut self.batch)
    }

    /// The frames this one makes us choose (usually none or one).
    fn pick(&mut self, frame: T, t: i64) -> [Option<(T, i64)>; 2] {
        match self.lead {
            None => self.look_at_speed(t),
            // The game became slower, so from now on every frame counts.
            Some(_) if t > self.due + self.slot / 2 => {
                (self.lead, self.seen) = (None, (0, 0));
                self.kept.clear();
            }
            Some(lead) => {
                self.held = None;
                self.kept.push_back((frame.clone(), t));
                if t < self.due - lead {
                    return [None, None];
                }
                self.advance(t);
                return [Some((frame, t)), None];
            }
        }
        if t < self.due {
            self.held = Some((frame, t));
            return [None, None];
        }
        match self.held.take() {
            Some((previous, tv)) if self.due - tv <= t - self.due => {
                self.advance(tv);
                if t >= self.due {
                    self.advance(t);
                    return [Some((previous, tv)), Some((frame, t))];
                }
                self.held = Some((frame, t));
                [Some((previous, tv)), None]
            }
            _ => {
                self.advance(t);
                [Some((frame, t)), None]
            }
        }
    }
}

/// The connection to the window (or, as a last resort, the whole screen).
struct Source {
    pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    size: SizeInt32,
}

fn fills_screen(hwnd: HWND) -> bool {
    let (mut w, s) = (RECT::default(), screen_of(hwnd).rcMonitor);
    let known = unsafe { GetWindowRect(hwnd, &mut w) }.is_ok();
    known && w.left <= s.left && w.top <= s.top && w.right >= s.right && w.bottom >= s.bottom
}

/// The game's window, or as a last resort the whole screen.
fn item(hwnd: HWND, screen: bool, mon: HMONITOR) -> Result<GraphicsCaptureItem> {
    let interop = factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
    unsafe { if screen { interop.CreateForMonitor(mon) } else { interop.CreateForWindow(hwnd) } }
}

/// One we hold on to, one that waits in the batch and one Windows fills.
const BUFFERS: usize = 3;
/// This many frames get drawn in one turn on the GPU.
const BATCH: usize = 2;

impl Source {
    fn new(dev: &IDirect3DDevice, item: &GraphicsCaptureItem, signal: HANDLE, kind: DirectXPixelFormat) -> Result<Self> {
        let signal = signal.0 as isize; // a HANDLE can't move to another thread, the number can
        let size = item.Size()?;
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(dev, kind, BUFFERS as i32, size)?;
        pool.FrameArrived(&TypedEventHandler::new(move |_, _| unsafe { SetEvent(HANDLE(signal as *mut c_void)) }))?;
        let session = pool.CreateCaptureSession(item)?;
        // No yellow border around the game, and no more frames than needed (max 250 per second; with 8 ms
        // a game at 60 frames lost a few per second).
        _ = session.SetIsBorderRequired(false);
        _ = session.SetMinUpdateInterval(windows_time::TimeSpan { duration: 4 * MS });
        session.StartCapture()?;
        Ok(Self { pool, session, size })
    }
}

impl Drop for Source {
    fn drop(&mut self) {
        _ = self.session.Close();
        _ = self.pool.Close();
    }
}

/// What has to be recorded.
#[derive(Clone, Copy)]
pub struct Request {
    pub length: i64,
    /// At most this many lines and frames per second.
    pub height: u32,
    pub fps: u32,
    /// Blend incoming frames on the GPU for smooth motion blur (0 = off, 1 = lowest, 5 = heaviest).
    pub motion_blur: u8,
    /// Interpolate 60 fps recordings up to 144 fps locally on the GPU.
    pub interpolate: bool,
    /// Room per second for the picture, so the whole clip stays within the limit.
    pub bitrate: u32,
    /// Skip the window and record the screen right away.
    pub via_screen: bool,
}

pub struct Recording {
    pub buffer: Arc<Mutex<Buffer>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<Result<()>>>,
}

impl Recording {
    pub fn start(hwnd: HWND, request: Request, log: impl Fn(String) + Send + 'static) -> Self {
        let buffer = Arc::new(Mutex::new(Buffer::default()));
        let stop = Arc::new(AtomicBool::new(false));
        let (b, s, h) = (buffer.clone(), stop.clone(), hwnd.0 as isize);
        let thread = std::thread::Builder::new()
            .name("video".into())
            .spawn(move || run_loop(HWND(h as *mut c_void), &b, &s, request, log));
        Self { buffer, stop, thread: thread.ok() }
    }

    /// Did the recording stop by itself? Then with which error.
    pub fn done(&mut self) -> Option<Result<()>> {
        if self.thread.as_ref().is_none_or(std::thread::JoinHandle::is_finished) {
            return Some(self.thread.take().map_or(Ok(()), |d| d.join().unwrap_or_else(|_| Err(Error::empty()))));
        }
        None
    }
}

impl Drop for Recording {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(d) = self.thread.take() {
            _ = d.join();
        }
    }
}

/// A GPU device that Media Foundation can use as well.
pub(crate) fn gpu_device(gpu: &IDXGIAdapter1) -> Result<(ID3D11Device, IMFDXGIDeviceManager)> {
    unsafe {
        let mut d3d = None;
        D3D11CreateDevice(
            gpu,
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

/// The GPU that drives the screen this window is on.
pub(crate) fn gpu_for(mon: HMONITOR) -> Result<IDXGIAdapter1> {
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

/// Record until `stop`. Runs on its own thread.
fn run_loop(hwnd: HWND, buffer: &Mutex<Buffer>, stop: &AtomicBool, request: Request, log: impl Fn(String)) -> Result<()> {
    unsafe { _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL) };
    let mut o = RecordLoop::new(hwnd, buffer, request, &log)?;
    while !stop.load(Ordering::Relaxed) {
        if let Err(e) = o.step() {
            o.recover(e)?;
        }
    }
    Ok(())
}

/// This many failures in a row before we give up and start over completely.
const MAX_MISSES: u32 = 10;
/// Smaller windows are not a game, and the encoder refuses them.
const MIN_SIZE: (i32, i32) = (320, 200);

/// Add to an error which step it was, otherwise "invalid parameter" in the log says nothing.
fn at_step<T>(name: &str, r: Result<T>) -> Result<T> {
    r.map_err(|e| Error::new(e.code(), format!("{name}: {}", e.message())))
}

/// The screen the game is on, and whether HDR is on there.
struct Color {
    mon: HMONITOR,
    hdr: Option<hdr::HdrScreen>,
    /// Windows could not tell last time; look again shortly.
    unsure: bool,
    /// No longer current? Then something about the screens has changed.
    screens: IDXGIFactory1,
    checked: i64,
}

impl Color {
    fn new(mon: HMONITOR) -> Result<Self> {
        let found = hdr::screen(mon);
        Ok(Self { mon, hdr: found.flatten(), unsure: found.is_none(), screens: unsafe { CreateDXGIFactory1()? }, checked: now() })
    }

    /// On an HDR screen we capture 16 bit, otherwise Windows clips everything bright to white.
    fn kind(&self) -> DirectXPixelFormat {
        if self.hdr.is_some() { DirectXPixelFormat::R16G16B16A16Float } else { DirectXPixelFormat::B8G8R8A8UIntNormalized }
    }

    /// See if anything changed about the screen of this window.
    fn refresh(&mut self, hwnd: HWND) -> Result<bool> {
        let mon = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
        if mon == self.mon && !self.unsure && unsafe { self.screens.IsCurrent().as_bool() } {
            return Ok(self.hdr.as_mut().is_some_and(super::hdr::HdrScreen::refresh));
        }
        self.screens = unsafe { CreateDXGIFactory1()? };
        self.mon = mon;
        let found = hdr::screen(mon);
        // If we can't tell right now, everything stays as it was.
        self.unsure = found.is_none();
        if let Some(h) = found {
            self.hdr = h;
        }
        Ok(found.is_some())
    }
}

impl std::fmt::Display for Color {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.hdr {
            Some(s) => write!(f, "HDR screen, white at {:.0} nits", s.white * 80.0),
            None => write!(f, "normal screen"),
        }
    }
}

/// Everything needed to record one game.
struct RecordLoop<'a> {
    hwnd: HWND,
    request: Request,
    buffer: &'a Mutex<Buffer>,
    log: &'a dyn Fn(String),

    d3d: ID3D11Device,
    manager: IMFDXGIDeviceManager,
    luid: LUID,
    rt: IDirect3DDevice,
    /// Fires as soon as Windows has a frame ready.
    signal: Owned<HANDLE>,

    color: Color,
    source: Source,
    via_screen: bool,
    last_frame: i64,
    /// How often we reconnected without getting a frame.
    retries: u32,
    misses: u32,

    pacer: Pacer<Direct3D11CaptureFrame>,
    converter: Option<Converter>,
    blur: Option<MotionBlur>,
    interpolator: Option<Interpolator>,
    codec: Option<Codec>,
    new_size_since: Option<i64>,
}

impl<'a> RecordLoop<'a> {
    fn new(hwnd: HWND, buffer: &'a Mutex<Buffer>, request: Request, log: &'a dyn Fn(String)) -> Result<Self> {
        unsafe {
            let color = Color::new(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST))?;
            let gpu = gpu_for(color.mon)?;
            let desc = gpu.GetDesc1()?;
            let (d3d, manager) = gpu_device(&gpu)?;
            let dxgi: IDXGIDevice = d3d.cast()?;
            _ = dxgi.SetGPUThreadPriority(7);
            let rt: IDirect3DDevice = CreateDirect3D11DeviceFromDXGIDevice(&dxgi)?.cast()?;
            let signal = Owned::new(CreateEventW(None, false, false, None)?);
            let source = Source::new(&rt, &item(hwnd, request.via_screen, color.mon)?, *signal, color.kind())?;
            let name = String::from_utf16_lossy(&desc.Description);
            log(format!("picture: {}x{} on {} ({color})", source.size.Width, source.size.Height, name.trim_end_matches('\0')));
            Ok(Self {
                hwnd,
                request,
                buffer,
                log,
                d3d,
                manager,
                luid: desc.AdapterLuid,
                rt,
                signal,
                color,
                source,
                via_screen: request.via_screen,
                last_frame: now(),
                retries: 0,
                misses: 0,
                pacer: Pacer::new(request.fps),
                converter: None,
                blur: None,
                interpolator: None,
                codec: None,
                new_size_since: None,
            })
        }
    }

    /// Wait for a frame and process it.
    fn step(&mut self) -> Result<()> {
        if let Some(t) = self.pacer.release_at() {
            std::thread::sleep(Duration::from_nanos((t - now()).max(0) as u64 * 100));
            self.pacer.release();
            self.pump()?;
        }
        let mut frame = self.source.pool.TryGetNextFrame().ok();
        if frame.is_none() {
            unsafe { WaitForSingleObject(*self.signal, 100) };
            self.pump()?;
            frame = self.source.pool.TryGetNextFrame().ok();
        }
        let now = now();
        let in_front = unsafe { GetForegroundWindow() } == self.hwnd;
        let small = unsafe { IsIconic(self.hwnd) }.as_bool();
        if now - self.color.checked > 2 * SEC && !small {
            self.color.checked = now;
            if self.check_color()? {
                return Ok(()); // this frame still has the old colors
            }
        }
        let Some(frame) = frame else {
            // Nothing moves any more, so don't wait for a second one.
            if now - self.last_frame > SEC / 20 {
                let rest = self.pacer.rest();
                self.record(&rest)?;
            }
            if !self.via_screen && in_front && !small && now - self.last_frame > 3 * SEC {
                self.no_frames()?;
            }
            return Ok(());
        };
        self.last_frame = now;
        self.retries = 0;
        // When recording the screen, never record the desktop while you are out of the game.
        if self.via_screen && !in_front {
            return Ok(());
        }
        let size = frame.ContentSize()?;
        if size.Width < MIN_SIZE.0 || size.Height < MIN_SIZE.1 {
            return Ok(());
        }
        if size != self.source.size {
            drop(frame);
            return self.new_buffers(size);
        }
        self.pick_encoder(size, now, in_front)?;
        let t = frame.SystemRelativeTime()?.duration;
        let picked = self.pacer.offer(frame, t);
        self.record(&picked)
    }

    /// One failed frame must not cost the last 30 seconds: reconnect and carry on.
    fn recover(&mut self, e: Error) -> Result<()> {
        self.misses += 1;
        if self.misses > MAX_MISSES {
            return Err(e);
        }
        if self.misses == 1 {
            (self.log)(format!("something went wrong, reconnecting ({e})"));
        }
        std::thread::sleep(Duration::from_millis(100));
        if self.misses > MAX_MISSES / 2 {
            self.codec = None; // then it may be the encoder
        }
        // If this fails, the next step gives nothing either and we keep counting.
        match self.connect() {
            Err(e) if self.misses == MAX_MISSES => Err(e),
            _ => Ok(()),
        }
    }

    fn connect(&mut self) -> Result<()> {
        self.pacer.reset();
        self.blur = None;
        self.interpolator = None;
        self.converter = None;
        let item = item(self.hwnd, self.via_screen, self.color.mon);
        self.source = at_step("connecting", item.and_then(|i| Source::new(&self.rt, &i, *self.signal, self.color.kind())))?;
        Ok(())
    }

    /// Three seconds of nothing while the game is in front. That happens when a game switches between
    /// fullscreen and a window: reconnecting helps. If it stays silent after that, this game does not
    /// share its window and we record the screen. Only if the game fills it: next to a window there is
    /// more to see than the game, and that is nobody's business.
    fn no_frames(&mut self) -> Result<()> {
        self.via_screen = self.retries >= 2 && fills_screen(self.hwnd);
        self.retries += 1;
        if self.via_screen {
            (self.log)("window gives no picture, recording the screen instead".into());
        }
        self.last_frame = now();
        self.connect()
    }

    /// Different colors (HDR on or off)? Then different buffers too, and the current frame is useless.
    fn check_color(&mut self) -> Result<bool> {
        let was = self.color.kind();
        if self.color.refresh(self.hwnd)? {
            self.converter = None;
        }
        if self.color.kind() == was {
            return Ok(false);
        }
        (self.log)(format!("color: {}", self.color));
        self.new_buffers(self.source.size)?;
        Ok(true)
    }

    fn new_buffers(&mut self, size: SizeInt32) -> Result<()> {
        self.pacer.reset();
        self.blur = None;
        self.interpolator = None;
        at_step("new buffers", self.source.pool.Recreate(&self.rt, self.color.kind(), BUFFERS as i32, size))?;
        self.source.size = size;
        Ok(())
    }

    /// Different resolution? Wait until it is stable for two seconds, then start a new encoder.
    fn pick_encoder(&mut self, size: SizeInt32, now: i64, in_front: bool) -> Result<()> {
        let (width, height) = target_size(size.Width, size.Height, self.request.height);
        let out_fps = if self.request.interpolate && self.request.fps == 60 { 144 } else { self.request.fps };
        let wanted = Format { width, height, fps: out_fps, bitrate: 0 }.with_budget(self.request.bitrate);
        if let Some(c) = &self.codec {
            if c.format == wanted {
                self.new_size_since = None;
                return Ok(());
            }
            let since = *self.new_size_since.get_or_insert(now);
            if now - since < 2 * SEC || !in_front {
                return Ok(());
            }
        }
        self.codec = None;
        let c = at_step("encoder", Codec::new(&self.manager, self.luid, wanted))?;
        (self.log)(format!("recording: {width}x{height} at {} frames/s, {:.1} Mbit/s", wanted.fps, wanted.bitrate as f32 / 1e6));
        self.buffer.lock().unwrap().restart(wanted);
        self.codec = Some(c);
        self.new_size_since = None;
        Ok(())
    }

    /// Fetch what the encoder has ready.
    fn pump(&mut self) -> Result<()> {
        let (buffer, length) = (self.buffer, self.request.length);
        match &mut self.codec {
            Some(c) => at_step("reading the encoder", c.pump(&mut |p| buffer.lock().unwrap().push(p, length))),
            None => Ok(()),
        }
    }

    /// If two frames arrive close together the encoder may still be busy. We can afford to wait, the
    /// game does not notice.
    fn wait_for_encoder(&mut self) -> Result<bool> {
        for attempt in 0..12 {
            if attempt > 0 {
                std::thread::sleep(Duration::from_millis(1));
            }
            self.pump()?;
            if self.codec.as_ref().is_some_and(|c| c.credit > 0) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Draw these frames and hand them to the encoder.
    fn record(&mut self, frames: &[(Direct3D11CaptureFrame, i64)]) -> Result<()> {
        if frames.is_empty() || !self.wait_for_encoder()? {
            return Ok(()); // the encoder is really full, so we miss some
        }
        let mut samples = vec![];
        for (frame, t) in frames {
            if self.request.motion_blur > 0 || (self.request.interpolate && self.request.fps == 60) {
                samples.extend(self.draw_processed(frame, *t)?);
            } else {
                samples.extend(self.draw(frame, *t)?);
            }
        }
        for s in samples {
            if !self.wait_for_encoder()? {
                break;
            }
            let c = self.codec.as_mut().unwrap();
            at_step("feeding the encoder", unsafe { c.mft.ProcessInput(0, &s, 0) })?;
            c.credit -= 1;
        }
        self.misses = 0;
        Ok(())
    }

    /// Apply optional GPU motion blur and/or 60->144 fps interpolation before converting for the encoder.
    fn draw_processed(&mut self, frame: &Direct3D11CaptureFrame, t: i64) -> Result<Vec<IMFSample>> {
        unsafe {
            let mut from: ID3D11Texture2D = frame.Surface()?.cast::<IDirect3DDxgiInterfaceAccess>()?.GetInterface()?;
            let mut d = D3D11_TEXTURE2D_DESC::default();
            from.GetDesc(&mut d);
            let size = (d.Width, d.Height);
            if self.request.motion_blur > 0 {
                if self.blur.as_ref().is_none_or(|b| b.size != size) {
                    self.blur = Some(MotionBlur::new(&self.d3d, size, self.request.motion_blur)?);
                } else {
                    self.blur.as_mut().unwrap().set_level(self.request.motion_blur);
                }
                from = at_step("motion blur", self.blur.as_mut().unwrap().blend(&from))?;
            }
            if self.request.interpolate && self.request.fps == 60 {
                if self.interpolator.as_ref().is_none_or(|i| i.size != size) {
                    self.interpolator = Some(Interpolator::new(&self.d3d, size, 144)?);
                }
                let out = self.interpolator.as_mut().unwrap().push(&from, t)?;
                let mut samples = Vec::with_capacity(out.len());
                for (tex, ft) in out {
                    if let Some(s) = self.draw_texture(&tex, size, ft)? {
                        samples.push(s);
                    }
                }
                return Ok(samples);
            }
            Ok(self.draw_texture(&from, size, t)?.into_iter().collect())
        }
    }

    /// Convert a processed texture into an encoder sample using v1.4.1's fast Converter.
    fn draw_texture(&mut self, from: &ID3D11Texture2D, tex_size: (u32, u32), t: i64) -> Result<Option<IMFSample>> {
        unsafe {
            let source = visible(self.source.size, tex_size);
            let c = self.codec.as_mut().unwrap();
            let sample = match c.slots.AllocateSample() {
                Ok(m) => m,
                Err(e) if e.code() == MF_E_SAMPLEALLOCATOR_EMPTY => return Ok(None),
                Err(e) => return at_step("encoder sample", Err(e)),
            };
            let buf: IMFDXGIBuffer = sample.GetBufferByIndex(0)?.cast()?;
            let mut p = std::ptr::null_mut();
            buf.GetResource(&ID3D11Texture2D::IID, &mut p)?;
            let target = ID3D11Texture2D::from_raw(p);
            let hdr = self.color.hdr.filter(|_| {
                let mut d = D3D11_TEXTURE2D_DESC::default();
                from.GetDesc(&mut d);
                d.Format == DXGI_FORMAT_R16G16B16A16_FLOAT
            });
            if self.converter.is_none() {
                self.converter = Some(at_step("converter", Converter::new(&self.d3d))?);
            }
            let converted = self.converter.as_mut().unwrap().run(from, source, hdr, &target, buf.GetSubresourceIndex()?);
            at_step(&format!("converting {}x{}", source.0, source.1), converted)?;
            sample.SetSampleTime(t)?;
            sample.SetSampleDuration(c.format.slot())?;
            Ok(Some(sample))
        }
    }

    /// Draw this frame into a picture for the encoder, if it has one left.
    fn draw(&mut self, frame: &Direct3D11CaptureFrame, t: i64) -> Result<Option<IMFSample>> {
        unsafe {
            let from: ID3D11Texture2D = frame.Surface()?.cast::<IDirect3DDxgiInterfaceAccess>()?.GetInterface()?;
            let mut d = D3D11_TEXTURE2D_DESC::default();
            from.GetDesc(&mut d);
            let hdr = self.color.hdr.filter(|_| d.Format == DXGI_FORMAT_R16G16B16A16_FLOAT);
            let source = visible(self.source.size, (d.Width, d.Height));

            let c = self.codec.as_ref().unwrap();
            let sample = match c.slots.AllocateSample() {
                Ok(m) => m,
                Err(e) if e.code() == MF_E_SAMPLEALLOCATOR_EMPTY => return Ok(None),
                Err(e) => return at_step("encoder sample", Err(e)),
            };
            sample.SetSampleTime(t)?;
            sample.SetSampleDuration(c.format.slot())?;
            let buf: IMFDXGIBuffer = sample.GetBufferByIndex(0)?.cast()?;
            let mut p = std::ptr::null_mut();
            buf.GetResource(&ID3D11Texture2D::IID, &mut p)?;
            let target = ID3D11Texture2D::from_raw(p);
            if self.converter.is_none() {
                self.converter = Some(at_step("converter", Converter::new(&self.d3d))?);
            }
            let converted = self.converter.as_mut().unwrap().run(&from, source, hdr, &target, buf.GetSubresourceIndex()?);
            at_step(&format!("converting {}x{}", source.0, source.1), converted)?;
            Ok(Some(sample))
        }
    }

    fn with_blur(&mut self, from: &ID3D11Texture2D, size: (u32, u32), level: u8) -> Result<ID3D11Texture2D> {
        if self.blur.as_ref().is_none_or(|b| b.size != size) {
            self.blur = Some(MotionBlur::new(&self.d3d, size, level)?);
        } else {
            self.blur.as_mut().unwrap().set_level(level);
        }
        self.blur.as_mut().unwrap().blend(from)
    }
}

#[cfg(test)]
mod test {
    use super::*;
    const SLOT: i64 = SEC / 60;
    /// A buffer with one keyframe per second and 60 frames per second of 1000 bytes each.
    fn buffer(seconds: i64, length: i64) -> Buffer {
        let mut b = Buffer::default();
        for i in 0..seconds * 60 {
            b.push(Packet { time: i * SLOT, keyframe: i % 60 == 0, data: vec![9; 1000] }, length * SEC);
        }
        b
    }
    #[test]
    fn buffer_keeps_just_enough() {
        let b = buffer(100, 30);
        assert!((30 * 60..=32 * 60).contains(&b.count()), "{}", b.count());
        let end = (100 * 60 - 1) * SLOT;
        let g = b.grab(end - 30 * SEC, usize::MAX);
        assert!(g.packets[0].keyframe && g.packets[0].time <= end - 30 * SEC);
        assert!(end - g.packets[0].time <= 31 * SEC);
    }
    #[test]
    fn clip_stays_under_the_limit() {
        let g = buffer(100, 30).grab(70 * SEC, 900_000);
        assert!(g.packets[0].keyframe);
        let sum: usize = g.packets.iter().map(|p| p.data.len()).sum();
        assert!(sum <= 900_000 && sum > 800_000, "{sum}");
    }
    #[test]
    fn still_picture_keeps_the_last_block() {
        let mut b = buffer(5, 30);
        b.push(Packet { time: 500 * SEC, keyframe: true, data: vec![] }, 30 * SEC);
        assert!(b.grab(480 * SEC, usize::MAX).packets[0].time <= 480 * SEC);
    }
    /// A pacer with the buffers of Windows, which can only fill one that nobody holds.
    struct Game {
        pacer: Pacer<Arc<()>>,
        buffers: [Arc<()>; BUFFERS],
        copies: i64,
    }
    impl Game {
        fn new(clip_fps: u32) -> Self {
            Self { pacer: Pacer::new(clip_fps), buffers: Default::default(), copies: 0 }
        }
        /// What gets picked when a game draws frames at these moments.
        fn play(&mut self, frames: impl Iterator<Item = i64>) -> Vec<i64> {
            let mut picked = vec![];
            for t in frames {
                if self.pacer.release_at().is_some_and(|r| r <= t) {
                    self.pacer.release();
                }
                let Some(free) = self.buffers.iter().find(|b| Arc::strong_count(b) == 1) else { continue };
                self.copies += 1;
                picked.extend(self.pacer.offer(free.clone(), t).into_iter().map(|f| f.1));
            }
            picked.extend(self.pacer.rest().into_iter().map(|f| f.1));
            picked
        }
    }
    fn choose(fps: u32, step: i64) -> (Vec<i64>, i64) {
        let mut g = Game::new(fps);
        (g.play((0..10 * SEC / step).map(|i| 5 * SEC + i * step)), g.copies)
    }
    #[test]
    fn pacer_misses_nothing_at_60_and_thins_out_evenly() {
        assert!(choose(60, SLOT).0.len() >= 599);
        assert_eq!(choose(60, SEC / 30).0.len(), 300);
        for fps in [75, 90, 120, 144, 165, 240, 360] {
            let k = choose(60, SEC / fps).0;
            assert!((595..=605).contains(&k.len()), "{fps}: {}", k.len());
            assert!(k.windows(2).skip(5).all(|w| w[1] > w[0] && w[1] - w[0] <= SLOT + SEC / fps), "{fps}");
        }
    }
    #[test]
    fn pacer_halves_a_game_for_30_frames() {
        for fps in [30, 60, 144, 240] {
            let k = choose(30, SEC / fps).0;
            assert!((298..=302).contains(&k.len()), "{fps}: {}", k.len());
            assert!(k.windows(2).skip(5).all(|w| w[1] - w[0] <= SEC / 30 + SEC / fps), "{fps}");
        }
    }
    #[test]
    fn a_fast_game_costs_one_copy_per_frame() {
        for (clip, game) in [(60, 120), (60, 144), (60, 165), (60, 240), (60, 360), (30, 60), (30, 144)] {
            let (picked, copies) = choose(clip, SEC / game);
            // The first half second it still looks at everything.
            assert!(copies <= picked.len() as i64 + 35, "{game} to {clip}: {copies} copies for {} frames", picked.len());
        }
    }
    #[test]
    fn pacer_notices_a_game_that_slows_down() {
        // Real games are never exact: every frame up to 3 ms early or late.
        let game = |fps: i64, from: i64, seconds: i64| {
            (0..seconds * fps).map(move |i| from * SEC + i * SEC / fps + (i * 7919 % 61 - 30) * MS / 10)
        };
        let mut g = Game::new(60);
        g.play(game(240, 5, 3));
        assert!(g.pacer.lead.is_some());
        for (fps, from) in [(60, 8), (75, 18)] {
            let k = g.play(game(fps, from, 5));
            assert!(g.pacer.lead.is_none() && k.len() >= 297, "{fps}: {}", k.len());
            g.play(game(240, from + 5, 3));
            assert!(g.pacer.lead.is_some());
        }
    }
    #[test]
    fn pacer_never_gets_stuck() {
        // Speeds that jump around, with a pause now and then: there always has to be a buffer free.
        let mut g = Game::new(60);
        let mut t = 5 * SEC;
        for i in 0..400i64 {
            let fps = [240, 100, 60, 360, 90, 30, 144, 110][(i * 5 % 8) as usize];
            let frames: Vec<i64> = (0..fps * (1 + i % 3) / 2).map(|k| t + k * SEC / fps + (k * 7919 % 31) * MS / 10).collect();
            t = frames.last().unwrap() + SEC / fps + (i % 7 / 6) * 3 * SEC;
            let (want, k) = (frames.len().min(30 * (1 + i as usize % 3)), g.play(frames.into_iter()));
            assert!(k.len() + 8 >= want, "{i}: {fps} gave {} of {want}", k.len());
            assert!(k.windows(2).all(|w| w[1] > w[0]));
        }
    }
    #[test]
    fn small_picture_does_not_use_the_whole_budget() {
        let f = Format { width: 1280, height: 720, fps: 30, bitrate: 0 };
        assert_eq!(f.with_budget(1_000_000).bitrate, 1_000_000);
        assert_eq!(f.with_budget(100_000_000).bitrate, 3_317_760);
    }
    #[test]
    fn pacer_after_a_pause() {
        let mut r = Pacer { due: 100 * MS, ..Pacer::new(60) };
        assert!(r.offer('a', 95 * MS).is_empty());
        let k: Vec<char> = r.offer('b', 900 * MS).into_iter().map(|b| b.0).collect();
        assert_eq!(k, ['a', 'b']);
    }
    #[test]
    fn sizes() {
        assert_eq!(target_size(3440, 1440, 720), (1720, 720));
        assert_eq!(target_size(2560, 1600, 1080), (1728, 1080));
        assert_eq!(target_size(1280, 719, 720), (1278, 718)); // same shape, always even
    }
}
