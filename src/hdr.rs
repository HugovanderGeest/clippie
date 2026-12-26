//! Turn the picture of an HDR screen into a normal one.
//!
//! Ask Windows for a normal 8 bit picture on an HDR screen and it clips everything above 80 nits in
//! an HDR game to pure white. So there we capture 16 bit and convert it ourselves: white in the game
//! becomes white in the clip, and anything brighter gently rolls off towards it.
use windows::Win32::Devices::Display::*;
use windows::Win32::Foundation::LUID;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Graphics::Gdi::HMONITOR;
use windows::core::*;

const BLOCKS: (u32, u32) = (40, 20);
/// Up to this part of white an HDR picture stays exactly as it is.
const KNEE: f32 = 0.7;

/// A screen that has HDR turned on.
#[derive(Clone, Copy, Debug)]
pub struct HdrScreen {
    /// How bright normal white is, in steps of 80 nits.
    pub white: f32,
    /// How bright the screen can go, relative to that white.
    pub peak: f32,
    target: (LUID, u32),
}

/// Is HDR on for this screen?
///
/// `None`: can't tell right now. While a game changes display mode the screen is gone for a moment;
/// just ask again shortly. `Some(None)`: HDR is definitely off.
pub fn screen(mon: HMONITOR) -> Option<Option<HdrScreen>> {
    unsafe {
        let f: IDXGIFactory1 = CreateDXGIFactory1().ok()?;
        let d = (0..).map_while(|i| f.EnumAdapters1(i).ok()).find_map(|a| {
            (0..)
                .map_while(|j| a.EnumOutputs(j).ok())
                .filter_map(|o| o.cast::<IDXGIOutput6>().ok()?.GetDesc1().ok())
                .find(|d| d.Monitor == mon)
        })?;
        if d.ColorSpace != DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020 {
            return Some(None);
        }
        let target = target_of(&d.DeviceName)?;
        let white = white_of(target)?;
        Some(Some(HdrScreen { white, peak: (d.MaxLuminance.clamp(400.0, 4000.0) / 80.0 / white).max(1.5), target }))
    }
}

impl HdrScreen {
    /// The "SDR brightness" slider in Windows may have moved. Returns whether it did.
    pub fn refresh(&mut self) -> bool {
        match white_of(self.target) {
            Some(w) if w != self.white => {
                self.peak *= self.white / w;
                self.white = w;
                true
            }
            _ => false,
        }
    }
}

/// Find the number Windows uses for the brightness of a screen name (\\.\DISPLAY1).
fn target_of(name: &[u16; 32]) -> Option<(LUID, u32)> {
    unsafe {
        let (mut np, mut nm) = (0, 0);
        GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut np, &mut nm).ok().ok()?;
        let (mut p, mut m) =
            (vec![DISPLAYCONFIG_PATH_INFO::default(); np as usize], vec![DISPLAYCONFIG_MODE_INFO::default(); nm as usize]);
        QueryDisplayConfig(QDC_ONLY_ACTIVE_PATHS, &mut np, p.as_mut_ptr(), &mut nm, m.as_mut_ptr(), None).ok().ok()?;
        p[..np as usize].iter().find_map(|p| {
            let mut n = DISPLAYCONFIG_SOURCE_DEVICE_NAME::default();
            n.header = DISPLAYCONFIG_DEVICE_INFO_HEADER {
                r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
                size: size_of_val(&n) as u32,
                adapterId: p.sourceInfo.adapterId,
                id: p.sourceInfo.id,
            };
            (DisplayConfigGetDeviceInfo(&mut n.header) == 0 && n.viewGdiDeviceName == *name)
                .then_some((p.targetInfo.adapterId, p.targetInfo.id))
        })
    }
}

fn white_of((adapter, id): (LUID, u32)) -> Option<f32> {
    let mut w = DISPLAYCONFIG_SDR_WHITE_LEVEL::default();
    w.header = DISPLAYCONFIG_DEVICE_INFO_HEADER {
        r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL,
        size: size_of_val(&w) as u32,
        adapterId: adapter,
        id,
    };
    (unsafe { DisplayConfigGetDeviceInfo(&mut w.header) } == 0 && w.SDRWhiteLevel > 0).then_some(w.SDRWhiteLevel as f32 / 1000.0)
}

#[repr(C)]
struct State {
    white: f32,
    peak: f32,
    knee: f32,
    pad: f32,
    size: [u32; 2],
    blocks: [u32; 2],
}

/// Converts a 16 bit HDR picture to a normal 8 bit one, on the GPU.
pub struct Converter {
    d3d: ID3D11Device,
    ctx: ID3D11DeviceContext,
    quad: ID3D11VertexShader,
    convert: ID3D11PixelShader,
    measure: ID3D11PixelShader,
    state: ID3D11Buffer,
    out: ID3D11Texture2D,
    out_view: ID3D11RenderTargetView,
    block_view: ID3D11RenderTargetView,
    block: ID3D11Texture2D,
    read: ID3D11Texture2D,
    pending: bool,
    counter: u32,
    size: (u32, u32),
    /// The brightest value so far. For a normal game this stays 1 and the picture does not change.
    pub brightest: f32,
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

impl Converter {
    pub fn new(d3d: &ID3D11Device, size: (u32, u32), brightest: f32) -> Result<Self> {
        unsafe {
            let (mut quad, mut convert, mut measure, mut state, mut out_view, mut block_view) =
                (None, None, None, None, None, None);
            d3d.CreateVertexShader(include_bytes!("hdr_quad.cso"), None, Some(&mut quad))?;
            d3d.CreatePixelShader(include_bytes!("hdr_convert.cso"), None, Some(&mut convert))?;
            d3d.CreatePixelShader(include_bytes!("hdr_measure.cso"), None, Some(&mut measure))?;
            let b = D3D11_BUFFER_DESC {
                ByteWidth: size_of::<State>() as u32,
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                ..Default::default()
            };
            d3d.CreateBuffer(&b, None, Some(&mut state))?;
            let out = texture(d3d, size, DXGI_FORMAT_B8G8R8A8_UNORM, false)?;
            let block = texture(d3d, BLOCKS, DXGI_FORMAT_R32_FLOAT, false)?;
            d3d.CreateRenderTargetView(&out, None, Some(&mut out_view))?;
            d3d.CreateRenderTargetView(&block, None, Some(&mut block_view))?;
            Ok(Self {
                d3d: d3d.clone(),
                ctx: d3d.GetImmediateContext()?,
                quad: quad.unwrap(),
                convert: convert.unwrap(),
                measure: measure.unwrap(),
                state: state.unwrap(),
                out,
                out_view: out_view.unwrap(),
                block_view: block_view.unwrap(),
                block,
                read: texture(d3d, BLOCKS, DXGI_FORMAT_R32_FLOAT, true)?,
                pending: false,
                counter: 0,
                size,
                brightest,
            })
        }
    }

    pub fn size(&self) -> (u32, u32) {
        self.size
    }

    /// Returns the converted picture. Four times a second it also checks how bright the game gets.
    pub fn run(&mut self, from: &ID3D11Texture2D, s: HdrScreen) -> Result<&ID3D11Texture2D> {
        unsafe {
            self.read_measurement(s);
            // Slightly above 1 is rounding, not HDR.
            let hdr = self.brightest > 1.02;
            let st = State {
                white: s.white,
                peak: self.brightest,
                knee: if hdr { KNEE } else { 1e9 },
                pad: 0.0,
                size: self.size.into(),
                blocks: BLOCKS.into(),
            };
            let c = &self.ctx;
            c.UpdateSubresource(&self.state, 0, None, &st as *const _ as *const _, 0, 0);
            let mut v = None;
            self.d3d.CreateShaderResourceView(from, None, Some(&mut v))?;
            c.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            c.VSSetShader(&self.quad, None);
            c.PSSetConstantBuffers(0, Some(&[Some(self.state.clone())]));
            c.PSSetShaderResources(0, Some(&[v]));
            if self.counter.is_multiple_of(15) && !self.pending {
                self.draw(&self.measure, &self.block_view, BLOCKS);
                c.CopyResource(&self.read, &self.block);
                self.pending = true;
            }
            self.counter = self.counter.wrapping_add(1);
            self.draw(&self.convert, &self.out_view, self.size);
            // Let go, otherwise the next step can't read the picture.
            c.OMSetRenderTargets(None, None);
            c.PSSetShaderResources(0, Some(&[None]));
            Ok(&self.out)
        }
    }

    fn draw(&self, s: &ID3D11PixelShader, dest: &ID3D11RenderTargetView, size: (u32, u32)) {
        unsafe {
            let p = D3D11_VIEWPORT { Width: size.0 as f32, Height: size.1 as f32, MaxDepth: 1.0, ..Default::default() };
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

/// A software device without a GPU, for the tests.
#[cfg(test)]
fn test_gpu() -> ID3D11Device {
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

#[cfg(test)]
mod test {
    use super::*;
    /// Convert a picture with these brightnesses (in nits, gray) and return the gray values.
    fn gray(nits: &[f32], extra: Option<[f32; 3]>) -> (Vec<u8>, [u8; 3]) {
        let d3d = test_gpu();
        let (w, h) = (320u32, 40u32);
        let block = w as usize / (nits.len() + 1);
        let mut px = vec![0f32; (w * h * 4) as usize];
        for (i, p) in px.chunks_mut(4).enumerate() {
            let k = i % w as usize / block;
            let c = if k < nits.len() { [nits[k] / 80.0; 3] } else { extra.unwrap_or_default().map(|x| x / 80.0) };
            p[..3].copy_from_slice(&c);
        }
        let d = D3D11_TEXTURE2D_DESC {
            Width: w,
            Height: h,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_R32G32B32A32_FLOAT,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
            ..Default::default()
        };
        let mut t = None;
        let data = D3D11_SUBRESOURCE_DATA { pSysMem: px.as_ptr() as *const _, SysMemPitch: w * 16, SysMemSlicePitch: 0 };
        unsafe { d3d.CreateTexture2D(&d, Some(&data), Some(&mut t)).unwrap() };
        let s = HdrScreen { white: 3.0, peak: 1300.0 / 240.0, target: Default::default() };
        let mut o = Converter::new(&d3d, (w, h), 1.0).unwrap();
        let read = texture(&d3d, (w, h), DXGI_FORMAT_B8G8R8A8_UNORM, true).unwrap();
        // The measurement arrives a few frames later.
        for _ in 0..40 {
            o.run(t.as_ref().unwrap(), s).unwrap();
            unsafe { o.ctx.Flush() };
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        unsafe {
            o.ctx.CopyResource(&read, &o.out);
            let mut m = D3D11_MAPPED_SUBRESOURCE::default();
            o.ctx.Map(&read, 0, D3D11_MAP_READ, 0, Some(&mut m)).unwrap();
            let row = std::slice::from_raw_parts((m.pData as *const u8).add(20 * m.RowPitch as usize), w as usize * 4);
            let at = |k: usize| &row[(k * block + block / 2) * 4..][..3];
            ((0..nits.len()).map(|k| at(k)[0]).collect(), [at(nits.len())[2], at(nits.len())[1], at(nits.len())[0]])
        }
    }
    #[test]
    fn missing_screen_is_not_the_same_as_hdr_off() {
        assert!(screen(HMONITOR(0x7fff_fff0 as _)).is_none());
    }
    #[test]
    fn normal_game_stays_exactly_the_same() {
        // sRGB 0, 64, 127, 200 and 255 with white at 240 nits.
        let lin = |v: f32| if v <= 0.04045 * 255.0 { v / 255.0 / 12.92 } else { ((v / 255.0 + 0.055) / 1.055).powf(2.4) };
        let g = gray(&[0.0, 64.0, 127.0, 200.0, 255.0].map(|v| lin(v) * 240.0), None);
        assert_eq!(g.0, [0, 64, 127, 200, 255]);
    }
    #[test]
    fn hdr_keeps_detail_in_bright_parts() {
        let (g, orange) = gray(&[40.0, 80.0, 160.0, 240.0, 400.0, 700.0, 1300.0], Some([1000.0, 500.0, 100.0]));
        println!("{g:?} {orange:?}");
        assert!(g.windows(2).all(|w| w[1] >= w[0] + 2), "{g:?}");
        assert!(g[1] < 170, "80 nits should not be almost white: {g:?}");
        assert!(g[6] - g[3] >= 15, "bright and normal white should differ: {g:?}");
        assert!(g[3] >= 225 && g[6] >= 253, "{g:?}");
        assert!(orange[0] > orange[1] + 40 && orange[1] > orange[2] + 40, "{orange:?}");
    }
}
