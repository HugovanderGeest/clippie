//! Neemt het testspel op zoals de echte clipper, bewaart een clip en meet het verbruik.
//! proef uit.mp4 opwarmen_sec clip_sec [scherm]
use clipper::clip;
use clipper::geluid::Geluid;
use clipper::opname::{Opname, Wens};
use clipper::tijd::*;
use std::time::Duration;
use windows::Win32::Foundation::FILETIME;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::ProcessStatus::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::WindowsAndMessaging::FindWindowW;
use windows::core::*;

/// Hoeveel rekentijd dit programma tot nu toe gebruikte.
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
    let lengte = (len * SEC as f32) as i64;
    unsafe {
        MFStartup(MF_VERSION, MFSTARTUP_LITE)?;
        let h = FindWindowW(w!("ClipperTestspel"), None)?;
        let g = Geluid::start(len as i64 + 5, "auto", |s| println!("  {s}"));
        let mut o = Opname::start(
            h,
            Wens { lengte, lijnen: 720, bitrate: clip::beeld_budget(20.0, 30), via_scherm: a.get(4).is_some() },
            |s| println!("  {s}"),
        );
        std::thread::sleep(Duration::from_secs(1));
        let (c0, t0) = (cpu(), nu());
        std::thread::sleep(Duration::from_secs_f32(warm));
        if let Some(r) = o.klaar() {
            println!("OPNAME GESTOPT: {r:?}");
            return r;
        }
        let pct = (cpu() - c0) as f64 / (nu() - t0) as f64 * 100.0;
        let mut m = PROCESS_MEMORY_COUNTERS_EX::default();
        GetProcessMemoryInfo(GetCurrentProcess(), &mut m as *mut _ as *mut _, size_of_val(&m) as u32)?;
        println!("cpu {pct:.2}% van 1 kern, ram {} MB (prive {} MB)", m.WorkingSetSize >> 20, m.PrivateUsage >> 20);
        let eind = nu();
        std::thread::sleep(Duration::from_millis(150));
        let greep = o.band.lock().unwrap().grijp(eind - lengte, clip::beeld_bytes(20.0, 30));
        println!(
            "band {} KB, {} beeldjes, kop {} bytes",
            o.band.lock().unwrap().bytes() >> 10,
            greep.pakketten.len(),
            greep.kop.len()
        );
        let van = greep.pakketten[0].tijd;
        let tot = greep.pakketten.last().unwrap().tijd + SEC / 60;
        let pc = g.systeem.lock().unwrap().knip(van, tot);
        let mic = g.mic.lock().unwrap().knip(van, tot);
        let t = nu();
        clip::schrijf(a[1].as_ref(), &greep, clip::Klank::Pcm(&clip::meng(&pc, &mic)))?;
        println!("clip van {:.2} s bewaard in {} ms", (tot - van) as f64 / SEC as f64, (nu() - t) / MS);
    }
    Ok(())
}
