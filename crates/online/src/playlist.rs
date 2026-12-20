//! Playlist files, the same on every system: M3U / M3U8, PLS and XSPF are
//! read, M3U and XSPF written.

use std::path::Path;

/// Extensions read as playlists.
pub const EXTENSIONS: &[&str] = &["m3u", "m3u8", "pls", "xspf"];

/// One line of a playlist: a file or a web address.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub file: String,
    pub title: Option<String>,
}

impl Entry {
    pub fn is_link(&self) -> bool {
        self.file.contains("://")
    }
}

/// What to call it: its title, else the file's name.
pub fn display_name(e: &Entry) -> String {
    e.title.clone().unwrap_or_else(|| {
        if e.is_link() {
            crate::name_from_url(&e.file)
        } else {
            file_name(&e.file).to_owned()
        }
    })
}

/// "b.mkv" from "a/b.mkv" and "C:\a\b.mkv".
pub fn file_name(file: &str) -> &str {
    file.rsplit(['/', '\\']).next().unwrap_or(file)
}

// ---- reading ----

/// The entries of a playlist file, whatever its kind: programs give them wrong
/// extensions. Relative paths are taken from `base`, the file's folder.
pub fn parse(bytes: &[u8], base: &Path) -> Vec<Entry> {
    let text = String::from_utf8_lossy(bytes);
    let text = text.trim_start_matches('\u{feff}').trim_start();
    if text.starts_with('<') {
        parse_xspf(text, base)
    } else if text
        .get(..10)
        .is_some_and(|t| t.eq_ignore_ascii_case("[playlist]"))
    {
        parse_pls(text, base)
    } else {
        parse_m3u(text, base)
    }
}

fn resolve(item: &str, base: &Path) -> String {
    let item = item.trim();
    if let Some(rest) = item.strip_prefix("file://") {
        let rest = percent_decode(rest.strip_prefix("localhost").unwrap_or(rest));
        // "file:///C:/Music/a.mp3"
        let drive = rest.strip_prefix('/').filter(|r| has_drive(r));
        return drive.map_or(rest.clone(), str::to_owned);
    }
    if item.contains("://") {
        return item.to_owned();
    }
    // Windows-made playlists: backslashes.
    let item = item.replace('\\', "/");
    let p = Path::new(&item);
    if p.is_absolute() || has_drive(&item) {
        item
    } else {
        let item = item.strip_prefix("./").unwrap_or(&item);
        base.join(item).to_string_lossy().into_owned()
    }
}

fn has_drive(path: &str) -> bool {
    let b = path.as_bytes();
    b.len() > 2 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'/'
}

fn title(text: &str) -> Option<String> {
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

fn parse_m3u(text: &str, base: &Path) -> Vec<Entry> {
    let mut list = Vec::new();
    let mut name = None;
    for line in text.lines().map(str::trim) {
        if let Some(info) = line.strip_prefix("#EXTINF:") {
            name = extinf_title(info);
        } else if !line.is_empty() && !line.starts_with('#') {
            list.push(Entry {
                file: resolve(line, base),
                title: name.take(),
            });
        }
    }
    list
}

/// `-1 group="a, b",The title`: after the first comma outside of quotes.
fn extinf_title(info: &str) -> Option<String> {
    let mut quoted = false;
    let comma = info.char_indices().find(|&(_, c)| {
        quoted ^= c == '"';
        c == ',' && !quoted
    });
    // (A stray quote: the first comma, then.)
    let comma = comma.map(|(i, _)| i).or_else(|| info.find(','))?;
    title(&info[comma + 1..])
}

fn parse_pls(text: &str, base: &Path) -> Vec<Entry> {
    let mut items: Vec<(u32, String)> = Vec::new();
    let mut titles = Vec::new();
    for line in text.lines() {
        let Some((key, value)) = line.trim().split_once('=') else {
            continue;
        };
        let key = key.trim().to_lowercase();
        let number = |word: &str| key.strip_prefix(word)?.parse::<u32>().ok();
        if let Some(n) = number("file") {
            items.push((n, resolve(value, base)));
        } else if let Some(n) = number("title") {
            titles.push((n, title(value)));
        }
    }
    items.sort_by_key(|i| i.0);
    let title_of = |n: u32| titles.iter().find(|t| t.0 == n)?.1.clone();
    items
        .into_iter()
        .map(|(n, file)| Entry {
            file,
            title: title_of(n),
        })
        .collect()
}

fn parse_xspf(text: &str, base: &Path) -> Vec<Entry> {
    let inside = |text: &str, tag: &str| {
        let from = text.find(&format!("<{tag}>"))? + tag.len() + 2;
        let length = text[from..].find(&format!("</{tag}>"))?;
        Some(xml_unescape(text[from..from + length].trim()))
    };
    text.split("<track>")
        .skip(1)
        .filter_map(|track| {
            let location = inside(track, "location")?;
            // Relative ones are web addresses too: "a%20b.mp3".
            let file = if location.contains("://") {
                resolve(&location, base)
            } else {
                resolve(&percent_decode(&location), base)
            };
            Some(Entry {
                file,
                title: inside(track, "title").and_then(|t| title(&t)),
            })
        })
        .collect()
}

fn xml_unescape(s: &str) -> String {
    s.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

pub fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = |j: usize| b.get(j).and_then(|c| (*c as char).to_digit(16));
        if b[i] == b'%'
            && let (Some(h), Some(l)) = (hex(i + 1), hex(i + 2))
        {
            out.push((h * 16 + l) as u8);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

// ---- writing ----

pub fn write_m3u(entries: &[Entry]) -> String {
    let mut out = String::from("#EXTM3U\n");
    for e in entries {
        if let Some(t) = &e.title {
            out.push_str(&format!("#EXTINF:-1,{}\n", t.replace(['\n', '\r'], " ")));
        }
        if e.file.starts_with('#') {
            out.push_str("./");
        }
        out.push_str(&e.file);
        out.push('\n');
    }
    out
}

/// The entries as they go into a playlist file in `folder`: what lies in that
/// folder gets a path from there, so the folder can move to another computer.
pub fn relative_to(entries: &[Entry], folder: &Path) -> Vec<Entry> {
    let inside = |e: &Entry| {
        let path = Path::new(&e.file).strip_prefix(folder).ok()?;
        let path = path.to_str().filter(|p| !p.is_empty())?;
        // Every system reads this slash; Windows writes the other one.
        Some(if cfg!(windows) {
            path.replace('\\', "/")
        } else {
            path.to_owned()
        })
    };
    entries
        .iter()
        .map(|e| Entry {
            file: (!e.is_link())
                .then(|| inside(e))
                .flatten()
                .unwrap_or_else(|| e.file.clone()),
            title: e.title.clone(),
        })
        .collect()
}

fn uri(file: &str) -> String {
    if file.contains("://") {
        return file.to_owned();
    }
    let mut out = String::from("file://");
    for b in file.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'/' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

pub fn write_xspf(entries: &[Entry]) -> String {
    let mut out = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<playlist version=\"1\" xmlns=\"http://xspf.org/ns/0/\">\n  <trackList>\n",
    );
    for e in entries {
        out.push_str("    <track>\n");
        out.push_str(&format!(
            "      <location>{}</location>\n",
            xml_escape(&uri(&e.file))
        ));
        if let Some(t) = &e.title {
            out.push_str(&format!("      <title>{}</title>\n", xml_escape(t)));
        }
        out.push_str("    </track>\n");
    }
    out.push_str("  </trackList>\n</playlist>\n");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(file: &str, title: &str) -> Entry {
        Entry {
            file: file.into(),
            title: (!title.is_empty()).then(|| title.into()),
        }
    }

    fn read(text: &str) -> Vec<Entry> {
        parse(text.as_bytes(), Path::new("/music"))
    }

    #[test]
    fn reads_every_kind() {
        let m3u = "\u{feff}#EXTM3U\r\n#EXTINF:123,Song, live\r\nalbum/01.flac\n/abs/x.mp3\n\
            #EXTINF:-1 group=\"a, b\",Kiss FM\nhttps://radio/x\nfile:///a%20b.ogg\nsub\\c.mp3\n\
            C:\\Music\\d.mp3\nfile:///C:/e.mp3\n";
        assert_eq!(
            read(m3u),
            [
                entry("/music/album/01.flac", "Song, live"),
                entry("/abs/x.mp3", ""),
                entry("https://radio/x", "Kiss FM"),
                entry("/a b.ogg", ""),
                entry("/music/sub/c.mp3", ""),
                entry("C:/Music/d.mp3", ""),
                entry("C:/e.mp3", ""),
            ]
        );
        let pls = "[Playlist]\nFile2=b.mp3\nFile1=a.mp3\nTitle1=A\nNumberOfEntries=2\n";
        assert_eq!(
            read(pls),
            [entry("/music/a.mp3", "A"), entry("/music/b.mp3", "")]
        );
        let xspf = "<?xml?><playlist><title>No</title><trackList><track><title>A</title>\
            <location>a%20b.mp3</location></track></trackList></playlist>";
        assert_eq!(read(xspf), [entry("/music/a b.mp3", "A")]);
        assert_eq!(read(""), []);
        // Broken ones don't hurt.
        assert_eq!(read("#EXTINF\n<track>"), [entry("/music/<track>", "")]);
        assert_eq!(read("<track><location>x"), []);
    }

    #[test]
    fn comes_back_as_written() {
        let list = [
            entry("/m/a & b.mp3", "A <1>"),
            entry("https://x/y?a=1&b=2", ""),
            entry("/m/#1 \"hit\".mp3", "5\" single, B"),
        ];
        assert_eq!(read(&write_m3u(&list)), list);
        assert_eq!(read(&write_xspf(&list)), list);
        let odd = [entry("#1.mp3", "")];
        assert_eq!(read(&write_m3u(&odd)), [entry("/music/#1.mp3", "")]);
    }

    #[test]
    fn moves_with_its_folder() {
        let list = [
            entry("/m/a/b.mp3", "B"),
            entry("/other/c.mp3", ""),
            entry("https://x/y", ""),
        ];
        let moved = relative_to(&list, Path::new("/m"));
        let files: Vec<&str> = moved.iter().map(|e| e.file.as_str()).collect();
        assert_eq!(files, ["a/b.mp3", "/other/c.mp3", "https://x/y"]);
        let there = parse(write_m3u(&moved).as_bytes(), Path::new("/usb"));
        assert_eq!(there[0], entry("/usb/a/b.mp3", "B"));
    }

    #[test]
    fn names() {
        assert_eq!(display_name(&entry("C:\\a\\b.mkv", "")), "b.mkv");
        assert_eq!(display_name(&entry("http://a/b?c", "")), "b");
        assert_eq!(display_name(&entry("x", "X")), "X");
    }
}
