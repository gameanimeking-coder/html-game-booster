//! Boosting: injects booster.js into a copy of an HTML game and writes its Turbo launcher.
//!
//! The original file is never modified; a "<name> - Boosted.html" copy and a
//! "<name> - Turbo.bat" launcher are written next to it.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::engine::{game_port, list_files, read_game_id};
use crate::refs::{extension, find_refs, unquote};

pub const SUFFIX: &str = " - Boosted";
pub const BEGIN: &str = "<!-- HTML-GAME-BOOSTER:BEGIN -->";
pub const END: &str = "<!-- HTML-GAME-BOOSTER:END -->";
pub const BOOSTER_JS: &str = include_str!("../booster.js");
const LICENSE: &str = include_str!("../LICENSE");

/// booster.js with Unix line ends, whatever the checkout used.
pub fn booster_code() -> String {
    BOOSTER_JS.replace("\r\n", "\n")
}

/// Keeps "</script>" inside the code from closing the tag early.
fn escape_script_end(code: &str) -> String {
    let re = regex::Regex::new(r"(?i)</(script)").unwrap();
    re.replace_all(code, r"<\/$1").into_owned()
}

fn is_html(path: &Path) -> bool {
    matches!(extension(&path.to_string_lossy()).as_str(), "html" | "htm")
}

fn stem(path: &Path) -> String {
    path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
}

/// The games to boost: files as given, and the HTML files in any folder given.
pub fn expand(paths: &[PathBuf]) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for p in paths {
        let p = std::path::absolute(p).unwrap_or_else(|_| p.clone());
        if p.is_dir() {
            let mut files: Vec<PathBuf> = std::fs::read_dir(&p)
                .map(|entries| entries.flatten().map(|e| e.path()).collect())
                .unwrap_or_default();
            files.sort();
            for f in files {
                if f.is_file() && is_html(&f) && !stem(&f).ends_with(SUFFIX) {
                    out.push(f);
                }
            }
        } else if p.is_file() {
            out.push(p);
        }
    }
    out
}

/// JSON string, ASCII only, like Python's json.dumps.
fn json_string(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 || (c as u32) > 0x7f => {
                let mut units = [0u16; 2];
                for unit in c.encode_utf16(&mut units) {
                    out.push_str(&format!("\\u{:04x}", unit));
                }
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// What the in-game script needs to know about the game folder.
///
/// Returns (files, fixes). files lists every game file, so the script never spends
/// its limits on a path that doesn't exist, even one the game builds while running.
/// fixes maps paths that don't resolve as written to the one file they can mean.
fn game_file_map(html: &[u8], root: &Path) -> (Vec<String>, Vec<(String, String)>) {
    let mut by_name: HashMap<String, Vec<String>> = HashMap::new();
    let mut files = Vec::new();
    for (file, _) in list_files(root) {
        let rel = file
            .strip_prefix(root)
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|_| file.to_string_lossy().into_owned())
            .replace('\\', "/");
        files.push(rel.to_lowercase());
        by_name.entry(rel.rsplit('/').next().unwrap_or("").to_lowercase()).or_default().push(rel);
    }
    let mut fixes = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for r in find_refs(html) {
        if !seen.insert(r) {
            continue;
        }
        let text = String::from_utf8_lossy(r).into_owned();
        if text.contains("://") || text.contains('$') || text.chars().count() > 240 {
            continue;
        }
        let rel = unquote(&text).replace('\\', "/");
        if root.join(&rel).exists() {
            continue;
        }
        if let Some(found) = by_name.get(&rel.rsplit('/').next().unwrap_or("").to_lowercase()) {
            if found.len() == 1 {
                fixes.push((text.to_lowercase(), found[0].clone()));
            }
        }
    }
    fixes.sort();
    fixes.dedup_by(|a, b| a.0 == b.0);
    (files, fixes)
}

/// A random id for a game, 16 hex digits.
fn new_game_id() -> String {
    let mut bytes = [0u8; 8];
    crate::win::random_bytes(&mut bytes);
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Removes every injected block, so re-boosting a boosted file just refreshes it.
fn strip_blocks(html: &[u8]) -> Vec<u8> {
    let (begin, end) = (BEGIN.as_bytes(), END.as_bytes());
    let mut out = Vec::with_capacity(html.len());
    let mut at = 0;
    while let Some(b) = crate::refs::find(html, begin, at) {
        match crate::refs::find(html, end, b + begin.len()) {
            Some(e) => {
                out.extend_from_slice(&html[at..b]);
                at = e + end.len();
            }
            None => break,
        }
    }
    out.extend_from_slice(&html[at..]);
    out
}

/// Where the block goes: before the last </body>, else the last </html>, else the end.
fn insert_point(html: &[u8]) -> usize {
    let rfind = |needle: &[u8]| html.windows(needle.len()).rposition(|w| w.eq_ignore_ascii_case(needle));
    rfind(b"</body>").or_else(|| rfind(b"</html>")).unwrap_or(html.len())
}

pub struct Boosted {
    pub out: PathBuf,
    pub twine: bool,
}

pub fn boost(path: &Path, script: &str, exe: &Path) -> std::io::Result<Boosted> {
    let original = std::fs::read(path)?;
    // Re-boosting a boosted file keeps its id.
    let game_id = read_game_id(&original).unwrap_or_else(new_game_id);
    let mut html = strip_blocks(&original);
    let name = stem(path);
    let out_stem = if name.ends_with(SUFFIX) { name.clone() } else { format!("{name}{SUFFIX}") };
    let suffix = path.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
    let out = path.with_file_name(format!("{out_stem}{suffix}"));
    let root = path.parent().map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from("."));
    let (files, fixes) = game_file_map(&html, &root);
    let files_json: Vec<String> = files.iter().map(|f| json_string(f)).collect();
    let fixes_json: Vec<String> = fixes.iter().map(|(k, v)| format!("{}:{}", json_string(k), json_string(v))).collect();
    let data = format!(
        "{{\"id\":{},\"port\":{},\"files\":[{}],\"paths\":{{{}}}}}",
        json_string(&game_id),
        game_port(&game_id),
        files_json.join(","),
        fixes_json.join(",")
    )
    .replace("</", "<\\/");
    let block = format!("{BEGIN}<script>window.__gbData={data};</script>{script}{END}");
    let at = insert_point(&html);
    html.splice(at..at, block.into_bytes());
    std::fs::write(&out, &html)?;
    write_launcher(&out, exe)?;
    let has = |needle: &[u8]| crate::refs::find(&html, needle, 0).is_some();
    let twine = has(b"<tw-storydata") || has(b"id=\"store-area\"") || has(b"id=\"storeArea\"");
    Ok(Boosted { out, twine })
}

/// Create "<game> - Turbo.bat": double-click it to load the game through the Turbo Engine.
pub fn write_launcher(game: &Path, exe: &Path) -> std::io::Result<()> {
    let bat_quote = |text: &str| text.replace('%', "%%");
    let exe = bat_quote(&exe.to_string_lossy());
    let game_stem = stem(game);
    let name = game_stem.strip_suffix(SUFFIX).unwrap_or(&game_stem);
    let game_name = bat_quote(&game.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default());
    let lines = [
        "@echo off".to_string(),
        "chcp 65001 >nul".to_string(),
        format!("if not exist \"{exe}\" ("),
        "  echo HTML Game Booster was not found. Boost this game again to fix this launcher.".to_string(),
        "  pause".to_string(),
        "  exit /b 1".to_string(),
        ")".to_string(),
        format!("start \"\" \"{exe}\" --engine \"%~dp0{game_name}\""),
        String::new(),
    ];
    std::fs::write(game.with_file_name(format!("{name} - Turbo.bat")), lines.join("\r\n"))
}

/// The script block for boosting: booster.js inside a script tag.
pub fn script_block() -> String {
    format!("<script>\n{}\n</script>", escape_script_end(&booster_code()))
}

const INSTRUCTIONS: &str = "HTML GAME BOOSTER: COPY AND PASTE VERSION

WARNING: USE AT YOUR OWN RISK
Editing a game's file can break the game or damage your saves. Using this code is your own
choice, and you are responsible for what happens. It comes with no guarantee of any kind. The
authors are not responsible for anything that goes wrong, including broken games, lost saves,
lost data or any other damage. Always keep a backup. If you share a changed game, it is up to
you to make sure you are allowed to.

HOW TO USE
1. Make a backup copy of your game's .html file.
2. In this file, press Ctrl+A, then Ctrl+C. It is safe to copy all of it, including this note.
3. Open the game's .html file in Notepad++ (or another plain text editor).
4. Press Ctrl+End to jump to the end of the file.
5. Find the last </body> near the end. Click just before it. If there is no </body>, stay at the very end.
6. Press Ctrl+V, then Ctrl+S.
7. Open the game. Press Alt+B in game to see the panel.

TO REMOVE IT
Delete everything from the HTML-GAME-BOOSTER:BEGIN line to the HTML-GAME-BOOSTER:END line, or restore your backup.

WHAT THIS VERSION DOES
Loads images, videos and sounds up to 3 clicks ahead of the player, for Twine games (SugarCube and Harlowe).
It does not load the whole game into RAM. That needs the full tool, HTML Game Booster.exe:
https://github.com/gameanimeking-coder/html-game-booster
";

/// The text of "Copy Paste Code.txt": instructions, the license and the script, plain ASCII with CRLF line ends.
pub fn paste_file() -> Result<String, String> {
    let note = format!("{INSTRUCTIONS}\n{}", LICENSE.replace("\r\n", "\n"));
    if note.contains("--") {
        return Err("HTML comments can't contain two dashes in a row".into());
    }
    let text = format!("{BEGIN}\n<!--\n{note}-->\n<script>\n{}\n</script>\n{END}\n", escape_script_end(&booster_code()));
    if !text.is_ascii() {
        return Err("Keep this file plain ASCII so it pastes safely into any game's encoding".into());
    }
    Ok(text.replace('\n', "\r\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_matches_python() {
        assert_eq!(json_string("a\"b\\c"), r#""a\"b\\c""#);
        assert_eq!(json_string("\u{e9}\u{1f600}\u{1}\u{7f}"), "\"\\u00e9\\ud83d\\ude00\\u0001\u{7f}\"");
    }

    #[test]
    fn strips_every_block() {
        let html = format!("a{BEGIN}x{END}b{BEGIN}y{END}c");
        assert_eq!(strip_blocks(html.as_bytes()), b"abc");
        let open = format!("a{BEGIN}x");
        assert_eq!(strip_blocks(open.as_bytes()), open.as_bytes());
    }

    #[test]
    fn insert_point_prefers_last_body() {
        assert_eq!(insert_point(b"<body></BODY></html>"), 6);
        assert_eq!(insert_point(b"<html></html>"), 6);
        assert_eq!(insert_point(b"plain"), 5);
    }

    #[test]
    fn script_end_escaped() {
        assert_eq!(escape_script_end("x</Script>y</script"), r"x<\/Script>y<\/script");
    }

    #[test]
    fn paste_file_is_valid() {
        let text = paste_file().unwrap();
        assert!(text.is_ascii() && text.starts_with(BEGIN) && text.trim_end().ends_with(END));
        assert!(!text.contains("\r\r\n"));
    }
}
