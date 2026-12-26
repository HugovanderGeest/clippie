//! Records the fake game the way Clippie does, saves a clip and measures what it costs.
//! record_test out.mp4 warmup_sec clip_sec [screen]
//! HEIGHT=1080 FPS=30  something else than 720p at 60
//! SOUND="two clips"   one of the choices from settings.txt; also says how loud the inaudible tones are
use clippie::audio::{Audio, HZ, Sound};
use clippie::capture::{Recording, Request};
use clippie::clip;
use clippie::clock::*;
use std::time::Duration;
use windows::Win32::Foundation::FILETIME;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::ProcessStatus::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, GetWindowThreadProcessId};
use windows::core::*;

/// CPU time this program has used so far.
fn cpu() -> i64 {
    let (mut a, mut b, mut k, mut u) = (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
    unsafe { GetProcessTimes(GetCurrentProcess(), &mut a, &mut b, &mut k, &mut u).unwrap() };
    let f = |t: FILETIME| (t.dwHighDateTime as i64) << 32 | t.dwLowDateTime as i64;
    f(k) + f(u)
}

/// How loud a tone is in stereo audio (its share of the amplitude).
fn level(pcm: &[i16], tone: f64) -> f64 {
    let (mut re, mut im) = (0.0, 0.0);
    for (i, s) in pcm.iter().step_by(2).enumerate() {
        let (sin, cos) = (i as f64 / HZ as f64 * tone * std::f64::consts::TAU).sin_cos();
        (re, im) = (re + *s as f64 * cos, im + *s as f64 * sin);
    }
    (re * re + im * im).sqrt() * 4.0 / pcm.len() as f64
}

fn main() -> Result<()> {
    init_mta()?;
    let a: Vec<String> = std::env::args().collect();
    let (warm, len): (f32, f32) = (a[2].parse().unwrap(), a[3].parse().unwrap());
    let env = |name: &str, or: u32| std::env::var(name).ok().and_then(|v| v.parse().ok()).unwrap_or(or);
    let length = (len * SEC as f32) as i64;
    unsafe {
        MFStartup(MF_VERSION, MFSTARTUP_LITE)?;
        let h = FindWindowW(w!("ClippieFakeGame"), None)?;
        let sound = std::env::var("SOUND").unwrap_or_default();
        let sound = Sound::ALL.iter().find(|s| s.1 == sound).map_or(Sound::Everything, |s| s.0);
        let mut game = 0;
        GetWindowThreadProcessId(h, Some(&mut game));
        let g = Audio::start(sound, game, len as i64 + 5, "auto", |s| println!("  {s}"));
        let mut o = Recording::start(
            h,
            Request {
                length,
                height: env("HEIGHT", 720),
                fps: env("FPS", 60),
                bitrate: clip::video_budget(20.0, 30, sound.bps()),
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
        let snapshot = o.buffer.lock().unwrap().grab(end - length, clip::video_bytes(20.0, 30, sound.bps()));
        println!(
            "buffer {} KB, {} frames, header {} bytes",
            o.buffer.lock().unwrap().bytes() >> 10,
            snapshot.packets.len(),
            snapshot.header.len()
        );
        let from = snapshot.packets[0].time;
        let to = snapshot.packets.last().unwrap().time + snapshot.format.slot();
        for (addition, parts) in sound.clips() {
            let layers = g.tracks.layers(parts, from, to);
            let pcm = layers[0].pcm.clone();
            println!("sounds: {}", layers.iter().map(|l| l.name.as_str()).collect::<Vec<_>>().join(", "));
            let t = now();
            clip::write(a[1].replace(".mp4", &format!("{addition}.mp4")).as_ref(), &snapshot, clip::Audio::Pcm(layers))?;
            println!(
                "clip{addition} of {:.2} s saved in {} ms, game: {:.1}, other program: {:.1}",
                (to - from) as f64 / SEC as f64,
                (now() - t) / MS,
                level(&pcm, 22_000.0),
                level(&pcm, 23_000.0)
            );
        }
    }
    Ok(())
}
