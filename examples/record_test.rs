//! Records the fake game the way the real clipper does, saves a clip and measures what it costs.
//! record_test out.mp4 warmup_sec clip_sec [screen]
//! HEIGHT=1080 FPS=30  something else than 720p at 60
use clipper::audio::Audio;
use clipper::capture::{Recording, Request};
use clipper::clip;
use clipper::clock::*;
use std::time::Duration;
use windows::Win32::Foundation::FILETIME;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::ProcessStatus::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::WindowsAndMessaging::FindWindowW;
use windows::core::*;

/// CPU time this program has used so far.
fn cpu() -> i64 {
    let (mut a, mut b, mut k, mut u) = (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
    unsafe { GetProcessTimes(GetCurrentProcess(), &mut a, &mut b, &mut k, &mut u).unwrap() };
    let f = |t: FILETIME| (t.dwHighDateTime as i64) << 32 | t.dwLowDateTime as i64;
    f(k) + f(u)
}

fn main() -> Result<()> {
    init_mta()?;
    let a: Vec<String> = std::env::args().collect();
    let (warm, len): (f32, f32) = (a[2].parse().unwrap(), a[3].parse().unwrap());
    let env = |name: &str, or: u32| std::env::var(name).ok().and_then(|v| v.parse().ok()).unwrap_or(or);
    let length = (len * SEC as f32) as i64;
    unsafe {
        MFStartup(MF_VERSION, MFSTARTUP_LITE)?;
        let h = FindWindowW(w!("ClipperFakeGame"), None)?;
        let g = Audio::start(len as i64 + 5, "auto", |s| println!("  {s}"));
        let mut o = Recording::start(
            h,
            Request {
                length,
                height: env("HEIGHT", 720),
                fps: env("FPS", 60),
                bitrate: clip::video_budget(20.0, 30),
                via_screen: a.get(4).is_some(),
            },
            |s| println!("  {s}"),
        );
        std::thread::sleep(Duration::from_secs(1));
        let (c0, t0) = (cpu(), now());
        std::thread::sleep(Duration::from_secs_f32(warm));
        if let Some(r) = o.done() {
            println!("RECORDING STOPPED: {r:?}");
            return r;
        }
        let pct = (cpu() - c0) as f64 / (now() - t0) as f64 * 100.0;
        let mut m = PROCESS_MEMORY_COUNTERS_EX::default();
        GetProcessMemoryInfo(GetCurrentProcess(), &mut m as *mut _ as *mut _, size_of_val(&m) as u32)?;
        println!("cpu {pct:.2}% of 1 core, ram {} MB (private {} MB)", m.WorkingSetSize >> 20, m.PrivateUsage >> 20);
        let end = now();
        std::thread::sleep(Duration::from_millis(150));
        let snapshot = o.buffer.lock().unwrap().grab(end - length, clip::video_bytes(20.0, 30));
        println!(
            "buffer {} KB, {} frames, header {} bytes",
            o.buffer.lock().unwrap().bytes() >> 10,
            snapshot.packets.len(),
            snapshot.header.len()
        );
        let from = snapshot.packets[0].time;
        let to = snapshot.packets.last().unwrap().time + snapshot.format.slot();
        let pc = g.system.lock().unwrap().cut(from, to);
        let mic = g.mic.lock().unwrap().cut(from, to);
        let t = now();
        clip::write(a[1].as_ref(), &snapshot, clip::Audio::Pcm(&clip::mix(&pc, &mic)))?;
        println!("clip of {:.2} s saved in {} ms", (to - from) as f64 / SEC as f64, (now() - t) / MS);
    }
    Ok(())
}
