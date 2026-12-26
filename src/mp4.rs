//! The few things in an mp4 file that Windows leaves out: a name for every sound, which one a player
//! should pick, and the table of contents at the front.
use std::io::{Read, Result, Seek, SeekFrom};
use std::path::Path;

type Kind = [u8; 4];

/// The boxes in a piece of mp4: what kind, where the content starts and where it ends.
fn boxes(d: &[u8]) -> Option<Vec<(Kind, usize, usize)>> {
    let mut out = vec![];
    let mut i = 0;
    while i + 8 <= d.len() {
        let mut n = u32::from_be_bytes(d[i..i + 4].try_into().unwrap()) as usize;
        let mut header = 8;
        if n == 1 && i + 16 <= d.len() {
            n = u64::from_be_bytes(d[i + 8..i + 16].try_into().unwrap()) as usize;
            header = 16;
        }
        if n < header || n > d.len() - i {
            return None;
        }
        out.push((d[i + 4..i + 8].try_into().unwrap(), i + header, i + n));
        i += n;
    }
    Some(out)
}

/// The same boxes again, after `change` had a look at the content of each of them.
fn rebuild(d: &[u8], change: &mut dyn FnMut(&Kind, &mut Vec<u8>)) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(d.len());
    for (kind, from, to) in boxes(d)? {
        let mut content = match &kind {
            b"moov" | b"trak" | b"mdia" | b"minf" | b"stbl" => rebuild(&d[from..to], change)?,
            _ => d[from..to].to_vec(),
        };
        change(&kind, &mut content);
        out.extend((content.len() as u32 + 8).to_be_bytes());
        out.extend(kind);
        out.extend(content);
    }
    Some(out)
}

/// A name of a track starts here in `hdlr`; before that it says what kind of track it is.
const NAME: usize = 20;

fn is_sound(hdlr: &[u8]) -> bool {
    hdlr.len() >= NAME && &hdlr[8..12] == b"soun"
}

/// Give every sound its name, and put the table of contents (moov) before the picture (mdat), so a
/// clip starts playing right away in Discord. Windows has an option for the last part, but on this
/// build it produces broken files.
///
/// Only the first sound is on. The others are for the clip window, and a player that plays everything
/// that is on would otherwise play the same sound twice.
pub fn finish(d: Vec<u8>, sounds: &[&str]) -> Vec<u8> {
    let Some(top) = boxes(&d) else { return d };
    let find = |k: &Kind| top.iter().find(|b| &b.0 == k).map(|b| (b.1 - 8, b.2));
    let (Some((from, to)), Some((data, _))) = (find(b"moov"), find(b"mdat")) else { return d };
    let mut names = sounds.iter();
    let mut tracks = 0;
    let named = rebuild(&d[from..to], &mut |kind, c| match kind {
        b"tkhd" if c.len() > 48 => {
            // The video is the first track. Sounds are each other's alternative.
            if tracks > 0 {
                let group = if c[0] == 1 { 47 } else { 35 };
                c[group] = 1;
            }
            if tracks > 1 {
                c[3] &= !1;
            }
            tracks += 1;
        }
        b"hdlr" if is_sound(c) => {
            if let Some(name) = names.next() {
                c.truncate(NAME);
                c.extend(name.bytes());
                c.push(0);
            }
        }
        _ => {}
    });
    let Some(moov) = named else { return d };
    // The picture and the sound move along, so every address in the table shifts just as far.
    let shift = moov.len() as i64 - if from < data { (to - from) as i64 } else { 0 };
    let moved = rebuild(&moov, &mut |kind, c| {
        let width = match kind {
            b"stco" => 4,
            b"co64" => 8,
            _ => return,
        };
        for address in c[8..].chunks_exact_mut(width) {
            let old = address.iter().fold(0i64, |a, b| a << 8 | *b as i64);
            address.copy_from_slice(&(old + shift).to_be_bytes()[8 - width..]);
        }
    });
    let Some(moov) = moved else { return d };
    let start = from.min(data);
    [&d[..start], &moov, &d[start..from.max(start)], &d[to.max(start)..]].concat()
}

/// The sounds in a clip: the number of the track and its name.
pub fn sounds(clip: &Path) -> Result<Vec<(u32, String)>> {
    let mut f = std::fs::File::open(clip)?;
    let mut head = [0; 16];
    loop {
        f.read_exact(&mut head[..8])?;
        let mut left = u32::from_be_bytes(head[..4].try_into().unwrap()) as i64 - 8;
        if left == -7 {
            f.read_exact(&mut head[8..])?;
            left = i64::from_be_bytes(head[8..].try_into().unwrap()) - 16;
        }
        if &head[4..8] == b"moov" {
            let mut moov = vec![];
            f.take(left.max(0) as u64).read_to_end(&mut moov)?;
            return Ok(names(&moov));
        }
        if left < 0 {
            return Ok(vec![]);
        }
        f.seek(SeekFrom::Current(left))?;
    }
}

fn names(moov: &[u8]) -> Vec<(u32, String)> {
    let (mut out, mut id) = (vec![], 0);
    rebuild(moov, &mut |kind, c| match kind {
        b"tkhd" if c.len() > 48 => {
            let at = if c[0] == 1 { 20 } else { 12 };
            id = u32::from_be_bytes(c[at..at + 4].try_into().unwrap());
        }
        b"hdlr" if is_sound(c) => {
            let name = String::from_utf8_lossy(&c[NAME..]);
            out.push((id, name.trim_end_matches('\0').to_string()));
        }
        _ => {}
    });
    out
}

#[cfg(test)]
mod test {
    use super::*;
    fn a_box(kind: &Kind, content: &[u8]) -> Vec<u8> {
        [&(content.len() as u32 + 8).to_be_bytes()[..], kind, content].concat()
    }
    fn track(id: u8, kind: &Kind, address: u32) -> Vec<u8> {
        let mut head = vec![0; 84];
        (head[3], head[15]) = (7, id);
        let hdlr = [&[0; 8][..], kind, &[0; 12], b"WindowsHandler\0"].concat();
        let stco = [&[0, 0, 0, 0, 0, 0, 0, 1][..], &address.to_be_bytes()].concat();
        let minf = a_box(b"minf", &a_box(b"stbl", &a_box(b"stco", &stco)));
        a_box(b"trak", &[a_box(b"tkhd", &head), a_box(b"mdia", &[a_box(b"hdlr", &hdlr), minf].concat())].concat())
    }
    fn where_is(d: &[u8], text: &[u8]) -> usize {
        d.windows(text.len()).position(|w| w == text).unwrap()
    }

    #[test]
    fn names_the_sounds_and_every_address_still_fits() {
        let front = a_box(b"ftyp", b"isom");
        let data = a_box(b"mdat", b"PICTUREmixGAMEvoices");
        let at = |t: &[u8]| (front.len() + where_is(&data, t)) as u32;
        let tracks = [track(1, b"vide", at(b"PICTURE")), track(2, b"soun", at(b"mix")), track(3, b"soun", at(b"GAME"))].concat();
        let moov = a_box(b"moov", &tracks);
        let last = finish([&front[..], &data, &moov].concat(), &["Mix", "Game"]);
        assert!(where_is(&last, b"moov") < where_is(&last, b"mdat"));
        // Doing it again, now with the table already in front, changes the names and nothing else.
        let again = finish(last.clone(), &["Everything", "Game"]);
        for (d, first) in [(&last, "Mix"), (&again, "Everything")] {
            let top = boxes(d).unwrap();
            let kinds: Vec<_> = top.iter().map(|b| b.0).collect();
            assert_eq!(kinds, [*b"ftyp", *b"moov", *b"mdat"]);
            assert_eq!(names(&d[top[1].1..top[1].2]), [(2, first.into()), (3, "Game".into())]);
            let mut addresses = vec![];
            let mut on = vec![];
            rebuild(d, &mut |kind, c| match kind {
                b"stco" => addresses.push(u32::from_be_bytes(c[8..12].try_into().unwrap()) as usize),
                b"tkhd" => on.push(c[3] & 1),
                _ => {}
            });
            assert_eq!(addresses, [where_is(d, b"PICTURE"), where_is(d, b"mix"), where_is(d, b"GAME")]);
            assert_eq!(on, [1, 1, 0]);
        }
    }

    #[test]
    fn leaves_a_broken_file_alone() {
        for d in [vec![], vec![1; 7], vec![255; 40], a_box(b"moov", &[0, 0, 0, 99, 1, 2, 3, 4])] {
            assert_eq!(finish(d.clone(), &["Mix"]), d);
        }
    }
}
