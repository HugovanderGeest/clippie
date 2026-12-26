//! Nepspel om de clipper mee te testen: D3D11, flip-model, met een meetbaar patroon.
//! testspel x y breed hoog fps seconden [bodem|voor]
//!
//! Elke hele seconde een witte flits van 100 ms en, alleen op een apparaat dat op mute staat, een toon.
//! HDR=1     een echt HDR-venster, met een trap van bekende helderheid
//! WISSEL=1  spring steeds tussen volledig scherm en een venster, zoals een spel bij Alt+Enter
use clipper::geluid::apparaten;
use clipper::tijd::{SEC, nu};
use std::time::Duration;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::{Common::*, *};
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::CLSCTX_ALL;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

extern "system" fn wnd(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match m {
        WM_ACTIVATE => println!("{:.1} activatie {}", nu() as f64 / 1e7 % 1000.0, w.0 & 0xffff),
        WM_KILLFOCUS => {
            std::thread::spawn(|| unsafe {
                std::thread::sleep(Duration::from_millis(50));
                let mut k = [0u16; 64];
                let n = GetClassNameW(GetForegroundWindow(), &mut k);
                println!("{:.1} FOCUS KWIJT aan {}", nu() as f64 / 1e7 % 1000.0, String::from_utf16_lossy(&k[..n as usize]));
            });
        }
        WM_SIZE if w.0 == 1 => println!("GEMINIMALISEERD"),
        WM_KEYDOWN => println!("{:.1} toets {}", nu() as f64 / 1e7 % 1000.0, w.0),
        WM_DESTROY => unsafe { PostQuitMessage(0) },
        _ => {}
    }
    unsafe { DefWindowProcW(h, m, w, l) }
}

fn toon(sec: f32) -> Result<()> {
    unsafe {
        let lijst = apparaten()?.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)?;
        for i in 0..lijst.GetCount()? {
            let d = lijst.Item(i)?;
            if !d.Activate::<Endpoints::IAudioEndpointVolume>(CLSCTX_ALL, None)?.GetMute()?.as_bool() {
                continue;
            }
            println!("toon op gemute: {}", clipper::geluid::naam(&d));
            // Zoals een spel het doet: steeds zo weinig mogelijk vooruit schrijven.
            let c: IAudioClient = d.Activate(CLSCTX_ALL, None)?;
            let f = WAVEFORMATEX {
                wFormatTag: 1,
                nChannels: 2,
                nSamplesPerSec: 48000,
                nAvgBytesPerSec: 192000,
                nBlockAlign: 4,
                wBitsPerSample: 16,
                cbSize: 0,
            };
            c.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_EVENTCALLBACK | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
                0,
                0,
                &f,
                None,
            )?;
            let sein = CreateEventW(None, false, false, None)?;
            c.SetEventHandle(sein)?;
            let r: IAudioRenderClient = c.GetService()?;
            let n = c.GetBufferSize()?;
            c.Start()?;
            let t0 = nu();
            while nu() - t0 < (sec * SEC as f32) as i64 {
                WaitForSingleObject(sein, 100);
                let (wacht, start) = (c.GetCurrentPadding()?, nu());
                let vrij = 480u32.saturating_sub(wacht).min(n - wacht);
                if vrij == 0 {
                    continue;
                }
                let b = std::slice::from_raw_parts_mut(r.GetBuffer(vrij)? as *mut i16, vrij as usize * 2);
                for (i, s) in b.chunks_mut(2).enumerate() {
                    let t = start + (wacht as i64 + i as i64) * SEC / 48000;
                    let v = if t % SEC < SEC / 10 {
                        ((t % SEC) as f64 / 1e7 * 3000.0 * std::f64::consts::TAU).sin() * 12000.0
                    } else {
                        0.0
                    };
                    s.fill(v as i16);
                }
                r.ReleaseBuffer(vrij, 0)?;
            }
            return Ok(());
        }
    }
    println!("geen gemute apparaat: geen toon");
    Ok(())
}

/// De helderheid in nits van elk blokje op de HDR-trap.
const TRAP: [f32; 13] = [10., 20., 40., 80., 120., 160., 200., 240., 300., 400., 600., 1000., 1300.];

fn main() -> Result<()> {
    init_mta()?;
    let a: Vec<String> = std::env::args().skip(1).collect();
    let g = |i: usize| a[i].parse::<f32>().unwrap();
    let (x, y, b, h, fps, sec) = (g(0) as i32, g(1) as i32, g(2) as i32, g(3) as i32, g(4), g(5));
    let voor = a.get(6).is_some_and(|s| s == "voor");
    std::thread::spawn(move || {
        if let Err(e) = toon(sec) {
            println!("toon: {e}")
        }
    });
    unsafe {
        _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let k = WNDCLASSW { lpfnWndProc: Some(wnd), lpszClassName: w!("ClipperTestspel"), ..Default::default() };
        RegisterClassW(&k);
        let ex = if voor { WINDOW_EX_STYLE(0) } else { WS_EX_NOACTIVATE };
        let w = CreateWindowExW(ex, k.lpszClassName, w!("Clipper testspel"), WS_POPUP, x, y, b, h, None, None, None, None)?;
        _ = SetWindowPos(
            w,
            Some(if voor { HWND_TOP } else { HWND_BOTTOM }),
            x,
            y,
            b,
            h,
            if voor { SWP_SHOWWINDOW } else { SWP_SHOWWINDOW | SWP_NOACTIVATE },
        );
        if voor {
            _ = SetForegroundWindow(w);
        }
        let f: IDXGIFactory6 = CreateDXGIFactory1()?;
        let kaart: IDXGIAdapter1 = f.EnumAdapterByGpuPreference(0, DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE)?;
        let (mut dev, mut ctx) = (None, None);
        D3D11CreateDevice(
            &kaart,
            D3D_DRIVER_TYPE_UNKNOWN,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut dev),
            None,
            Some(&mut ctx),
        )?;
        let (dev, ctx) = (dev.unwrap(), ctx.unwrap().cast::<ID3D11DeviceContext1>()?);
        // scRGB: 1.0 is 80 nits. Wit zetten we op 240 nits.
        let hdr = std::env::var("HDR").is_ok();
        let sd = DXGI_SWAP_CHAIN_DESC1 {
            Width: b as u32,
            Height: h as u32,
            Format: if hdr { DXGI_FORMAT_R16G16B16A16_FLOAT } else { DXGI_FORMAT_B8G8R8A8_UNORM },
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: 3,
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
            Flags: DXGI_SWAP_CHAIN_FLAG_ALLOW_TEARING.0 as u32,
            ..Default::default()
        };
        let sc = f.CreateSwapChainForHwnd(&dev, w, &sd, None, None)?;
        if hdr {
            sc.cast::<IDXGISwapChain3>()?.SetColorSpace1(DXGI_COLOR_SPACE_RGB_FULL_G10_NONE_P709)?;
        }
        let (t0, mut n, mut volgende) = (nu(), 0u64, nu());
        let (wissel, mut gewisseld, mut stand) = (std::env::var("WISSEL").is_ok(), nu(), 0usize);
        let mut m = MSG::default();
        while nu() - t0 < (sec * SEC as f32) as i64 {
            while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&m);
            }
            if wissel && nu() - gewisseld > SEC * 7 / 10 {
                (gewisseld, stand) = (nu(), stand + 1);
                let (stijl, bb, hh) = [
                    (WS_POPUP, b, h),
                    (WS_OVERLAPPEDWINDOW, b - 160, h - 90),
                    (WS_POPUP, 1920, 1080),
                    (WS_OVERLAPPEDWINDOW, 1280, 720),
                    (WS_OVERLAPPEDWINDOW, b, h),
                ][stand % 5];
                SetWindowLongPtrW(w, GWL_STYLE, (stijl | WS_VISIBLE).0 as isize);
                _ = SetWindowPos(w, Some(HWND_BOTTOM), x, y, bb, hh, SWP_NOACTIVATE | SWP_FRAMECHANGED | SWP_NOOWNERZORDER);
                let mut r = RECT::default();
                GetClientRect(w, &mut r)?;
                ctx.ClearState();
                sc.ResizeBuffers(0, r.right as u32, r.bottom as u32, DXGI_FORMAT_UNKNOWN, DXGI_SWAP_CHAIN_FLAG_ALLOW_TEARING)?;
            }
            let bb: ID3D11Texture2D = sc.GetBuffer(0)?;
            let mut rtv = None;
            dev.CreateRenderTargetView(&bb, None, Some(&mut rtv))?;
            let rtv = rtv.unwrap();
            let t = nu();
            ctx.ClearRenderTargetView(&rtv, &[0.1, 0.1, 0.1, 1.0]);
            let v = |k: [f32; 4], x0: f32, y0: f32, x1: f32, y1: f32| {
                let r = RECT {
                    left: (x0 * b as f32) as i32,
                    top: (y0 * h as f32) as i32,
                    right: (x1 * b as f32) as i32,
                    bottom: (y1 * h as f32) as i32,
                };
                let k = if hdr { [k[0].powf(2.2) * 3.0, k[1].powf(2.2) * 3.0, k[2].powf(2.2) * 3.0, 1.0] } else { k };
                ctx.ClearView(&rtv, &k, Some(&[r]));
            };
            // Kleurvlakken: rood, groen, blauw, middengrijs.
            for (i, k) in [[1., 0., 0., 1.], [0., 1., 0., 1.], [0., 0., 1., 1.], [0.5, 0.5, 0.5, 1.]].into_iter().enumerate() {
                v(k, 0.05 + i as f32 * 0.1, 0.05, 0.13 + i as f32 * 0.1, 0.2);
            }
            if hdr {
                for (i, nits) in TRAP.into_iter().enumerate() {
                    let g = (nits / 240.0f32).powf(1.0 / 2.2);
                    v([g, g, g, 1.], 0.02 + i as f32 * 0.04, 0.25, 0.06 + i as f32 * 0.04, 0.35);
                }
            }
            // Flits aan het begin van elke seconde.
            if t % SEC < SEC / 10 {
                v([1.; 4], 0.6, 0.05, 0.95, 0.35);
            }
            // Tijd in ms (24 bits) als blokjes.
            let ms = (t / 10_000) & 0xff_ffff;
            for i in 0..24 {
                if ms >> i & 1 == 1 {
                    v([1.; 4], 0.02 + i as f32 * 0.04, 0.45, 0.05 + i as f32 * 0.04, 0.55);
                }
            }
            // Bewegende balk.
            let p = (t % (2 * SEC)) as f32 / (2 * SEC) as f32;
            v([1., 0.8, 0., 1.], p * 0.95, 0.7, p * 0.95 + 0.03, 0.95);
            sc.Present(0, DXGI_PRESENT_ALLOW_TEARING).ok()?;
            n += 1;
            volgende += (1e7 / fps as f64) as i64;
            let over = volgende - nu();
            if over > 2 * SEC / 1000 {
                std::thread::sleep(Duration::from_micros(over as u64 / 10 - 1500));
            }
            while nu() < volgende {
                std::hint::spin_loop();
            }
            if over < -SEC / 20 {
                volgende = nu();
            }
        }
        println!("{:.1} einde", nu() as f64 / 1e7 % 1000.0);
        println!("{:.1} beelden/s", n as f64 / ((nu() - t0) as f64 / 1e7));
    }
    Ok(())
}
