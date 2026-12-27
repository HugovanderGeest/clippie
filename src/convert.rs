//! Turn a captured frame into the picture for the encoder: smaller, normal colors and in NV12.
//!
//! All in one go, straight into the texture of the encoder. The GPU can also do this with its video
//! processor, but next to a game that has to wait for its turn and costs several times as much.
use crate::hdr::HdrScreen;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::*;

const BLOCKS: (u32, u32) = (40, 20);
/// Up to this part of white an HDR picture stays exactly as it is.
const KNEE: f32 = 0.7;

#[repr(C)]
struct State {
    white: f32,
    peak: f32,
    knee: f32,
    pad: f32,
    size: [f32; 2],
    whole: [f32; 2],
    step: [f32; 2],
    blocks: [f32; 2],
}

pub struct Converter {
    d3d: ID3D11Device,
    ctx: ID3D11DeviceContext,
    quad: ID3D11VertexShader,
    luma: ID3D11PixelShader,
    chroma: ID3D11PixelShader,
    measure: ID3D11PixelShader,
    smooth: ID3D11SamplerState,
    state: ID3D11Buffer,
    block_view: ID3D11RenderTargetView,
    block: ID3D11Texture2D,
    read: ID3D11Texture2D,
    pending: bool,
    counter: u32,
    /// The brightest value so far. For a normal game this stays 1 and the picture does not change.
    brightest: f32,
}

fn texture(d3d: &ID3D11Device, size: (u32, u32), f: DXGI_FORMAT, readable: bool) -> Result<ID3D11Texture2D> {
    let d = D3D11_TEXTURE2D_DESC {
        Width: size.0,
        Height: size.1,
        MipLevels: 1,
        ArraySize: 1,
        Format: f,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: if readable { D3D11_USAGE_STAGING } else { D3D11_USAGE_DEFAULT },
        BindFlags: if readable { 0 } else { D3D11_BIND_RENDER_TARGET.0 as u32 },
        CPUAccessFlags: if readable { D3D11_CPU_ACCESS_READ.0 as u32 } else { 0 },
        MiscFlags: 0,
    };
    let mut t = None;
    unsafe { d3d.CreateTexture2D(&d, None, Some(&mut t))? };
    Ok(t.unwrap())
}

/// Where the picture goes: everything, or with black bars if the shape does not fit for a moment
/// (during a resolution change). Always even, because the colors have half the size.
fn fit(source: (i32, i32), target: (u32, u32)) -> [u32; 4] {
    let s = (target.0 as f64 / source.0 as f64).min(target.1 as f64 / source.1 as f64);
    let side = |size: i32, t: u32| {
        let v = (size as f64 * s).round() as u32;
        if v + 2 >= t { (0, t) } else { ((t - v) / 4 * 2, (v & !1).max(2)) }
    };
    let ((x, w), (y, h)) = (side(source.0, target.0), side(source.1, target.1));
    [x, y, w, h]
}

impl Converter {
    pub fn new(d3d: &ID3D11Device) -> Result<Self> {
        unsafe {
            let (mut quad, mut luma, mut chroma, mut measure) = (None, None, None, None);
            d3d.CreateVertexShader(include_bytes!("convert_quad.cso"), None, Some(&mut quad))?;
            d3d.CreatePixelShader(include_bytes!("convert_luma.cso"), None, Some(&mut luma))?;
            d3d.CreatePixelShader(include_bytes!("convert_chroma.cso"), None, Some(&mut chroma))?;
            d3d.CreatePixelShader(include_bytes!("convert_measure.cso"), None, Some(&mut measure))?;
            let (mut smooth, mut state, mut block_view) = (None, None, None);
            let s = D3D11_SAMPLER_DESC {
                Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
                AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                ..Default::default()
            };
            d3d.CreateSamplerState(&s, Some(&mut smooth))?;
            let b = D3D11_BUFFER_DESC {
                ByteWidth: size_of::<State>() as u32,
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                ..Default::default()
            };
            d3d.CreateBuffer(&b, None, Some(&mut state))?;
            let block = texture(d3d, BLOCKS, DXGI_FORMAT_R32_FLOAT, false)?;
            d3d.CreateRenderTargetView(&block, None, Some(&mut block_view))?;
            Ok(Self {
                d3d: d3d.clone(),
                ctx: d3d.GetImmediateContext()?,
                quad: quad.unwrap(),
                luma: luma.unwrap(),
                chroma: chroma.unwrap(),
                measure: measure.unwrap(),
                smooth: smooth.unwrap(),
                state: state.unwrap(),
                block_view: block_view.unwrap(),
                block,
                read: texture(d3d, BLOCKS, DXGI_FORMAT_R32_FLOAT, true)?,
                pending: false,
                counter: 0,
                brightest: 1.0,
            })
        }
    }

    /// Draw the top left `source` pixels of `from` into this layer of an NV12 texture. With an HDR
    /// frame it also checks four times a second how bright the game gets.
    pub fn run(
        &mut self,
        from: &ID3D11Texture2D,
        source: (i32, i32),
        hdr: Option<HdrScreen>,
        to: &ID3D11Texture2D,
        layer: u32,
    ) -> Result<()> {
        unsafe {
            if let Some(s) = hdr {
                self.read_measurement(s);
            }
            let (mut whole, mut out) = (D3D11_TEXTURE2D_DESC::default(), D3D11_TEXTURE2D_DESC::default());
            from.GetDesc(&mut whole);
            to.GetDesc(&mut out);
            let [x, y, w, h] = fit(source, (out.Width, out.Height));
            let size = [source.0 as f32, source.1 as f32];
            let st = State {
                white: hdr.map_or(0.0, |s| s.white),
                peak: self.brightest,
                // Slightly above 1 is rounding, not HDR.
                knee: if self.brightest > 1.02 { KNEE } else { 1e9 },
                pad: 0.0,
                size,
                whole: [whole.Width as f32, whole.Height as f32],
                step: [size[0] / w as f32, size[1] / h as f32],
                blocks: [BLOCKS.0 as f32, BLOCKS.1 as f32],
            };
            let (luma, chroma) = (self.plane(to, layer, &out, false)?, self.plane(to, layer, &out, true)?);
            let mut frame = None;
            self.d3d.CreateShaderResourceView(from, None, Some(&mut frame))?;

            let c = &self.ctx;
            c.UpdateSubresource(&self.state, 0, None, &st as *const _ as *const _, 0, 0);
            c.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            c.VSSetShader(&self.quad, None);
            c.VSSetConstantBuffers(0, Some(&[Some(self.state.clone())]));
            c.PSSetConstantBuffers(0, Some(&[Some(self.state.clone())]));
            c.PSSetSamplers(0, Some(&[Some(self.smooth.clone())]));
            c.PSSetShaderResources(0, Some(&[frame]));
            if hdr.is_some() {
                if self.counter.is_multiple_of(15) && !self.pending {
                    self.draw(&self.measure, &self.block_view, [0, 0, BLOCKS.0, BLOCKS.1]);
                    c.CopyResource(&self.read, &self.block);
                    self.pending = true;
                }
                self.counter = self.counter.wrapping_add(1);
            }
            if (w, h) != (out.Width, out.Height) {
                c.ClearRenderTargetView(&luma, &[16.0 / 255.0; 4]);
                c.ClearRenderTargetView(&chroma, &[128.0 / 255.0; 4]);
            }
            self.draw(&self.luma, &luma, [x, y, w, h]);
            self.draw(&self.chroma, &chroma, [x / 2, y / 2, w / 2, h / 2]);
            // Let go, otherwise the encoder can't read the picture.
            c.OMSetRenderTargets(None, None);
            c.PSSetShaderResources(0, Some(&[None]));
            Ok(())
        }
    }

    /// NV12 is two pictures in one texture: the brightness, and the colors at half the size.
    fn plane(&self, t: &ID3D11Texture2D, layer: u32, d: &D3D11_TEXTURE2D_DESC, color: bool) -> Result<ID3D11RenderTargetView> {
        let mut v = D3D11_RENDER_TARGET_VIEW_DESC {
            Format: if color { DXGI_FORMAT_R8G8_UNORM } else { DXGI_FORMAT_R8_UNORM },
            ViewDimension: D3D11_RTV_DIMENSION_TEXTURE2D,
            ..Default::default()
        };
        if d.ArraySize > 1 {
            v.ViewDimension = D3D11_RTV_DIMENSION_TEXTURE2DARRAY;
            v.Anonymous.Texture2DArray = D3D11_TEX2D_ARRAY_RTV { MipSlice: 0, FirstArraySlice: layer, ArraySize: 1 };
        }
        let mut view = None;
        unsafe { self.d3d.CreateRenderTargetView(t, Some(&v), Some(&mut view))? };
        Ok(view.unwrap())
    }

    fn draw(&self, s: &ID3D11PixelShader, dest: &ID3D11RenderTargetView, [x, y, w, h]: [u32; 4]) {
        unsafe {
            let p = D3D11_VIEWPORT {
                TopLeftX: x as f32,
                TopLeftY: y as f32,
                Width: w as f32,
                Height: h as f32,
                MinDepth: 0.0,
                MaxDepth: 1.0,
            };
            self.ctx.RSSetViewports(Some(&[p]));
            self.ctx.PSSetShader(s, None);
            self.ctx.OMSetRenderTargets(Some(&[Some(dest.clone())]), None);
            self.ctx.Draw(3, 0);
        }
    }

    /// Fetch the previous measurement without ever waiting for the GPU.
    fn read_measurement(&mut self, s: HdrScreen) {
        if !self.pending {
            return;
        }
        unsafe {
            let mut m = D3D11_MAPPED_SUBRESOURCE::default();
            if self.ctx.Map(&self.read, 0, D3D11_MAP_READ, D3D11_MAP_FLAG_DO_NOT_WAIT.0 as u32, Some(&mut m)).is_err() {
                return;
            }
            self.pending = false;
            let brightest = (0..BLOCKS.1 as usize)
                .flat_map(|y| {
                    std::slice::from_raw_parts(
                        (m.pData as *const u8).add(y * m.RowPitch as usize) as *const f32,
                        BLOCKS.0 as usize,
                    )
                })
                .fold(0f32, |a, b| a.max(*b));
            self.ctx.Unmap(&self.read, 0);
            self.brightest = self.brightest.max(brightest.min(s.peak));
        }
    }
}

#[cfg(test)]
mod test {
    use super::*;

    /// A device without a GPU, so these tests run anywhere.
    fn software() -> ID3D11Device {
        let mut d = None;
        unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_WARP,
                Default::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut d),
                None,
                None,
            )
            .unwrap();
        };
        d.unwrap()
    }

    /// A frame the way Windows hands it out: 16 bit with HDR (scRGB), otherwise 8 bit.
    fn frame(d3d: &ID3D11Device, (w, h): (u32, u32), hdr: bool, color: impl Fn(u32, u32) -> [f32; 3]) -> ID3D11Texture2D {
        let mut px: Vec<u8> = vec![];
        for (x, y) in (0..h).flat_map(|y| (0..w).map(move |x| (x, y))) {
            let [r, g, b] = color(x, y);
            if hdr {
                px.extend([r, g, b, 1.0].iter().flat_map(|v| v.to_le_bytes()));
            } else {
                px.extend([b, g, r, 1.0].map(|v| (v * 255.0).round() as u8));
            }
        }
        let d = D3D11_TEXTURE2D_DESC {
            Width: w,
            Height: h,
            MipLevels: 1,
            ArraySize: 1,
            Format: if hdr { DXGI_FORMAT_R32G32B32A32_FLOAT } else { DXGI_FORMAT_B8G8R8A8_UNORM },
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
            ..Default::default()
        };
        let data =
            D3D11_SUBRESOURCE_DATA { pSysMem: px.as_ptr() as *const _, SysMemPitch: px.len() as u32 / h, SysMemSlicePitch: 0 };
        let mut t = None;
        unsafe { d3d.CreateTexture2D(&d, Some(&data), Some(&mut t)).unwrap() };
        t.unwrap()
    }

    /// Convert it and read back what the encoder would get, as a function from pixel to Y, U and V.
    fn convert(
        d3d: &ID3D11Device,
        from: &ID3D11Texture2D,
        source: (i32, i32),
        hdr: Option<HdrScreen>,
        size: (u32, u32),
    ) -> impl Fn(u32, u32) -> [u8; 3] + use<> {
        let to = texture(d3d, size, DXGI_FORMAT_NV12, false).unwrap();
        let read = texture(d3d, size, DXGI_FORMAT_NV12, true).unwrap();
        let mut c = Converter::new(d3d).unwrap();
        // With HDR the measurement of the brightness arrives a few frames later.
        for _ in 0..if hdr.is_some() { 40 } else { 1 } {
            c.run(from, source, hdr, &to, 0).unwrap();
            unsafe { c.ctx.Flush() };
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        unsafe {
            c.ctx.CopyResource(&read, &to);
            let mut m = D3D11_MAPPED_SUBRESOURCE::default();
            c.ctx.Map(&read, 0, D3D11_MAP_READ, 0, Some(&mut m)).unwrap();
            let line = m.RowPitch as usize;
            let px = std::slice::from_raw_parts(m.pData as *const u8, line * size.1 as usize * 3 / 2).to_vec();
            move |x, y| {
                let color = line * (size.1 + y / 2) as usize + x as usize / 2 * 2;
                [px[line * y as usize + x as usize], px[color], px[color + 1]]
            }
        }
    }

    /// What Y, U and V should be for a normal color.
    fn yuv([r, g, b]: [f32; 3]) -> [u8; 3] {
        let y = 0.2126 * r + 0.7152 * g + 0.0722 * b;
        [16.0 + 219.0 * y, 128.0 + 224.0 * (b - y) / 1.8556, 128.0 + 224.0 * (r - y) / 1.5748].map(|v| v.round() as u8)
    }

    fn near(a: [u8; 3], b: [u8; 3]) -> bool {
        a.iter().zip(b).all(|(a, b)| a.abs_diff(b) <= 1)
    }

    /// White at 240 nits, on a screen that can do 1300.
    fn hdr() -> HdrScreen {
        HdrScreen::for_test(3.0, 1300.0 / 240.0)
    }

    const COLORS: [[f32; 3]; 8] =
        [[0.0; 3], [0.25; 3], [0.5; 3], [1.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0], [0.9, 0.5, 0.2]];

    #[test]
    fn colors_are_right_with_and_without_hdr() {
        let d = software();
        let lin = |v: f32| if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) };
        for (screen, source, size) in [
            (None, (640, 80), (320, 40)),
            (None, (320, 40), (320, 40)),
            (Some(hdr()), (640, 80), (320, 40)),
            (Some(hdr()), (480, 60), (320, 40)),
        ] {
            let color = |x: u32, _| COLORS[(x * 8 / source.0) as usize].map(|v| if screen.is_some() { lin(v) * 3.0 } else { v });
            let from = frame(&d, source, screen.is_some(), color);
            let out = convert(&d, &from, (source.0 as i32, source.1 as i32), screen, size);
            for (i, c) in COLORS.into_iter().enumerate() {
                let got = out(i as u32 * 40 + 20, 20);
                assert!(near(got, yuv(c)), "{source:?} hdr {}: {c:?} gave {got:?}, not {:?}", screen.is_some(), yuv(c));
            }
        }
    }

    #[test]
    fn hdr_keeps_detail_in_bright_parts() {
        let d = software();
        let nits = [40.0, 80.0, 160.0, 240.0, 400.0, 700.0, 1300.0];
        let color = |x: u32, _| nits.get(x as usize / 40).map_or([1000.0, 500.0, 100.0], |n| [*n; 3]).map(|n| n / 80.0);
        let out = convert(&d, &frame(&d, (320, 40), true, color), (320, 40), Some(hdr()), (320, 40));
        let g: Vec<u8> = (0..7).map(|i| out(i * 40 + 20, 20)[0]).collect();
        // Back to red, green and blue.
        let [y, u, v] = out(7 * 40 + 20, 20).map(|v| v as f32);
        let (y, u, v) = ((y - 16.0) / 219.0, (u - 128.0) / 224.0, (v - 128.0) / 224.0);
        let (r, b) = (y + 1.5748 * v, y + 1.8556 * u);
        let orange = [r, (y - 0.2126 * r - 0.0722 * b) / 0.7152, b].map(|v| v * 255.0);
        println!("{g:?} {orange:?}");
        assert!(g.windows(2).all(|w| w[1] >= w[0] + 2), "{g:?}");
        assert!(g[1] < 162, "80 nits should not be almost white: {g:?}");
        assert!(g[6] - g[3] >= 13, "bright and normal white should differ: {g:?}");
        assert!(g[3] >= 209 && g[6] >= 233, "{g:?}");
        assert!(orange[0] > orange[1] + 40.0 && orange[1] > orange[2] + 40.0, "{orange:?}");
    }

    #[test]
    fn smaller_means_the_average_and_nothing_else() {
        let d = software();
        // Hard to get right: every pixel has a brightness of its own.
        let pixel = |x: u32, y: u32| ((x * 7919 + y * 104729) % 256) as f32 / 255.0;
        // How much of clip pixel `i` lies on game pixel `j`, if there are `step` of them in it.
        let share = |i: u32, j: u32, step: f32| ((i + 1) as f32 * step).min((j + 1) as f32) - (i as f32 * step).max(j as f32);
        for (w, h) in [(320, 48), (400, 60), (426, 64), (480, 72), (640, 96), (960, 144)] {
            let out = convert(&d, &frame(&d, (w, h), false, |x, y| [pixel(x, y); 3]), (w as i32, h as i32), None, (320, 48));
            let (sx, sy) = (w as f32 / 320.0, h as f32 / 48.0);
            for (x, y) in (0..48).flat_map(|y| (0..320).map(move |x| (x, y))) {
                let mut sum = 0.0;
                for j in (y as f32 * sy) as u32..h.min(((y + 1) as f32 * sy).ceil() as u32) {
                    for i in (x as f32 * sx) as u32..w.min(((x + 1) as f32 * sx).ceil() as u32) {
                        sum += pixel(i, j) * share(x, i, sx).max(0.0) * share(y, j, sy).max(0.0);
                    }
                }
                let want = (16.0 + 219.0 * sum / sx / sy).round() as u8;
                assert!(out(x, y)[0].abs_diff(want) <= 2, "{w}x{h} at {x},{y}: {} and not {want}", out(x, y)[0]);
            }
        }
    }

    #[test]
    fn an_old_size_gives_black_bars_and_no_leftovers() {
        let d = software();
        // The texture is bigger than the game: red is what is left of the picture before.
        let from = frame(&d, (640, 160), false, |x, y| if x < 160 && y < 80 { [1.0; 3] } else { [1.0, 0.0, 0.0] });
        let out = convert(&d, &from, (160, 80), None, (320, 40));
        for x in 0..320 {
            let want = if (120..200).contains(&x) { [1.0; 3] } else { [0.0; 3] };
            assert!(near(out(x, 20), yuv(want)), "{x}: {:?}", out(x, 20));
        }
    }

    #[test]
    fn fits() {
        assert_eq!(fit((3440, 1440), (1720, 720)), [0, 0, 1720, 720]);
        assert_eq!(fit((3426, 1433), (1720, 720)), [0, 0, 1720, 720]);
        assert_eq!(fit((1280, 720), (1720, 720)), [220, 0, 1280, 720]);
        assert_eq!(fit((3440, 1440), (1280, 720)), [0, 92, 1280, 536]);
    }
}
