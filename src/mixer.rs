//! The sounds of a clip, each with its own volume and in slow motion if you want. For the file you
//! save, and to hear right away what you are changing.
use crate::audio::{HZ, format};
use crate::clip::{MIX, limit};
use crate::clock::SEC;
use crate::edit::Slow;
use crate::mp4;
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::HANDLE;
use windows::Win32::Media::Audio::*;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::CLSCTX_ALL;
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::core::*;

/// Twice as loud is the most you can ask for.
pub const LOUDEST: f32 = 2.0;

/// One sound of a clip, decoded.
pub struct Voice {
    pub name: String,
    hz: i64,
    channels: usize,
    start: i64,
    data: Vec<i16>,
}

impl Voice {
    /// Left and right at time t. Between two samples it draws a straight line; `exact` takes the
    /// nearest one, which is the sound just as it was.
    fn at(&self, t: f64, exact: bool) -> [f32; 2] {
        let place = (t - self.start as f64) * self.hz as f64 / SEC as f64;
        let place = if exact && self.hz == HZ { place.round() } else { place };
        let (first, share) = (place.floor(), place.fract() as f32);
        let sample = |i: f64, side: usize| {
            let i = if i < 0.0 { usize::MAX / 16 } else { i as usize };
            self.data.get(i * self.channels + side.min(self.channels - 1)).map_or(0.0, |v| *v as f32)
        };
        [0, 1].map(|side| sample(first, side) * (1.0 - share) + if share > 0.0 { sample(first + 1.0, side) * share } else { 0.0 })
    }
}

/// All voices together at time t.
fn blend(voices: &[Voice], volume: impl Fn(usize) -> f32, t: f64, exact: bool) -> [f32; 2] {
    let mut sum = [0.0; 2];
    for (n, v) in voices.iter().enumerate() {
        let (volume, sound) = (volume(n), v.at(t, exact));
        if volume > 0.0 {
            sum = [sum[0] + sound[0] * volume, sum[1] + sound[1] * volume];
        }
    }
    sum
}

/// The sound for a file: from one moment to another, in stereo.
pub fn render(voices: &[Voice], volumes: &[f32], slow: Option<Slow>, from: i64, to: i64) -> Vec<i16> {
    let length = to - from + slow.map_or(0, |s| s.delay(to) - s.delay(from));
    let volume = |n: usize| volumes.get(n).copied().unwrap_or(1.0);
    let mut t = from as f64;
    let mut out = Vec::with_capacity((length * HZ / SEC) as usize * 2);
    for _ in 0..length * HZ / SEC {
        let speed = slow.map_or(1.0, |s| s.speed(t as i64));
        out.extend(blend(voices, volume, t, speed == 1.0).map(limit));
        t += speed * SEC as f64 / HZ as f64;
    }
    out
}

/// The sounds you can change in this clip. A clip starts with everything together, and after that has
/// each sound on its own. Older clips and clips with only one sound just have the first.
pub fn voices(clip: &Path) -> Result<Vec<Voice>> {
    let names: Vec<_> = mp4::sounds(clip).unwrap_or_default().into_iter().map(|s| s.1).collect();
    let mut streams = unsafe {
        let r = MFCreateSourceReaderFromURL(&HSTRING::from(clip), None)?;
        let is_audio = |i: &u32| {
            r.GetNativeMediaType(*i, 0).and_then(|t| t.GetGUID(&MF_MT_MAJOR_TYPE)).is_ok_and(|k| k == MFMediaType_Audio)
        };
        let streams: Vec<u32> = (0..16).filter(is_audio).collect();
        // Windows picks the first sound in the file, but counts them from back to front.
        let backwards = streams.first().is_some_and(|i| !r.GetStreamSelection(*i).is_ok_and(|s| s.as_bool()));
        if backwards { streams.into_iter().rev().collect() } else { streams }
    };
    // Someone else's video with several sounds: do what a player does, and take the first.
    let ours = names.len() == streams.len() && names.len() > 1 && names[0] == MIX;
    if ours {
        streams.remove(0);
    } else {
        streams.truncate(1);
    }
    let name = |n: usize| names.get(n + usize::from(ours)).cloned().unwrap_or_default();
    std::thread::scope(|s| {
        let all: Vec<_> = streams.iter().enumerate().map(|(n, i)| (n, s.spawn(move || decode(clip, *i)))).collect();
        all.into_iter().map(|(n, t)| Ok(Voice { name: name(n), ..t.join().map_err(|_| Error::empty())?? })).collect()
    })
}

fn decode(clip: &Path, stream: u32) -> Result<Voice> {
    unsafe {
        let r = MFCreateSourceReaderFromURL(&HSTRING::from(clip), None)?;
        r.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)?;
        r.SetStreamSelection(stream, true)?;
        let t = MFCreateMediaType()?;
        t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
        t.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM)?;
        t.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
        r.SetCurrentMediaType(stream, None, &t)?;
        let t = r.GetCurrentMediaType(stream)?;
        let hz = t.GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND)? as i64;
        let channels = t.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS)?.max(1) as usize;
        let (mut start, mut data) = (None, vec![]);
        loop {
            let (mut flags, mut time, mut s) = (0, 0, None);
            r.ReadSample(stream, 0, None, Some(&mut flags), Some(&mut time), Some(&mut s))?;
            if let Some(s) = s {
                start.get_or_insert(time);
                let b = s.ConvertToContiguousBuffer()?;
                let (mut p, mut n) = (std::ptr::null_mut(), 0);
                b.Lock(&mut p, None, Some(&mut n))?;
                data.extend_from_slice(std::slice::from_raw_parts(p as *const i16, n as usize / 2));
                b.Unlock()?;
            }
            if flags & (MF_SOURCE_READERF_ENDOFSTREAM.0 | MF_SOURCE_READERF_ERROR.0) as u32 != 0 {
                return Ok(Voice { name: String::new(), hz, channels, start: start.unwrap_or(0), data });
            }
        }
    }
}

/// What the clip window wants to hear.
#[derive(Default)]
struct Wish {
    voices: Arc<Vec<Voice>>,
    volumes: Vec<f32>,
    slow: Option<Slow>,
    /// The picture was here at that moment. None: nothing is playing.
    picture: Option<(i64, Instant)>,
    /// It stands still for a moment when it changes speed, and the sound waits for it.
    moving: bool,
}

/// Plays the voices along with the picture. While nothing plays it holds no audio device at all.
#[derive(Default)]
pub struct Player(Arc<(Mutex<Wish>, Condvar)>);

impl Player {
    pub fn start() -> Self {
        let p = Self::default();
        let shared = p.0.clone();
        std::thread::spawn(move || {
            loop {
                let wish = shared.0.lock().unwrap();
                drop(shared.1.wait_while(wish, |w| w.picture.is_none()).unwrap());
                if follow(&shared.0).is_err() {
                    // No device, or it just disappeared. Try again in a moment.
                    std::thread::sleep(Duration::from_millis(500));
                }
            }
        });
        p
    }

    fn change(&self, f: impl FnOnce(&mut Wish)) {
        f(&mut self.0.0.lock().unwrap());
        self.0.1.notify_one();
    }

    pub fn load(&self, voices: Arc<Vec<Voice>>) {
        self.change(|w| w.voices = voices);
    }

    pub fn set(&self, volumes: &[f32], slow: Option<Slow>) {
        self.change(|w| (w.volumes, w.slow) = (volumes.to_vec(), slow));
    }

    /// The picture is here now, and whether it moved. Say this often: without news the sound stops.
    pub fn picture_at(&self, t: i64, moving: bool) {
        self.change(|w| (w.picture, w.moving) = (Some((t, Instant::now())), moving));
    }

    pub fn pause(&self) {
        self.change(|w| w.picture = None);
    }
}

/// How far ahead the sound is written.
const AHEAD: i64 = SEC * 6 / 100;
/// No news about the picture for this long: it stands still.
const NEWS: Duration = Duration::from_millis(250);

/// How much faster or slower the sound has to go to stay with the picture, or None: too far off, so
/// jump. Two percent for a moment is nothing you can hear. Once it is `busy` it goes on until it is
/// really right.
fn catch_up(behind: f64, busy: bool) -> Option<f64> {
    let sec = behind / SEC as f64;
    match sec.abs() {
        d if d > 0.08 => None,
        d if d < if busy { 0.002 } else { 0.015 } => Some(1.0),
        _ => Some(1.0 + (sec * 4.0).clamp(-0.02, 0.02)),
    }
}

/// Play until the picture stops.
fn follow(wish: &Mutex<Wish>) -> Result<()> {
    unsafe {
        let device = crate::audio::devices()?.GetDefaultAudioEndpoint(eRender, eMultimedia)?;
        let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
        let flags =
            AUDCLNT_STREAMFLAGS_EVENTCALLBACK | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
        client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, AHEAD, 0, &format(2), None)?;
        let signal: Owned<HANDLE> = Owned::new(CreateEventW(None, false, false, None)?);
        client.SetEventHandle(*signal)?;
        let render: IAudioRenderClient = client.GetService()?;
        let clock: IAudioClock = client.GetService()?;
        let (size, clock_hz) = (client.GetBufferSize()?, clock.GetFrequency()? as f64);
        let mut written = 0;
        let tick = SEC as f64 / HZ as f64;
        // Where the next sample comes from.
        let mut place: Option<f64> = None;
        let mut pace = 1.0;
        // How loud each voice is right now. It moves towards what you asked for, so nothing clicks.
        let mut level: Vec<f32> = vec![];
        client.Start()?;
        loop {
            WaitForSingleObject(*signal, 100);
            let w = wish.lock().unwrap();
            let Some((time, when)) = w.picture else { break };
            let room = size - client.GetCurrentPadding()?;
            if room == 0 {
                continue;
            }
            let out = std::slice::from_raw_parts_mut(render.GetBuffer(room)? as *mut [i16; 2], room as usize);
            let speed = |t: f64| w.slow.map_or(1.0, |s| s.speed(t as i64));
            if !w.moving || when.elapsed() > NEWS {
                out.fill([0; 2]);
                place = None;
            } else {
                // The first sample we write now is heard after everything you did not hear yet.
                let mut heard = 0;
                clock.GetPosition(&mut heard, None)?;
                let waiting = written as f64 * tick - heard as f64 / clock_hz * SEC as f64;
                let ahead = when.elapsed().as_nanos() as f64 / 100.0 + waiting;
                let goal = time as f64 + ahead * speed(time as f64);
                let next = place.and_then(|p| catch_up((goal - p) / speed(goal), pace != 1.0));
                if next.is_none() {
                    place = Some(goal);
                    level.clear();
                }
                level.resize(w.voices.len(), 0.0);
                pace = next.unwrap_or(1.0);
                let mut t = place.unwrap_or(goal);
                for o in out {
                    for (n, l) in level.iter_mut().enumerate() {
                        *l += (w.volumes.get(n).copied().unwrap_or(1.0) - *l) * 0.003;
                    }
                    let speed = speed(t);
                    *o = blend(&w.voices, |n| level[n], t, speed * pace == 1.0).map(limit);
                    t += speed * pace * tick;
                }
                place = Some(t);
            }
            render.ReleaseBuffer(room, 0)?;
            written += room as u64;
        }
        client.Stop()
    }
}

#[cfg(test)]
mod test {
    use super::*;
    use crate::clock::MS;
    fn voice(f: impl Fn(i64) -> i16) -> Voice {
        Voice { name: String::new(), hz: HZ, channels: 1, start: 0, data: (0..HZ * 2).map(f).collect() }
    }

    #[test]
    fn untouched_sound_stays_exactly_the_same() {
        let v = [voice(|i| (i % 1000) as i16)];
        // Also from a moment that falls between two samples.
        let out = render(&v, &[1.0], None, SEC / 3 + 77, SEC);
        let first = ((SEC / 3 + 77) as f64 * HZ as f64 / SEC as f64).round() as usize;
        assert_eq!(out.len(), 64_000 - 2);
        assert!(out.chunks(2).enumerate().all(|(i, o)| o == [v[0].data[first + i]; 2]));
    }

    #[test]
    fn every_voice_has_its_own_volume() {
        let v = [voice(|_| 1000), voice(|_| 100)];
        let first = |volumes: &[f32]| render(&v, volumes, None, 0, SEC)[0];
        assert_eq!((first(&[]), first(&[1.0, 0.0]), first(&[0.0, 2.0]), first(&[0.5, 0.5])), (1100, 1000, 200, 550));
        // Way too loud is bent, not cut off.
        let loud = render(&[voice(|_| 30_000)], &[LOUDEST], None, 0, SEC)[0];
        assert!(loud > 30_000 && loud < i16::MAX, "{loud}");
        // Past the end of the recording it is silent.
        assert_eq!(render(&v, &[], None, 3 * SEC, 4 * SEC)[0], 0);
    }

    #[test]
    fn slow_motion_takes_longer_and_the_rest_moves_along() {
        let v = [voice(|i| (i / 10) as i16)];
        let slow = Some(Slow { from: SEC / 2, to: SEC, times: 2 });
        let out = render(&v, &[1.0], slow, 0, 3 * SEC / 2);
        assert_eq!(out.len() as i64, 2 * HZ * 2);
        let at = |t: i64| out[(t * HZ / SEC) as usize * 2] as i64;
        let was = |t: i64| t * HZ / SEC / 10;
        for (now, before) in [(SEC / 4, SEC / 4), (SEC, 3 * SEC / 4), (7 * SEC / 4, 5 * SEC / 4)] {
            assert!((at(now) - was(before)).abs() <= 1, "{now}: {} {}", at(now), was(before));
        }
    }

    #[test]
    fn small_differences_are_made_up_without_a_jump() {
        let ms = |v: i64| (v * MS) as f64;
        assert_eq!((catch_up(ms(10), false), catch_up(ms(1), true)), (Some(1.0), Some(1.0)));
        assert!(catch_up(ms(50), false).unwrap() > 1.0 && catch_up(ms(-50), false).unwrap() < 1.0);
        assert!(catch_up(ms(10), true).unwrap() > 1.0);
        assert_eq!(catch_up(ms(1000), false), None);
    }
}
