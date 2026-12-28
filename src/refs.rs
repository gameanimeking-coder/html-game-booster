//! Finding file references in game text, shared by the booster and the engine.

/// Media the game can show.
pub const MEDIA_EXT: &[&str] = &[
    "webm", "mp4", "m4v", "ogv", "mov", "webp", "png", "jpg", "jpeg", "gif", "avif", "bmp", "svg",
    "ogg", "oga", "mp3", "wav", "m4a", "opus", "flac", "aac",
];
/// Files the game page itself loads.
pub const SUPPORT_EXT: &[&str] = &["js", "css", "woff2", "woff", "ttf", "otf", "json"];
pub const VIDEO_EXT: &[&str] = &["webm", "mp4", "m4v", "ogv", "mov"];
// A file name can't contain "*", and some games mark clips up as ***clip.mp4***.
const REF_DELIMITERS: &[u8] = b" \t\r\n\"'`()<>[]{}|,;=\\*";

/// The extension of a file name, lower case, without the dot.
pub fn extension(path: &str) -> String {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    match name.rfind('.') {
        // Like os.path.splitext: a leading dot (".hidden") is not an extension.
        Some(i) if name[..i].chars().any(|c| c != '.') => name[i + 1..].to_lowercase(),
        _ => String::new(),
    }
}

/// Files the engine reads and the booster lists: media and the page's support files.
pub fn is_warm_file(name: &str) -> bool {
    let ext = extension(name);
    MEDIA_EXT.contains(&ext.as_str()) || SUPPORT_EXT.contains(&ext.as_str())
}

pub fn is_video(name: &str) -> bool {
    VIDEO_EXT.contains(&extension(name).as_str())
}

fn is_word_or_dot(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'.'
}

/// File references in game text. Finds extensions first: a plain path search is too slow on 30+ MB.
///
/// Each reference ends at a known extension that isn't followed by a word character or a dot,
/// and starts after the nearest delimiter within 300 bytes before it.
pub fn find_refs(data: &[u8]) -> Vec<&[u8]> {
    let mut refs = Vec::new();
    let mut i = 0;
    while i < data.len() {
        let dot = match data[i..].iter().position(|&b| b == b'.') {
            Some(off) => i + off,
            None => break,
        };
        let start = dot + 1;
        let mut matched = None;
        for ext in MEDIA_EXT.iter().chain(SUPPORT_EXT.iter()) {
            let e = ext.as_bytes();
            let end = start + e.len();
            if end <= data.len()
                && data[start..end].eq_ignore_ascii_case(e)
                && (end == data.len() || !is_word_or_dot(data[end]))
            {
                matched = Some(end);
                break;
            }
        }
        match matched {
            Some(end) => {
                let mut at = dot as isize - 1;
                let stop = std::cmp::max(dot as isize - 300, -1);
                while at > stop && !REF_DELIMITERS.contains(&data[at as usize]) {
                    at -= 1;
                }
                refs.push(&data[(at + 1) as usize..end]);
                i = end;
            }
            None => i = dot + 1,
        }
    }
    refs
}

/// Decodes %XX escapes, reading the result as UTF-8 (invalid bytes become U+FFFD).
pub fn unquote(text: &str) -> String {
    if !text.contains('%') {
        return text.to_string();
    }
    fn hex(b: u8) -> Option<u8> {
        match b {
            b'0'..=b'9' => Some(b - b'0'),
            b'a'..=b'f' => Some(b - b'a' + 10),
            b'A'..=b'F' => Some(b - b'A' + 10),
            _ => None,
        }
    }
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(h), Some(l)) = (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                out.push(h * 16 + l);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// A reference as text: %-decoded, forward slashes, lower case.
pub fn clean_ref(r: &[u8]) -> String {
    unquote(&String::from_utf8_lossy(r)).replace('\\', "/").to_lowercase()
}

pub fn find(hay: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    if from > hay.len() || needle.is_empty() {
        return None;
    }
    hay[from..].windows(needle.len()).position(|w| w == needle).map(|p| p + from)
}

/// Parts of the game file naming what its first screen needs: the head and the start passage.
pub fn startup_slices(raw: &[u8]) -> Vec<&[u8]> {
    let mut start_pid: Option<&[u8]> = None;
    let story = match find(raw, b"<tw-storydata", 0) {
        Some(s) => {
            let end = find(raw, b">", s).unwrap_or(raw.len().saturating_sub(1)).max(s);
            let tag = &raw[s..end];
            if let Some(at) = find(tag, b"startnode=\"", 0) {
                let digits = &tag[at + 11..];
                let n = digits.iter().take_while(|b| b.is_ascii_digit()).count();
                if n > 0 && digits.get(n) == Some(&b'"') {
                    start_pid = Some(&digits[..n]);
                }
            }
            s
        }
        None => match (find(raw, b"id=\"store-area\"", 0), find(raw, b"id=\"storeArea\"", 0)) {
            (None, None) => return Vec::new(),
            (a, b) => a.max(b).unwrap(),
        },
    };
    let mut slices = vec![&raw[..story]];
    let at = match start_pid {
        Some(pid) => {
            let mut needle = b"pid=\"".to_vec();
            needle.extend_from_slice(pid);
            needle.push(b'"');
            find(raw, &needle, story)
        }
        None => find(raw, b"tiddler=\"Start\"", story),
    };
    if let Some(at) = at {
        let close: &[u8] = if start_pid.is_some() { b"</tw-passagedata>" } else { b"</div>" };
        let end = find(raw, close, at).unwrap_or_else(|| (at + 200_000).min(raw.len()));
        slices.push(&raw[at..end]);
    }
    slices
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refs(text: &str) -> Vec<String> {
        find_refs(text.as_bytes()).iter().map(|r| String::from_utf8_lossy(r).into_owned()).collect()
    }

    #[test]
    fn finds_paths_like_the_python_version() {
        assert_eq!(refs(r#"<img src="images/a b.png"> [img[img/x.JPG]]"#), vec!["b.png", "img/x.JPG"]);
        // Longer extensions win when the shorter one is followed by a word character.
        assert_eq!(refs("data.json script.js"), vec!["data.json", "script.js"]);
        assert_eq!(refs("photo.jpeg font.woff2 font.woff"), vec!["photo.jpeg", "font.woff2", "font.woff"]);
        // Not followed by a word character or a dot.
        assert_eq!(refs("file.png.bak x.pngs y.mp4"), vec!["y.mp4"]);
        assert_eq!(refs("end.ogg"), vec!["end.ogg"]);
        assert_eq!(refs("***AA1.mp4***"), vec!["AA1.mp4"]);
        assert_eq!(refs("a\\b\\c.webm"), vec!["c.webm"]);
    }

    #[test]
    fn unquotes() {
        assert_eq!(unquote("a%20b%2Fc"), "a b/c");
        assert_eq!(unquote("100%"), "100%");
        assert_eq!(unquote("%zz%4"), "%zz%4");
        assert_eq!(unquote("caf%C3%A9"), "café");
        assert_eq!(clean_ref(b"Img\\My%20Pic.PNG"), "img/my pic.png");
    }

    #[test]
    fn extensions() {
        assert_eq!(extension("a.PNG"), "png");
        assert_eq!(extension(".png"), "");
        assert_eq!(extension("noext"), "");
        assert_eq!(extension("dir.v2/file"), "");
        assert_eq!(extension("C:\\g\\a.Mov"), "mov");
        assert!(is_video("x.MP4"));
        assert!(is_warm_file("x.woff2") && !is_warm_file("x.html"));
    }

    #[test]
    fn startup_slices_find_start_passage() {
        let raw = br#"<head>h</head><tw-storydata startnode="2" x><tw-passagedata pid="1">a</tw-passagedata><tw-passagedata pid="2" name="S">[img[s.png]]</tw-passagedata>"#;
        let s = startup_slices(raw);
        assert_eq!(s.len(), 2);
        assert_eq!(s[0], b"<head>h</head>");
        assert_eq!(s[1], br#"pid="2" name="S">[img[s.png]]"#);
        assert!(startup_slices(b"<html>plain</html>").is_empty());
    }
}
