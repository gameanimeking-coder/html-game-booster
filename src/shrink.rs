//! Lighter copies of oversized pictures.
//!
//! A picture is unpacked to its full size every time the browser draws it, however small
//! it looks on screen: a 6622x6313 icon takes 167 MB and freezes the game for a third of a
//! second. Having the file in RAM doesn't help with that. So boosting makes a copy of each
//! oversized picture that still covers the screen, and the in-game script shows that one.
//! The originals are never changed.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Mutex;

use crate::refs::extension;

pub const FOLDER_SUFFIX: &str = " - Boosted images";
const MIN_SHORT_SIDE: u32 = 1440; // copies are never smaller than this on their short side
const WORTH_IT: f64 = 1.15; // skip pictures only slightly over the target
const MIN_PIXELS: u64 = 3_000_000;
const MAX_PIXELS: u64 = 200_000_000; // give up on anything absurd
const QUALITY: f32 = 92.0;
/// The most disk space one game's copies may take. The biggest pictures get theirs first.
const MAX_FOLDER_BYTES: u64 = 100 * 1024 * 1024;
const FREE_SHARE: u64 = 50; // and never more than a 50th of the drive's free space

/// The most the copies may take on a drive with this much free space.
/// `have` is what earlier copies already use: boosting again may keep that space.
fn folder_limit(free: u64, have: u64) -> u64 {
    ((free + have) / FREE_SHARE).min(MAX_FOLDER_BYTES)
}

/// The limit for a copies folder on the drive it's on.
pub fn limit_for(root: &Path, folder: &Path) -> u64 {
    let have = crate::engine::list_files(folder).iter().map(|f| f.1).sum();
    // If Windows can't say how much is free, keep to a small amount.
    crate::win::free_disk(root).map_or(MAX_FOLDER_BYTES / 10, |free| folder_limit(free, have))
}

/// The disk space left for copies, shared by the threads making them.
struct Room {
    limit: u64,
    used: AtomicU64,
    full: AtomicBool,
}

impl Room {
    /// Claims space for a copy. Once one doesn't fit, no more are made.
    fn claim(&self, bytes: u64) -> bool {
        let fits = !self.full.load(Ordering::Relaxed)
            && self.used.try_update(Ordering::Relaxed, Ordering::Relaxed, |u| Some(u + bytes).filter(|&t| t <= self.limit)).is_ok();
        if !fits {
            self.full.store(true, Ordering::Relaxed);
        }
        fits
    }
}

pub struct Copies {
    pub made: Vec<Light>,
    pub bytes: u64,
    pub limit: u64,
    pub full: bool,
}

pub struct Light {
    pub rel: String,
    pub width: u32,
    pub height: u32,
    pub light_width: u32,
}

/// The size a copy should have, or None if the picture is fine as it is.
fn target(width: u32, height: u32, screen: u32) -> Option<(u32, u32)> {
    let pixels = width as u64 * height as u64;
    let short = width.min(height) as f64;
    let wanted = screen.max(MIN_SHORT_SIDE) as f64;
    if !(MIN_PIXELS..=MAX_PIXELS).contains(&pixels) || short < wanted * WORTH_IT {
        return None;
    }
    let scale = wanted / short;
    Some(((width as f64 * scale).round() as u32, (height as f64 * scale).round() as u32))
}

fn chunk(out: &mut Vec<u8>, name: &[u8], data: &[u8]) {
    out.extend_from_slice(name);
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out.extend_from_slice(data);
    if data.len() % 2 == 1 {
        out.push(0);
    }
}

/// Puts a color profile into an encoded WebP, so the copy's colors match the original's.
fn with_profile(webp: &[u8], icc: &[u8], width: u32, height: u32) -> Vec<u8> {
    let mut body = Vec::new();
    let mut alpha = false;
    let mut at = 12;
    while at + 8 <= webp.len() {
        let size = u32::from_le_bytes([webp[at + 4], webp[at + 5], webp[at + 6], webp[at + 7]]) as usize;
        let end = (at + 8 + size).min(webp.len());
        let name = &webp[at..at + 4];
        if name == b"VP8X" {
            alpha |= webp[at + 8] & 0x10 != 0;
        } else {
            // A lossless chunk keeps its own alpha flag, after a signature byte and the size.
            alpha |= name == b"ALPH" || (name == b"VP8L" && size > 4 && webp[at + 12] & 0x10 != 0);
            chunk(&mut body, name, &webp[at + 8..end]);
        }
        at = end + size % 2;
    }
    let mut head = vec![0x20 | if alpha { 0x10 } else { 0 }, 0, 0, 0];
    head.extend_from_slice(&(width - 1).to_le_bytes()[..3]);
    head.extend_from_slice(&(height - 1).to_le_bytes()[..3]);
    let mut inner = b"WEBP".to_vec();
    chunk(&mut inner, b"VP8X", &head);
    chunk(&mut inner, b"ICCP", icc);
    inner.extend_from_slice(&body);
    let mut out = Vec::new();
    chunk(&mut out, b"RIFF", &inner);
    out
}

/// A picture's size from its first bytes. A hard drive needs a seek for every read, and a
/// game can have thousands of pictures, so this reads each one once.
fn size_of(path: &Path) -> Option<(u32, u32)> {
    use std::io::Read;
    let mut b = [0u8; 32];
    std::fs::File::open(path).ok()?.read_exact(&mut b).ok()?;
    let le24 = |at: usize| u32::from_le_bytes([b[at], b[at + 1], b[at + 2], 0]);
    let le16 = |at: usize| u16::from_le_bytes([b[at], b[at + 1]]) as u32 & 0x3fff;
    let be32 = |at: usize| u32::from_be_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]]);
    match &b[..16] {
        h if h.starts_with(b"RIFF") && h.ends_with(b"WEBPVP8X") => Some((le24(24) + 1, le24(27) + 1)),
        h if h.starts_with(b"RIFF") && h.ends_with(b"WEBPVP8 ") => Some((le16(26), le16(28))),
        h if h.starts_with(b"RIFF") && h.ends_with(b"WEBPVP8L") => {
            let bits = u32::from_le_bytes([b[21], b[22], b[23], b[24]]);
            Some(((bits & 0x3fff) + 1, ((bits >> 14) & 0x3fff) + 1))
        }
        h if h.starts_with(b"\x89PNG") => Some((be32(16), be32(20))),
        _ => image::ImageReader::open(path).ok()?.with_guessed_format().ok()?.into_dimensions().ok(),
    }
}

fn is_animated(bytes: &[u8]) -> bool {
    (bytes.len() > 21 && &bytes[8..16] == b"WEBPVP8X" && bytes[20] & 2 != 0)
        || (bytes.starts_with(b"\x89PNG") && crate::refs::find(&bytes[..bytes.len().min(4096)], b"acTL", 0).is_some())
}

fn make_copy(from: &Path, to: &Path, screen: u32, room: &Room) -> Option<(u32, u32, u32)> {
    use image::ImageDecoder;
    let (width, height) = size_of(from)?;
    let (w, h) = target(width, height, screen)?;
    let result = Some((width, height, w));
    let time = |p: &Path| std::fs::metadata(p).and_then(|m| m.modified()).ok();
    if let (Some(copy), Some(original)) = (time(to), time(from)) {
        if copy >= original && size_of(to) == Some((w, h)) {
            let bytes = std::fs::metadata(to).ok()?.len();
            return result.filter(|_| room.claim(bytes)); // made by an earlier boost
        }
    }
    if room.full.load(Ordering::Relaxed) {
        return None;
    }
    let bytes = std::fs::read(from).ok()?;
    if is_animated(&bytes) {
        return None;
    }
    let mut decoder = image::ImageReader::new(std::io::Cursor::new(&bytes)).with_guessed_format().ok()?.into_decoder().ok()?;
    if decoder.orientation().ok()? != image::metadata::Orientation::NoTransforms {
        return None;
    }
    let icc = decoder.icc_profile().ok().flatten();
    let picture = image::DynamicImage::from_decoder(decoder).ok()?;
    let has_alpha = picture.color().has_alpha();
    let small = picture.resize_exact(w, h, image::imageops::FilterType::CatmullRom);
    let encoded = if has_alpha {
        let raw = small.to_rgba8();
        webp::Encoder::from_rgba(&raw, w, h).encode(QUALITY).to_vec()
    } else {
        let raw = small.to_rgb8();
        webp::Encoder::from_rgb(&raw, w, h).encode(QUALITY).to_vec()
    };
    if encoded.is_empty() {
        return None;
    }
    let encoded = match icc {
        Some(icc) if !icc.is_empty() => with_profile(&encoded, &icc, w, h),
        _ => encoded,
    };
    if !room.claim(encoded.len() as u64) {
        return None;
    }
    std::fs::create_dir_all(to.parent()?).ok()?;
    if std::fs::write(to, encoded).is_err() {
        let _ = std::fs::remove_file(to); // never leave half a picture behind
        return None;
    }
    result
}

fn in_threads<T: Sync>(threads: usize, items: &[T], work: impl Fn(&T) + Sync) {
    let next = AtomicUsize::new(0);
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| {
                while let Some(item) = items.get(next.fetch_add(1, Ordering::Relaxed)) {
                    work(item);
                }
            });
        }
    });
}

/// Removes copies in the booster's own folder that the game no longer uses, so they don't pile up.
fn remove_leftovers(folder: &Path, made: &[Light]) {
    let used: std::collections::HashSet<String> = made.iter().map(|l| l.rel.to_lowercase()).collect();
    for (path, _) in crate::engine::list_files(folder) {
        let rel = crate::engine::relative(&path, folder).replace('\\', "/");
        if is_picture(&rel) && !used.contains(&rel.to_lowercase()) {
            let _ = std::fs::remove_file(path);
        }
    }
}

fn is_picture(name: &str) -> bool {
    matches!(extension(name).as_str(), "webp" | "png" | "jpg" | "jpeg")
}

/// Makes the copies in `folder`, keeping each picture's own path and name under it, using at
/// most `limit` bytes of disk.
pub fn make_copies(root: &Path, folder: &Path, files: &[String], screen: u32, limit: u64) -> Copies {
    let native = |rel: &str| rel.split('/').collect::<PathBuf>();
    let mut pictures: Vec<&String> = files.iter().filter(|f| is_picture(f)).collect();
    pictures.sort_by_cached_key(|rel| crate::win::disk_position(&root.join(native(rel))));
    // Several reads queued at once, in disk order, let the drive pick the shortest way round.
    let oversized = Mutex::new(Vec::new());
    in_threads(8, &pictures, |rel| {
        if let Some((w, h)) = size_of(&root.join(native(rel))).filter(|&(w, h)| target(w, h, screen).is_some()) {
            oversized.lock().unwrap().push((w as u64 * h as u64, rel.to_string()));
        }
    });
    // Biggest first: they freeze the game longest, so they matter most if space runs out.
    let mut oversized = oversized.into_inner().unwrap();
    oversized.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    let room = Room { limit, used: AtomicU64::new(0), full: AtomicBool::new(false) };
    // Few threads here: a huge picture needs hundreds of MB while it's being resized.
    let found = Mutex::new(Vec::new());
    let threads = std::thread::available_parallelism().map_or(2, |n| n.get() / 2).clamp(1, 4);
    in_threads(threads, &oversized, |(_, rel)| {
        // A damaged picture must not stop the boost.
        let made = std::panic::catch_unwind(|| make_copy(&root.join(native(rel)), &folder.join(native(rel)), screen, &room)).ok().flatten();
        if let Some((width, height, light_width)) = made {
            found.lock().unwrap().push(Light { rel: rel.to_string(), width, height, light_width });
        }
    });
    let mut found = found.into_inner().unwrap();
    found.sort_by(|a, b| a.rel.cmp(&b.rel));
    remove_leftovers(folder, &found);
    Copies { made: found, bytes: room.used.into_inner(), limit, full: room.full.into_inner() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_oversized_pictures_get_a_copy() {
        assert_eq!(target(6622, 6313, 1080), Some((1510, 1440)));
        assert_eq!(target(6258, 3063, 1080), Some((2942, 1440)));
        assert_eq!(target(3600, 1440, 1080), None); // wide, but no taller than the screen needs
        assert_eq!(target(1920, 1080, 1080), None);
        assert_eq!(target(3840, 2160, 2160), None); // fits a 4K screen
    }

    #[test]
    fn copies_keep_profile_alpha_and_name() {
        let root = std::env::temp_dir().join(format!("hgb-shrink-{}", std::process::id()));
        let out = root.join("copies");
        std::fs::create_dir_all(root.join("a")).unwrap();
        let mut img = image::RgbaImage::from_pixel(3000, 2000, image::Rgba([200, 30, 30, 255]));
        img.put_pixel(0, 0, image::Rgba([0, 0, 0, 0]));
        for y in 0..400 {
            for x in 0..400 {
                img.put_pixel(x, y, image::Rgba([0, 0, 0, 0]));
            }
        }
        img.save(root.join("a/big.png")).unwrap();
        image::RgbaImage::new(50, 50).save(root.join("a/small.png")).unwrap();
        let files = vec!["a/big.png".to_string(), "a/small.png".to_string(), "a/missing.png".to_string()];
        let made = make_copies(&root, &out, &files, 1080, u64::MAX).made;
        assert_eq!(made.len(), 1);
        assert_eq!(size_of(&out.join("a/big.png")), Some((2160, 1440)));
        assert_eq!((made[0].width, made[0].height, made[0].light_width), (3000, 2000, 2160));
        let bytes = std::fs::read(out.join("a/big.png")).unwrap();
        let tagged = with_profile(&bytes, b"profile", 2160, 1440);
        use image::ImageDecoder;
        let mut d = image::codecs::webp::WebPDecoder::new(std::io::Cursor::new(&tagged)).unwrap();
        assert_eq!(d.dimensions(), (2160, 1440));
        assert_eq!(d.icc_profile().unwrap().as_deref(), Some(&b"profile"[..]));
        let back = image::DynamicImage::from_decoder(d).unwrap().to_rgba8();
        assert!(back.get_pixel(50, 50)[3] < 10 && back.get_pixel(2000, 1400)[3] == 255);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn limit_shrinks_with_free_space() {
        const MB: u64 = 1024 * 1024;
        assert_eq!(folder_limit(500_000 * MB, 0), 100 * MB);
        assert_eq!(folder_limit(5_000 * MB, 0), 100 * MB);
        assert_eq!(folder_limit(1_000 * MB, 0), 20 * MB);
        assert_eq!(folder_limit(0, 0), 0);
    }

    #[test]
    fn folder_never_passes_its_limit() {
        let root = std::env::temp_dir().join(format!("hgb-limit-{}", std::process::id()));
        let out = root.join("copies");
        std::fs::create_dir_all(&root).unwrap();
        let mut files = Vec::new();
        for i in 0..4u32 {
            // Noise, so the copies have a real size. Each picture is bigger than the last.
            let mut seed = i + 1;
            let img = image::RgbImage::from_fn(1800 + i * 100, 1700, |_, _| {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                image::Rgb([(seed >> 24) as u8, (seed >> 16) as u8, 90])
            });
            img.save(root.join(format!("{i}.png"))).unwrap();
            files.push(format!("{i}.png"));
        }
        let on_disk = || crate::engine::list_files(&out).iter().map(|f| f.1).sum::<u64>();
        let all = make_copies(&root, &out, &files, 1080, u64::MAX);
        assert!(all.made.len() == 4 && !all.full && all.bytes == on_disk());
        // A lower limit keeps the biggest pictures, and the copies over it are removed.
        let limit = all.bytes * 6 / 10;
        let some = make_copies(&root, &out, &files, 1080, limit);
        assert!(some.full && !some.made.is_empty() && some.made.len() < 4);
        assert!(some.bytes <= limit && on_disk() == some.bytes);
        // Nothing left to copy: the folder's old copies go too.
        assert!(make_copies(&root, &out, &[], 1080, limit).made.is_empty() && on_disk() == 0);
        std::fs::remove_dir_all(&root).unwrap();
    }
}
