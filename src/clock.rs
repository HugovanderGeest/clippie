//! One clock for video and audio: QPC in steps of 100 ns.
use std::sync::OnceLock;
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};

pub const SEC: i64 = 10_000_000;
pub const MS: i64 = 10_000;

pub fn now() -> i64 {
    static FREQ: OnceLock<i64> = OnceLock::new();
    let f = *FREQ.get_or_init(|| {
        let mut f = 0;
        unsafe { _ = QueryPerformanceFrequency(&mut f) };
        f.max(1)
    });
    let mut t = 0;
    unsafe { _ = QueryPerformanceCounter(&mut t) };
    (t as i128 * SEC as i128 / f as i128) as i64
}
