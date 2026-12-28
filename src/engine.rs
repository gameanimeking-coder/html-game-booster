//! Turbo Engine - loads an HTML game into RAM so it starts and runs near instantly.
//!
//! A game on a hard drive is slow because every one of its thousands of files costs a
//! disk seek. Once a file is in the Windows file cache it loads far faster, and the
//! browser benefits without being changed. This engine fills that cache, the way the
//! Windows prefetcher does:
//!
//!   1. Reads the game's HTML and opens the game straight away.
//!   2. Spends up to the RAM limit (2, 4 or 8 GB, set in the in-game panel) on the rest in
//!      the background, where it saves the most: images, sounds and scripts whole, then
//!      the opening of each video, then the rest of the videos with whatever is left. Each
//!      group is read in the order it sits on the disk, so the drive head keeps moving forward.
//!   3. Watches the disk, and drops to Windows background mode whenever something else
//!      (the game) is reading, so the game's reads go first.
//!   4. Runs only while the game is open. The game page holds a local connection to the
//!      engine, and closing the page cuts it. The engine then removes the game's files
//!      from the Windows file cache and exits, so nothing stays in RAM.
//!
//! The game still runs from file://, so saves are untouched, and nothing is written to
//! the game folder. The connection accepts only local game pages.

use std::collections::HashSet;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::link::GameLink;
use crate::refs::{clean_ref, find_refs, is_video, is_warm_file, startup_slices, unquote};
use crate::shrink::FOLDER_SUFFIX;
use crate::win;

const RAM_CHOICES: [u64; 3] = [2, 4, 8]; // GB the engine may read into the file cache. Nothing else is accepted.
const RAM_DEFAULT: u64 = 4;
const RAM_FLOOR: f64 = 0.10; // stop if less than this share of RAM is available
pub const VIDEO_HEAD: u64 = 2 * 1024 * 1024; // how much of each video gets cached: enough for an instant start
const VIDEO_TAIL: u64 = 256 * 1024; // and its end, where many videos keep the index the browser reads first
const SCRIPT_MAX: u64 = 32 * 1024 * 1024; // most bytes of the game's own scripts searched for file names
const CHUNK: usize = 256 * 1024;
const BUSY_SAMPLES: usize = 16; // recent disk checks to look at
const BUSY_HITS: usize = 3; // checks finding someone else's request that mean "the game is busy"
const YIELD_HOLD: f64 = 1.0; // seconds to stay in background mode after the last activity
const CLOSE_GRACE: f64 = 5.0; // seconds a page may be gone before it counts as closed: reloads come back
const FIRST_CONNECT: f64 = 90.0; // seconds to wait for the game page to connect at all
const HANDOFF_WAIT: f64 = 30.0; // seconds a new launch waits for a closing engine to finish clearing
const PORT_BASE: u32 = 27100;
const PORT_RANGE: u32 = 2000;
const GB: f64 = 1024.0 * 1024.0 * 1024.0;

/// Where the log and settings live: next to the program.
fn home() -> PathBuf {
    std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf)).unwrap_or_else(|| PathBuf::from("."))
}

/// The local port for a boosted game, from the id the booster gave it.
///
/// The id is random, so two games named alike don't share a port, and moving the
/// game folder keeps it working.
pub fn game_port(game_id: &str) -> u16 {
    (PORT_BASE + crc32fast::hash(game_id.as_bytes()) % PORT_RANGE) as u16
}

/// The port copies boosted before game ids existed use: from the folder and file name.
pub fn legacy_port(game: &Path) -> u16 {
    let parent = game.parent().and_then(Path::file_name).map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let name = game.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let tag = crc32fast::hash(format!("{parent}/{name}").to_lowercase().as_bytes());
    (PORT_BASE + tag % PORT_RANGE) as u16
}

/// The id in a boosted game file, or None for a copy boosted by an older version.
pub fn read_game_id(raw: &[u8]) -> Option<String> {
    let re = regex::bytes::Regex::new(r#"window\.__gbData=\{[^<]*?"id":"([0-9a-f]{16})""#).unwrap();
    re.captures(raw).map(|c| String::from_utf8_lossy(&c[1]).into_owned())
}

/// The lock name for a game folder: one engine per folder.
fn folder_tag(root: &Path) -> u32 {
    let text = root.to_string_lossy().replace('/', "\\").to_lowercase();
    crc32fast::hash(text.as_bytes())
}

struct Log {
    file: PathBuf,
    game: String,
    started: Instant,
    lines: Vec<String>,
}

#[derive(Clone)]
struct Logger(Arc<Mutex<Log>>);

impl Logger {
    fn log(&self, message: &str) {
        let mut log = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let line = format!("[{:7.2}s] {}", log.started.elapsed().as_secs_f64(), message);
        log.lines.push(line);
        let text = format!("{}\n{}\n", log.game, log.lines.join("\n"));
        let _ = std::fs::write(&log.file, text);
    }
}

/// The limit chosen in the in-game panel, remembered for the next launch.
struct RamLimit {
    gb: u64,
    file: PathBuf,
}

impl RamLimit {
    fn load(file: PathBuf) -> RamLimit {
        let mut gb = RAM_DEFAULT;
        if let Ok(text) = std::fs::read_to_string(&file) {
            let re = regex::Regex::new(r#""ramGB"\s*:\s*([0-9]+)(?:\.0*)?\s*[,}]"#).unwrap();
            if let Some(saved) = re.captures(&text).and_then(|c| c[1].parse::<u64>().ok()) {
                if RAM_CHOICES.contains(&saved) {
                    gb = saved;
                }
            }
        }
        RamLimit { gb, file }
    }

    fn bytes(&self) -> u64 {
        self.gb * 1024 * 1024 * 1024
    }

    /// Returns true if the limit changed. Anything but an allowed choice is ignored.
    fn change(&mut self, gb: u64) -> bool {
        if !RAM_CHOICES.contains(&gb) || gb == self.gb {
            return false;
        }
        self.gb = gb;
        let _ = std::fs::write(&self.file, format!("{{\"ramGB\": {gb}}}"));
        true
    }
}

/// Everything the engine has read this run, so all of it counts toward the limit once.
struct Tally {
    bytes: u64,
    files: u64,
    seen: HashSet<String>,
}

impl Tally {
    fn first_time(&mut self, path: &Path) -> bool {
        let abs = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
        self.seen.insert(abs.to_string_lossy().replace('/', "\\").to_lowercase())
    }
}

/// Yields the disk to the game: background mode while anyone else is reading it.
///
/// Sweep reads are synchronous with read-ahead off, so between them the sweep has
/// nothing outstanding. Any request still queued on the disk belongs to someone else.
struct DiskWatch {
    drive: Option<win::Handle>,
    yields: u64,
    yield_time: f64,
    yielding_since: Option<Instant>,
    until: Instant,
    recent: Vec<bool>,
}

impl DiskWatch {
    fn new(path: &Path) -> DiskWatch {
        DiskWatch { drive: win::open_drive(path), yields: 0, yield_time: 0.0, yielding_since: None, until: Instant::now(), recent: Vec::new() }
    }

    /// Call after each read.
    fn tick(&mut self) {
        let depth = match &self.drive {
            None => return,
            Some(drive) => win::queue_depth(drive),
        };
        let depth = match depth {
            Some(d) => d,
            None => {
                self.finish();
                self.drive = None;
                return;
            }
        };
        self.recent.push(depth > 0);
        if self.recent.len() > BUSY_SAMPLES {
            self.recent.drain(..self.recent.len() - BUSY_SAMPLES);
        }
        let now = Instant::now();
        if self.recent.iter().filter(|&&busy| busy).count() >= BUSY_HITS {
            self.until = now + Duration::from_secs_f64(YIELD_HOLD);
            if self.yielding_since.is_none() {
                win::background_mode(true);
                self.yielding_since = Some(now);
                self.yields += 1;
            }
        } else if self.yielding_since.is_some() && now > self.until {
            self.finish();
        }
    }

    fn finish(&mut self) {
        if let Some(since) = self.yielding_since.take() {
            win::background_mode(false);
            self.yield_time += since.elapsed().as_secs_f64();
        }
    }
}

/// Read a file (or `limit` bytes of it, from `offset`) so Windows caches it. Returns bytes read.
fn warm(path: &Path, buf: &mut [u8], mut watch: Option<&mut DiskWatch>, limit: Option<u64>, stop: &AtomicBool, offset: u64) -> u64 {
    const FILE_FLAG_RANDOM_ACCESS: u32 = 0x1000_0000; // read-ahead off
    let mut file = match File::options().read(true).custom_flags(FILE_FLAG_RANDOM_ACCESS).open(path) {
        Ok(f) => f,
        Err(_) => return 0,
    };
    if offset > 0 && file.seek(SeekFrom::Start(offset)).is_err() {
        return 0;
    }
    let mut total = 0u64;
    while limit.is_none_or(|l| total < l) && !stop.load(Ordering::Relaxed) {
        match file.read(buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                total += n as u64;
                if let Some(w) = watch.as_deref_mut() {
                    w.tick();
                }
            }
        }
    }
    total
}

/// Every media and support file under a folder, with its size. Links to other folders are not followed.
pub fn list_files(root: &Path) -> Vec<(PathBuf, u64)> {
    let mut found = Vec::new();
    let mut folders = vec![root.to_path_buf()];
    while let Some(folder) = folders.pop() {
        let entries = match std::fs::read_dir(&folder) {
            Ok(e) => e,
            Err(_) => continue,
        };
        let mut subfolders = Vec::new();
        for entry in entries.flatten() {
            let kind = match entry.file_type() {
                Ok(k) => k,
                Err(_) => continue,
            };
            let path = entry.path();
            if kind.is_dir() {
                subfolders.push(path);
            } else if kind.is_file() && is_warm_file(&entry.file_name().to_string_lossy()) {
                if let Ok(meta) = entry.metadata() {
                    found.push((path, meta.len()));
                }
            }
        }
        // Visit subfolders in listing order.
        folders.extend(subfolders.into_iter().rev());
    }
    found
}

/// Removes the game's files from the Windows file cache: opening a file unbuffered purges it.
fn clear_from_ram(root: &Path) -> usize {
    let mut files: Vec<PathBuf> = list_files(root).into_iter().map(|(p, _)| p).collect();
    if let Ok(entries) = std::fs::read_dir(root) {
        for entry in entries.flatten() {
            let ext = crate::refs::extension(&entry.file_name().to_string_lossy());
            if ext == "html" || ext == "htm" {
                files.push(entry.path());
            }
        }
    }
    files.iter().filter(|p| win::purge_from_cache(p)).count()
}

type Tier = (&'static str, Vec<(PathBuf, u64)>, Option<u64>, bool);

/// Order the sweep by what saves the most per byte of the budget.
///
/// Whole small files come before video openings, then the rest of the videos, and files
/// the story names come before others. Folders the story never mentions are skipped, so
/// a game sitting loose in a big folder like Downloads doesn't pull unrelated files into memory.
fn build_tiers(root: &Path, html_refs: &[&[u8]]) -> (Vec<Tier>, usize) {
    let names: HashSet<String> = html_refs.iter().map(|r| clean_ref(r).rsplit('/').next().unwrap_or("").to_string()).collect();
    let (mut named_small, mut named_video) = (Vec::new(), Vec::new());
    let mut other = Vec::new();
    let mut known_top = HashSet::new();
    for (path, size) in list_files(root) {
        let rel = relative(&path, root).replace('\\', "/").to_lowercase();
        let video = is_video(&path.to_string_lossy());
        // The booster's lighter copies are what the game shows, so they count as named.
        let copy = rel.split('/').next().unwrap_or("").ends_with(&FOLDER_SUFFIX.to_lowercase());
        if copy {
            named_small.push((path, size));
        } else if names.contains(rel.rsplit('/').next().unwrap_or("")) {
            if let Some((top, _)) = rel.split_once('/') {
                known_top.insert(top.to_string());
            }
            if video { named_video.push((path, size)) } else { named_small.push((path, size)) }
        } else {
            other.push((rel, path, size, video));
        }
    }
    let keep_all = known_top.is_empty();
    let total_other = other.len();
    let kept: Vec<_> = other.into_iter().filter(|o| keep_all || known_top.contains(o.0.split('/').next().unwrap_or(""))).collect();
    let skipped = total_other - kept.len();
    let other_small: Vec<_> = kept.iter().filter(|o| !o.3).map(|o| (o.1.clone(), o.2)).collect();
    let other_video: Vec<_> = kept.iter().filter(|o| o.3).map(|o| (o.1.clone(), o.2)).collect();
    let longer_than_head = |videos: &Vec<(PathBuf, u64)>| videos.iter().filter(|v| v.1 > VIDEO_HEAD).cloned().collect::<Vec<_>>();
    // (label, files, how much of each to read, whether this finishes videos already opened)
    let tiers = vec![
        ("files the story names", named_small, None, false),
        ("video openings the story names", named_video.clone(), Some(VIDEO_HEAD), false),
        ("other files", other_small, None, false),
        ("other video openings", other_video.clone(), Some(VIDEO_HEAD), false),
        ("rest of the videos the story names", longer_than_head(&named_video), None, true),
        ("rest of the other videos", longer_than_head(&other_video), None, true),
    ];
    (tiers, skipped)
}

pub fn relative(path: &Path, root: &Path) -> String {
    path.strip_prefix(root).map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|_| path.to_string_lossy().into_owned())
}

fn wait_while(stop: &AtomicBool, mut condition: impl FnMut() -> bool) {
    while condition() && !stop.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Read the game into the file cache in disk order, up to the RAM limit, until stopped.
///
/// At the limit it waits, so raising the limit in the panel lets it carry on.
fn sweep(root: &Path, html_refs: &[&[u8]], log: &Logger, stop: &AtomicBool, ram: &Mutex<RamLimit>, tally: &mut Tally, watch: &mut DiskWatch) {
    let t0 = Instant::now();
    let (tiers, skipped) = build_tiers(root, html_refs);
    let summary: Vec<String> = tiers.iter().map(|t| format!("{} {}", t.1.len(), t.0)).collect();
    log.log(&format!("scan: {}; {} in unrelated folders skipped ({:.2}s)", summary.join(", "), skipped, t0.elapsed().as_secs_f64()));
    let floor = (win::memory().0 as f64 * RAM_FLOOR) as u64;
    let ram_bytes = || ram.lock().unwrap_or_else(|e| e.into_inner()).bytes();
    let ram_gb = || ram.lock().unwrap_or_else(|e| e.into_inner()).gb;
    let mut buf = vec![0u8; CHUNK];
    let mut stop_reason: Option<&str> = None;
    for (label, tier, limit, finishing) in tiers {
        if tier.is_empty() || stop_reason.is_some() {
            continue;
        }
        let mut ordered = tier;
        ordered.sort_by_cached_key(|item| win::disk_position(&item.0));
        let t1 = Instant::now();
        let (mut tier_files, mut tier_bytes) = (0u64, 0u64);
        for (count, (path, size)) in ordered.iter().enumerate() {
            let need = if finishing {
                size - VIDEO_HEAD
            } else if tally.first_time(path) {
                (*size).min(limit.unwrap_or(*size))
            } else {
                continue;
            };
            if tally.bytes + need > ram_bytes() && !stop.load(Ordering::Relaxed) {
                log.log(&format!("reached the {} GB limit ({:.2} GB read): waiting", ram_gb(), tally.bytes as f64 / GB));
                wait_while(stop, || tally.bytes + need > ram_bytes());
                if !stop.load(Ordering::Relaxed) {
                    log.log(&format!("limit raised to {} GB: carrying on", ram_gb()));
                }
            }
            if stop.load(Ordering::Relaxed) {
                stop_reason = Some("the game was closed");
                break;
            }
            if count % 64 == 0 && win::memory().1 < floor {
                stop_reason = Some("Windows needs the RAM for something else");
                break;
            }
            let n = warm(path, &mut buf, Some(watch), limit, stop, if finishing { VIDEO_HEAD } else { 0 });
            if limit.is_some_and(|l| *size > l + VIDEO_TAIL) {
                // Read again by the tier that finishes the video, but from RAM: count it only there.
                warm(path, &mut buf, Some(watch), Some(VIDEO_TAIL), stop, size - VIDEO_TAIL);
            }
            if !finishing {
                tally.files += 1;
            }
            tally.bytes += n;
            tier_files += 1;
            tier_bytes += n;
        }
        let dt = t1.elapsed().as_secs_f64();
        log.log(&format!(
            "{}: {}/{} files, {:.0} MB in {:.1}s ({:.0} MB/s)",
            label,
            tier_files,
            ordered.len(),
            tier_bytes as f64 / 1e6,
            dt,
            tier_bytes as f64 / 1e6 / dt.max(1e-3)
        ));
    }
    watch.finish();
    log.log(&format!("yielded to the game {} times, {:.1}s in total", watch.yields, watch.yield_time));
    if let Some(reason) = stop_reason {
        log.log(&format!("stopped: {reason}"));
    }
}

fn load_game(data: Vec<u8>, root: PathBuf, log: Logger, stop: Arc<AtomicBool>, ram: Arc<Mutex<RamLimit>>) {
    let mut buf = vec![0u8; CHUNK];
    let mut tally = Tally { bytes: 0, files: 0, seen: HashSet::new() };
    let mut watch = DiskWatch::new(&root);
    for piece in startup_slices(&data) {
        for r in find_refs(piece) {
            let rel = unquote(&String::from_utf8_lossy(r));
            let path = root.join(rel.replace('/', "\\"));
            if stop.load(Ordering::Relaxed) || rel.contains("://") || !path.is_file() || !tally.first_time(&path) {
                continue;
            }
            let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
            let video = is_video(&path.to_string_lossy());
            let budget = ram.lock().unwrap_or_else(|e| e.into_inner()).bytes();
            if tally.bytes + size.min(VIDEO_HEAD) <= budget {
                tally.bytes += warm(&path, &mut buf, Some(&mut watch), if video { Some(VIDEO_HEAD) } else { None }, &stop, 0);
                tally.files += 1;
            }
        }
    }
    log.log(&format!("start-up files ready: {}, {:.0} MB", tally.files, tally.bytes as f64 / 1e6));
    // Many games keep their file names in separate scripts instead of the story.
    let mut scripts = Vec::new();
    let mut script_bytes = 0;
    for (path, size) in list_files(&root) {
        if crate::refs::extension(&path.to_string_lossy()) != "js" || script_bytes + size > SCRIPT_MAX {
            continue;
        }
        if let Ok(text) = std::fs::read(&path) {
            script_bytes += size;
            scripts.push(text);
        }
    }
    let mut refs = find_refs(&data);
    refs.extend(scripts.iter().flat_map(|s| find_refs(s)));
    sweep(&root, &refs, &log, &stop, &ram, &mut tally, &mut watch);
    log.log(&format!("sweep finished: {} files, {:.2} GB read", tally.files, tally.bytes as f64 / GB));
}

fn open_game(game: &Path, log: &Logger) {
    if !win::start_file(game) {
        log.log("Windows couldn't open the game file");
    }
}

pub fn run(game: &Path, open: bool) {
    let started = Instant::now();
    let log = Logger(Arc::new(Mutex::new(Log {
        file: home().join("turbo_engine.log"),
        game: game.display().to_string(),
        started,
        lines: Vec::new(),
    })));
    let root = game.parent().map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from("."));
    let raw = match std::fs::read(game) {
        Ok(r) => r,
        Err(e) => {
            if open {
                open_game(game, &log);
            }
            log.log(&format!("couldn't read the game file ({e}): opened the game without the engine"));
            return;
        }
    };
    let game_id = read_game_id(&raw);
    let port = match &game_id {
        Some(id) => game_port(id),
        None => legacy_port(game),
    };

    // One engine per game folder, since it fills and clears the cache for the whole folder.
    // If it's already serving this game, a new launch just opens another page. If it's busy
    // clearing RAM after a close, wait and take over from it. If it's serving another game
    // from the same folder, that engine already holds the folder in RAM: just open the game.
    let tag = folder_tag(&root);
    let mutex = win::Mutex::new(&format!("Local\\HtmlGameTurboEngine-{tag:08x}"));
    let closing = win::Event::new(&format!("Local\\HtmlGameTurboEngine-closing-{tag:08x}"));
    if !mutex.take(0) {
        let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
        if std::net::TcpStream::connect_timeout(&addr, Duration::from_secs(1)).is_ok() {
            if open {
                open_game(game, &log);
            }
            return;
        }
        if !closing.is_set() {
            if open {
                open_game(game, &log);
            }
            log.log("another game from this folder is open with the engine: opened this one without a second engine");
            return;
        }
        if !mutex.take((HANDOFF_WAIT * 1000.0) as u32) {
            if open {
                open_game(game, &log);
            }
            log.log("the engine for this folder is still clearing RAM: opened the game without the engine");
            return;
        }
    }
    closing.reset();

    let ram = Arc::new(Mutex::new(RamLimit::load(home().join("turbo_settings.json"))));
    let mut link = match GameLink::new(port, game_id) {
        Ok(link) => link,
        Err(_) => {
            // Without the link the engine can't tell when to clear, so it doesn't fill RAM at all.
            if open {
                open_game(game, &log);
            }
            log.log(&format!("local port {port} is taken by another program: opened the game without the engine"));
            mutex.release();
            return;
        }
    };

    if open {
        open_game(game, &log);
    }
    let gb = ram.lock().unwrap_or_else(|e| e.into_inner()).gb;
    log.log(&format!(
        "read game file ({:.1} MB){}. RAM limit: {} GB",
        raw.len() as f64 / 1e6,
        if open { " and opened it" } else { "" },
        gb
    ));
    let cache_before = win::windows_cache_bytes();

    win::lower_process_priority();
    let stop = Arc::new(AtomicBool::new(false));
    let loader = {
        let (root, log, stop, ram) = (root.clone(), log.clone(), stop.clone(), ram.clone());
        std::thread::spawn(move || load_game(raw, root, log, stop, ram))
    };

    let mut on_ram_choice = |gb: u64| {
        if ram.lock().unwrap_or_else(|e| e.into_inner()).change(gb) {
            log.log(&format!("RAM limit set to {gb} GB"));
        }
    };
    let connected = link.wait_until_closed(Duration::from_secs_f64(CLOSE_GRACE), Duration::from_secs_f64(FIRST_CONNECT), &mut on_ram_choice);
    let closed_at = Instant::now();
    log.log(if connected {
        "game closed"
    } else {
        "the game page never connected in 90s: if this is an older Boosted copy, boost it again"
    });
    closing.set(); // before the port closes, so a new launch knows to wait
    link.close();
    stop.store(true, Ordering::Relaxed);
    if loader.join().is_err() {
        log.log("loading stopped after an error");
    }
    let cache_full = win::windows_cache_bytes();
    let cleared = clear_from_ram(&root);
    log.log(&format!(
        "cleared {} files from RAM in {:.1}s. Windows file cache: {:.2} GB at start, {:.2} GB at close, {:.2} GB now",
        cleared,
        closed_at.elapsed().as_secs_f64(),
        cache_before as f64 / 1e9,
        cache_full as f64 / 1e9,
        win::windows_cache_bytes() as f64 / 1e9
    ));
    mutex.release();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ports_match_the_python_version() {
        // Values computed with turbo_engine.py's game_port / legacy_port.
        assert_eq!(game_port("b812da81e687ae7c"), 28645);
        assert_eq!(legacy_port(Path::new(r"F:\English\Just one more chance 0.81\index - Boosted.html")), LEGACY_JOMC);
    }
    const LEGACY_JOMC: u16 = 28990;

    #[test]
    fn reads_game_id() {
        assert_eq!(read_game_id(br#"x<script>window.__gbData={"id":"0123456789abcdef","port":1};</script>"#).as_deref(), Some("0123456789abcdef"));
        assert_eq!(read_game_id(br#"window.__gbData={"files":["a"],"paths":{},"port":1};"#), None);
        assert_eq!(read_game_id(br#"window.__gbData={"files":["</x>"],"id":"0123456789abcdef"}"#), None);
    }

    #[test]
    fn ram_limit_reads_saved_choice() {
        let dir = std::env::temp_dir().join(format!("hgb-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("s.json");
        std::fs::write(&file, r#"{"ramGB": 8}"#).unwrap();
        assert_eq!(RamLimit::load(file.clone()).gb, 8);
        std::fs::write(&file, r#"{"ramGB": 16}"#).unwrap();
        assert_eq!(RamLimit::load(file.clone()).gb, 4);
        let mut r = RamLimit::load(file.clone());
        assert!(r.change(2) && !r.change(2) && !r.change(3));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), r#"{"ramGB": 2}"#);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
