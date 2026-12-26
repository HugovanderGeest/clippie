//! Beeld van een HDR-scherm omzetten naar gewoon beeld.
//!
//! Vraag je Windows op een HDR-scherm om gewoon 8 bit beeld, dan kapt hij van een HDR-spel alles boven
//! 80 nits af tot puur wit. Daarom nemen we daar 16 bit op en rekenen we het zelf om: wit in het spel
//! wordt wit in de clip, en wat nog feller is loopt daar rustig naartoe.
use windows::Win32::Devices::Display::*;
use windows::Win32::Foundation::LUID;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Graphics::Gdi::HMONITOR;
use windows::core::*;

const BLOKKEN: (u32, u32) = (40, 20);
/// Tot dit deel van wit blijft een HDR-beeld precies zoals het is.
const KNIE: f32 = 0.7;

/// Een scherm waarop HDR aanstaat.
#[derive(Clone, Copy, Debug)]
pub struct Scherm {
    /// Hoe fel gewoon wit is, in stappen van 80 nits.
    pub wit: f32,
    /// Hoe fel het scherm kan, ten opzichte van dat wit.
    pub piek: f32,
    doel: (LUID, u32),
}

/// Staat HDR aan op dit scherm?
///
/// `None`: nu niet te zeggen. Terwijl een spel van schermstand wisselt is het scherm heel even weg;
/// vraag het dan zo nog eens. `Some(None)`: HDR staat zeker uit.
pub fn scherm(mon: HMONITOR) -> Option<Option<Scherm>> {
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
        let doel = doel_van(&d.DeviceName)?;
        let wit = wit_van(doel)?;
        Some(Some(Scherm { wit, piek: (d.MaxLuminance.clamp(400.0, 4000.0) / 80.0 / wit).max(1.5), doel }))
    }
}

impl Scherm {
    /// De schuif "SDR-helderheid" in Windows kan tussendoor verzet zijn. Geeft terug of dat zo is.
    pub fn ververs(&mut self) -> bool {
        match wit_van(self.doel) {
            Some(w) if w != self.wit => {
                self.piek *= self.wit / w;
                self.wit = w;
                true
            }
            _ => false,
        }
    }
}

/// Zoek bij een schermnaam (\\.\DISPLAY1) het nummer waarmee Windows de helderheid geeft.
fn doel_van(naam: &[u16; 32]) -> Option<(LUID, u32)> {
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
            (DisplayConfigGetDeviceInfo(&mut n.header) == 0 && n.viewGdiDeviceName == *naam)
                .then_some((p.targetInfo.adapterId, p.targetInfo.id))
        })
    }
}

fn wit_van((adapter, id): (LUID, u32)) -> Option<f32> {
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
struct Stand {
    wit: f32,
    piek: f32,
    knie: f32,
    leeg: f32,
    maat: [u32; 2],
    blokken: [u32; 2],
}

/// Rekent 16 bit HDR-beeld om naar gewoon 8 bit beeld, op de videokaart.
pub struct Omzetter {
    d3d: ID3D11Device,
    ctx: ID3D11DeviceContext,
    vlak: ID3D11VertexShader,
    zet_om: ID3D11PixelShader,
    meet: ID3D11PixelShader,
    stand: ID3D11Buffer,
    uit: ID3D11Texture2D,
    uit_v: ID3D11RenderTargetView,
    blok_v: ID3D11RenderTargetView,
    blok: ID3D11Texture2D,
    lees: ID3D11Texture2D,
    onderweg: bool,
    teller: u32,
    maat: (u32, u32),
    /// Het felste tot nu toe. Bij een gewoon spel blijft dit 1 en verandert er niets aan het beeld.
    pub gezien: f32,
}

fn textuur(d3d: &ID3D11Device, maat: (u32, u32), f: DXGI_FORMAT, lezen: bool) -> Result<ID3D11Texture2D> {
    let d = D3D11_TEXTURE2D_DESC {
        Width: maat.0,
        Height: maat.1,
        MipLevels: 1,
        ArraySize: 1,
        Format: f,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: if lezen { D3D11_USAGE_STAGING } else { D3D11_USAGE_DEFAULT },
        BindFlags: if lezen { 0 } else { D3D11_BIND_RENDER_TARGET.0 as u32 },
        CPUAccessFlags: if lezen { D3D11_CPU_ACCESS_READ.0 as u32 } else { 0 },
        MiscFlags: 0,
    };
    let mut t = None;
    unsafe { d3d.CreateTexture2D(&d, None, Some(&mut t))? };
    Ok(t.unwrap())
}

impl Omzetter {
    pub fn nieuw(d3d: &ID3D11Device, maat: (u32, u32), gezien: f32) -> Result<Self> {
        unsafe {
            let (mut vlak, mut zet_om, mut meet, mut stand, mut uit_v, mut blok_v) = (None, None, None, None, None, None);
            d3d.CreateVertexShader(include_bytes!("hdr_vlak.cso"), None, Some(&mut vlak))?;
            d3d.CreatePixelShader(include_bytes!("hdr_zet_om.cso"), None, Some(&mut zet_om))?;
            d3d.CreatePixelShader(include_bytes!("hdr_meet.cso"), None, Some(&mut meet))?;
            let b = D3D11_BUFFER_DESC {
                ByteWidth: size_of::<Stand>() as u32,
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                ..Default::default()
            };
            d3d.CreateBuffer(&b, None, Some(&mut stand))?;
            let uit = textuur(d3d, maat, DXGI_FORMAT_B8G8R8A8_UNORM, false)?;
            let blok = textuur(d3d, BLOKKEN, DXGI_FORMAT_R32_FLOAT, false)?;
            d3d.CreateRenderTargetView(&uit, None, Some(&mut uit_v))?;
            d3d.CreateRenderTargetView(&blok, None, Some(&mut blok_v))?;
            Ok(Self {
                d3d: d3d.clone(),
                ctx: d3d.GetImmediateContext()?,
                vlak: vlak.unwrap(),
                zet_om: zet_om.unwrap(),
                meet: meet.unwrap(),
                stand: stand.unwrap(),
                uit,
                uit_v: uit_v.unwrap(),
                blok_v: blok_v.unwrap(),
                blok,
                lees: textuur(d3d, BLOKKEN, DXGI_FORMAT_R32_FLOAT, true)?,
                onderweg: false,
                teller: 0,
                maat,
                gezien,
            })
        }
    }

    pub fn maat(&self) -> (u32, u32) {
        self.maat
    }

    /// Geeft het omgerekende beeld. Vier keer per seconde kijkt hij ook hoe fel het spel wordt.
    pub fn doe(&mut self, van: &ID3D11Texture2D, s: Scherm) -> Result<&ID3D11Texture2D> {
        unsafe {
            self.lees_meting(s);
            // Iets boven 1 is afronding, geen HDR.
            let hdr = self.gezien > 1.02;
            let st = Stand {
                wit: s.wit,
                piek: self.gezien,
                knie: if hdr { KNIE } else { 1e9 },
                leeg: 0.0,
                maat: self.maat.into(),
                blokken: BLOKKEN.into(),
            };
            let c = &self.ctx;
            c.UpdateSubresource(&self.stand, 0, None, &st as *const _ as *const _, 0, 0);
            let mut v = None;
            self.d3d.CreateShaderResourceView(van, None, Some(&mut v))?;
            c.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            c.VSSetShader(&self.vlak, None);
            c.PSSetConstantBuffers(0, Some(&[Some(self.stand.clone())]));
            c.PSSetShaderResources(0, Some(&[v]));
            if self.teller.is_multiple_of(15) && !self.onderweg {
                self.teken(&self.meet, &self.blok_v, BLOKKEN);
                c.CopyResource(&self.lees, &self.blok);
                self.onderweg = true;
            }
            self.teller = self.teller.wrapping_add(1);
            self.teken(&self.zet_om, &self.uit_v, self.maat);
            // Loslaten, anders kan de volgende stap het beeld niet lezen.
            c.OMSetRenderTargets(None, None);
            c.PSSetShaderResources(0, Some(&[None]));
            Ok(&self.uit)
        }
    }

    fn teken(&self, s: &ID3D11PixelShader, naar: &ID3D11RenderTargetView, maat: (u32, u32)) {
        unsafe {
            let p = D3D11_VIEWPORT { Width: maat.0 as f32, Height: maat.1 as f32, MaxDepth: 1.0, ..Default::default() };
            self.ctx.RSSetViewports(Some(&[p]));
            self.ctx.PSSetShader(s, None);
            self.ctx.OMSetRenderTargets(Some(&[Some(naar.clone())]), None);
            self.ctx.Draw(3, 0);
        }
    }

    /// Haal de vorige meting op, zonder ooit op de videokaart te wachten.
    fn lees_meting(&mut self, s: Scherm) {
        if !self.onderweg {
            return;
        }
        unsafe {
            let mut m = D3D11_MAPPED_SUBRESOURCE::default();
            if self.ctx.Map(&self.lees, 0, D3D11_MAP_READ, D3D11_MAP_FLAG_DO_NOT_WAIT.0 as u32, Some(&mut m)).is_err() {
                return;
            }
            self.onderweg = false;
            let felst = (0..BLOKKEN.1 as usize)
                .flat_map(|y| {
                    std::slice::from_raw_parts(
                        (m.pData as *const u8).add(y * m.RowPitch as usize) as *const f32,
                        BLOKKEN.0 as usize,
                    )
                })
                .fold(0f32, |a, b| a.max(*b));
            self.ctx.Unmap(&self.lees, 0);
            self.gezien = self.gezien.max(felst.min(s.piek));
        }
    }
}

/// Een rekenaar zonder videokaart, voor de tests.
#[cfg(test)]
fn proefkaart() -> ID3D11Device {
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
        .unwrap()
    };
    d.unwrap()
}

#[cfg(test)]
mod test {
    use super::*;
    /// Zet een beeld met deze helderheden (in nits, grijs) om en geef de grijswaarden terug.
    fn grijs(nits: &[f32], extra: Option<[f32; 3]>) -> (Vec<u8>, [u8; 3]) {
        let d3d = proefkaart();
        let (b, h) = (320u32, 40u32);
        let vak = b as usize / (nits.len() + 1);
        let mut px = vec![0f32; (b * h * 4) as usize];
        for (i, p) in px.chunks_mut(4).enumerate() {
            let k = i % b as usize / vak;
            let c = if k < nits.len() { [nits[k] / 80.0; 3] } else { extra.unwrap_or_default().map(|x| x / 80.0) };
            p[..3].copy_from_slice(&c);
        }
        let d = D3D11_TEXTURE2D_DESC {
            Width: b,
            Height: h,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_R32G32B32A32_FLOAT,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
            ..Default::default()
        };
        let mut t = None;
        let data = D3D11_SUBRESOURCE_DATA { pSysMem: px.as_ptr() as *const _, SysMemPitch: b * 16, SysMemSlicePitch: 0 };
        unsafe { d3d.CreateTexture2D(&d, Some(&data), Some(&mut t)).unwrap() };
        let s = Scherm { wit: 3.0, piek: 1300.0 / 240.0, doel: Default::default() };
        let mut o = Omzetter::nieuw(&d3d, (b, h), 1.0).unwrap();
        let lees = textuur(&d3d, (b, h), DXGI_FORMAT_B8G8R8A8_UNORM, true).unwrap();
        // De meting komt een paar beelden later binnen.
        for _ in 0..40 {
            o.doe(t.as_ref().unwrap(), s).unwrap();
            unsafe { o.ctx.Flush() };
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        unsafe {
            o.ctx.CopyResource(&lees, &o.uit);
            let mut m = D3D11_MAPPED_SUBRESOURCE::default();
            o.ctx.Map(&lees, 0, D3D11_MAP_READ, 0, Some(&mut m)).unwrap();
            let rij = std::slice::from_raw_parts((m.pData as *const u8).add(20 * m.RowPitch as usize), b as usize * 4);
            let at = |k: usize| &rij[(k * vak + vak / 2) * 4..][..3];
            ((0..nits.len()).map(|k| at(k)[0]).collect(), [at(nits.len())[2], at(nits.len())[1], at(nits.len())[0]])
        }
    }
    #[test]
    fn verdwenen_scherm_is_niet_hetzelfde_als_hdr_uit() {
        assert!(scherm(HMONITOR(0x7fff_fff0 as _)).is_none());
    }
    #[test]
    fn gewoon_spel_blijft_exact_gelijk() {
        // sRGB 0, 64, 127, 200 en 255 bij wit op 240 nits.
        let lin = |v: f32| if v <= 0.04045 * 255.0 { v / 255.0 / 12.92 } else { ((v / 255.0 + 0.055) / 1.055).powf(2.4) };
        let g = grijs(&[0.0, 64.0, 127.0, 200.0, 255.0].map(|v| lin(v) * 240.0), None);
        assert_eq!(g.0, [0, 64, 127, 200, 255]);
    }
    #[test]
    fn hdr_houdt_verschil_in_felle_delen() {
        let (g, oranje) = grijs(&[40.0, 80.0, 160.0, 240.0, 400.0, 700.0, 1300.0], Some([1000.0, 500.0, 100.0]));
        println!("{g:?} {oranje:?}");
        assert!(g.windows(2).all(|w| w[1] >= w[0] + 2), "{g:?}");
        assert!(g[1] < 170, "80 nits hoort niet bijna wit te zijn: {g:?}");
        assert!(g[6] - g[3] >= 15, "fel en gewoon wit horen te verschillen: {g:?}");
        assert!(g[3] >= 225 && g[6] >= 253, "{g:?}");
        assert!(oranje[0] > oranje[1] + 40 && oranje[1] > oranje[2] + 40, "{oranje:?}");
    }
}
