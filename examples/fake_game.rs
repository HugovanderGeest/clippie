//! Fake game to test Clippie with: D3D11, flip model, with a pattern you can measure.
//! fake_game x y width height fps seconds [back|front]
//! fake_game tone seconds      only an inaudible tone of 23 kHz, like another program next to the game
//!
//! Every whole second a white flash of 100 ms and, only on a device that is muted, a tone. Without
//! such a device the game makes an inaudible tone of 22 kHz.
//! HDR=1     a real HDR window, with steps of known brightness
//! CHILD=1   a second process of the game also makes a tone, of 23 kHz
//! SILENT=1  no sound at all
//! SWITCH=1  keep jumping between fullscreen and a window, like a game does on Alt+Enter
use clippie::audio::devices;
use clippie::clock::{SEC, now};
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
        WM_ACTIVATE => println!("{:.1} activated {}", now() as f64 / 1e7 % 1000.0, w.0 & 0xffff),
        WM_KILLFOCUS => {
            std::thread::spawn(|| unsafe {
                std::thread::sleep(Duration::from_millis(50));
                let mut k = [0u16; 64];
                let n = GetClassNameW(GetForegroundWindow(), &mut k);
                println!("{:.1} LOST FOCUS to {}", now() as f64 / 1e7 % 1000.0, String::from_utf16_lossy(&k[..n as usize]));
            });
        }
        WM_SIZE if w.0 == 1 => println!("MINIMIZED"),
        WM_KEYDOWN => println!("{:.1} key {}", now() as f64 / 1e7 % 1000.0, w.0),
        WM_DESTROY => unsafe { PostQuitMessage(0) },
        _ => {}
    }
    unsafe { DefWindowProcW(h, m, w, l) }
}

/// Play `wave` (time to amplitude) the way a game does it: always write as little ahead as possible.
fn play(d: &IMMDevice, sec: f32, wave: impl Fn(i64) -> f64) -> Result<()> {
    unsafe {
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
        let signal = CreateEventW(None, false, false, None)?;
        c.SetEventHandle(signal)?;
        let r: IAudioRenderClient = c.GetService()?;
        let n = c.GetBufferSize()?;
        c.Start()?;
        let t0 = now();
        while now() - t0 < (sec * SEC as f32) as i64 {
            WaitForSingleObject(signal, 100);
            let (queued, start) = (c.GetCurrentPadding()?, now());
            let free = 480u32.saturating_sub(queued).min(n - queued);
            if free == 0 {
                continue;
            }
            let b = std::slice::from_raw_parts_mut(r.GetBuffer(free)? as *mut i16, free as usize * 2);
            for (i, s) in b.chunks_mut(2).enumerate() {
                s.fill(wave(start + (queued as i64 + i as i64) * SEC / 48000) as i16);
            }
            r.ReleaseBuffer(free, 0)?;
        }
        Ok(())
    }
}

fn sine(hz: f64, t: i64) -> f64 {
    ((t % SEC) as f64 / 1e7 * hz * std::f64::consts::TAU).sin()
}

/// A tone nobody can hear: far too high and almost without volume. The recording does pick it up.
fn inaudible(hz: f64, sec: f32) -> Result<()> {
    let d = unsafe { devices()?.GetDefaultAudioEndpoint(eRender, eConsole)? };
    let begin = now();
    play(&d, sec, |t| {
        let fade = ((t - begin) as f64 / SEC as f64).min(sec as f64 - (t - begin) as f64 / SEC as f64).clamp(0.0, 1.0);
        (sine(hz, t) * 40.0 * fade).round()
    })
}

/// Tones at the start of every second, on a muted device. Without one: something nobody can hear.
fn game_sound(sec: f32) -> Result<()> {
    unsafe {
        let list = devices()?.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)?;
        for i in 0..list.GetCount()? {
            let d = list.Item(i)?;
            if d.Activate::<Endpoints::IAudioEndpointVolume>(CLSCTX_ALL, None)?.GetMute()?.as_bool() {
                println!("tone on muted device: {}", clippie::audio::name(&d));
                return play(&d, sec, |t| if t % SEC < SEC / 10 { sine(3000.0, t) * 12000.0 } else { 0.0 });
            }
        }
    }
    println!("no muted device: inaudible tone");
    inaudible(22_000.0, sec)
}

/// Brightness in nits of each block on the HDR ladder.
const LADDER: [f32; 13] = [10., 20., 40., 80., 120., 160., 200., 240., 300., 400., 600., 1000., 1300.];

fn main() -> Result<()> {
    init_mta()?;
    let a: Vec<String> = std::env::args().skip(1).collect();
    let g = |i: usize| a[i].parse::<f32>().unwrap();
    if a[0] == "tone" {
        return inaudible(23_000.0, g(1));
    }
    let (x, y, w, h, fps, sec) = (g(0) as i32, g(1) as i32, g(2) as i32, g(3) as i32, g(4), g(5));
    let front = a.get(6).is_some_and(|s| s == "front");
    if std::env::var("CHILD").is_ok() {
        let me = std::env::current_exe().unwrap();
        let mut child = std::process::Command::new(me).args(["tone", &a[5]]).spawn().unwrap();
        std::thread::spawn(move || child.wait());
    }
    if std::env::var("SILENT").is_err() {
        std::thread::spawn(move || {
            if let Err(e) = game_sound(sec) {
                println!("tone: {e}");
            }
        });
    }
    unsafe {
        _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let k = WNDCLASSW { lpfnWndProc: Some(wnd), lpszClassName: w!("ClippieFakeGame"), ..Default::default() };
        RegisterClassW(&k);
        let ex = if front { WINDOW_EX_STYLE(0) } else { WS_EX_NOACTIVATE };
        let win = CreateWindowExW(ex, k.lpszClassName, w!("Clippie fake game"), WS_POPUP, x, y, w, h, None, None, None, None)?;
        _ = SetWindowPos(
            win,
            Some(if front { HWND_TOP } else { HWND_BOTTOM }),
            x,
            y,
            w,
            h,
            if front { SWP_SHOWWINDOW } else { SWP_SHOWWINDOW | SWP_NOACTIVATE },
        );
        if front {
            _ = SetForegroundWindow(win);
        }
        let f: IDXGIFactory6 = CreateDXGIFactory1()?;
        let gpu: IDXGIAdapter1 = f.EnumAdapterByGpuPreference(0, DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE)?;
        let (mut dev, mut ctx) = (None, None);
        D3D11CreateDevice(
            &gpu,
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
        // scRGB: 1.0 is 80 nits. We put white at 240 nits.
        let hdr = std::env::var("HDR").is_ok();
        let sd = DXGI_SWAP_CHAIN_DESC1 {
            Width: w as u32,
            Height: h as u32,
            Format: if hdr { DXGI_FORMAT_R16G16B16A16_FLOAT } else { DXGI_FORMAT_B8G8R8A8_UNORM },
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: 3,
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
            Flags: DXGI_SWAP_CHAIN_FLAG_ALLOW_TEARING.0 as u32,
            ..Default::default()
        };
        let sc = f.CreateSwapChainForHwnd(&dev, win, &sd, None, None)?;
        if hdr {
            sc.cast::<IDXGISwapChain3>()?.SetColorSpace1(DXGI_COLOR_SPACE_RGB_FULL_G10_NONE_P709)?;
        }
        let (t0, mut n, mut due) = (now(), 0u64, now());
        let (switch, mut switched, mut state) = (std::env::var("SWITCH").is_ok(), now(), 0usize);
        let mut m = MSG::default();
        while now() - t0 < (sec * SEC as f32) as i64 {
            while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&m);
            }
            if switch && now() - switched > SEC * 7 / 10 {
                (switched, state) = (now(), state + 1);
                let (style, bb, hh) = [
                    (WS_POPUP, w, h),
                    (WS_OVERLAPPEDWINDOW, w - 160, h - 90),
                    (WS_POPUP, 1920, 1080),
                    (WS_OVERLAPPEDWINDOW, 1280, 720),
                    (WS_OVERLAPPEDWINDOW, w, h),
                ][state % 5];
                SetWindowLongPtrW(win, GWL_STYLE, (style | WS_VISIBLE).0 as isize);
                _ = SetWindowPos(win, Some(HWND_BOTTOM), x, y, bb, hh, SWP_NOACTIVATE | SWP_FRAMECHANGED | SWP_NOOWNERZORDER);
                let mut r = RECT::default();
                GetClientRect(win, &mut r)?;
                ctx.ClearState();
                sc.ResizeBuffers(0, r.right as u32, r.bottom as u32, DXGI_FORMAT_UNKNOWN, DXGI_SWAP_CHAIN_FLAG_ALLOW_TEARING)?;
            }
            let bb: ID3D11Texture2D = sc.GetBuffer(0)?;
            let mut rtv = None;
            dev.CreateRenderTargetView(&bb, None, Some(&mut rtv))?;
            let rtv = rtv.unwrap();
            let t = now();
            ctx.ClearRenderTargetView(&rtv, &[0.1, 0.1, 0.1, 1.0]);
            let v = |k: [f32; 4], x0: f32, y0: f32, x1: f32, y1: f32| {
                let r = RECT {
                    left: (x0 * w as f32) as i32,
                    top: (y0 * h as f32) as i32,
                    right: (x1 * w as f32) as i32,
                    bottom: (y1 * h as f32) as i32,
                };
                let k = if hdr { [k[0].powf(2.2) * 3.0, k[1].powf(2.2) * 3.0, k[2].powf(2.2) * 3.0, 1.0] } else { k };
                ctx.ClearView(&rtv, &k, Some(&[r]));
            };
            // Color patches: red, green, blue, middle gray.
            for (i, k) in [[1., 0., 0., 1.], [0., 1., 0., 1.], [0., 0., 1., 1.], [0.5, 0.5, 0.5, 1.]].into_iter().enumerate() {
                v(k, 0.05 + i as f32 * 0.1, 0.05, 0.13 + i as f32 * 0.1, 0.2);
            }
            if hdr {
                for (i, nits) in LADDER.into_iter().enumerate() {
                    let g = (nits / 240.0f32).powf(1.0 / 2.2);
                    v([g, g, g, 1.], 0.02 + i as f32 * 0.04, 0.25, 0.06 + i as f32 * 0.04, 0.35);
                }
            }
            // Flash at the start of every second.
            if t % SEC < SEC / 10 {
                v([1.; 4], 0.6, 0.05, 0.95, 0.35);
            }
            // Time in ms (24 bits) as blocks.
            let ms = (t / 10_000) & 0xff_ffff;
            for i in 0..24 {
                if ms >> i & 1 == 1 {
                    v([1.; 4], 0.02 + i as f32 * 0.04, 0.45, 0.05 + i as f32 * 0.04, 0.55);
                }
            }
            // Moving bar.
            let p = (t % (2 * SEC)) as f32 / (2 * SEC) as f32;
            v([1., 0.8, 0., 1.], p * 0.95, 0.7, p * 0.95 + 0.03, 0.95);
            sc.Present(0, DXGI_PRESENT_ALLOW_TEARING).ok()?;
            n += 1;
            due += (1e7 / fps as f64) as i64;
            let rest = due - now();
            if rest > 2 * SEC / 1000 {
                std::thread::sleep(Duration::from_micros(rest as u64 / 10 - 1500));
            }
            while now() < due {
                std::hint::spin_loop();
            }
            if rest < -SEC / 20 {
                due = now();
            }
        }
        println!("{:.1} done", now() as f64 / 1e7 % 1000.0);
        println!("{:.1} frames/s", n as f64 / ((now() - t0) as f64 / 1e7));
    }
    Ok(())
}
