//! Playlist files, the same on every system: M3U / M3U8, PLS and XSPF are
//! read, M3U and XSPF written.

use std::collections::HashMap;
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

fn resolve(item: &str, base: &Path) -> Option<String> {
    let item = item.trim();
    if item.is_empty() || item.contains('\0') {
        return None;
    }
    if item
        .get(..7)
        .is_some_and(|p| p.eq_ignore_ascii_case("file://"))
    {
        let rest = &item[7..];
        if rest.is_empty() {
            return None;
        }
        let local = if rest
            .get(..10)
            .is_some_and(|p| p.eq_ignore_ascii_case("localhost/"))
        {
            Some(&rest[9..])
        } else if rest.starts_with('/') {
            Some(rest)
        } else {
            None
        };
        let path = if let Some(local) = local {
            let decoded = percent_decode(local);
            // "file:///C:/Music/a.mp3"
            decoded
                .strip_prefix('/')
                .filter(|r| has_drive(r))
                .map_or(decoded.clone(), str::to_owned)
        } else if has_drive(rest) {
            percent_decode(rest)
        } else {
            // Windows UNC: "file://server/share/a.mp3" -> "//server/share/a.mp3"
            format!("//{}", percent_decode(rest))
        };
        return (!path.is_empty() && !path.contains('\0')).then_some(path);
    }
    if item.contains("://") {
        return link(item);
    }
    // Convert backslashes on Windows or when the path looks Windows-style
    // (drive letter, UNC, or relative path with no forward slashes), without
    // corrupting Unix paths that contain a literal backslash.
    let is_win_drive_backslash = {
        let b = item.as_bytes();
        b.len() > 2 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'\\'
    };
    let is_win_unc = item.starts_with("\\\\");
    let looks_windows = cfg!(windows)
        || is_win_drive_backslash
        || is_win_unc
        || (item.contains('\\') && !item.contains('/'));
    let item: std::borrow::Cow<'_, str> = if looks_windows {
        std::borrow::Cow::Owned(item.replace('\\', "/"))
    } else {
        std::borrow::Cow::Borrowed(item)
    };
    let p = Path::new(item.as_ref());
    if p.is_absolute() || has_drive(&item) || item.starts_with("//") {
        Some(item.into_owned())
    } else {
        let rel = item.strip_prefix("./").unwrap_or(&item);
        Some(base.join(rel).to_string_lossy().into_owned())
    }
}

/// Shares and discs, which a playlist may hold besides web addresses.
const PLACES: [&str; 12] = [
    "smb", "sftp", "ssh", "dav", "davs", "ftp", "ftps", "afp", "nfs", "dvd", "bd", "cdda",
];

/// An address in a playlist. Not every kind: the player has some of its own
/// ("edl://", "lavfi://") that a file from elsewhere must not use.
fn link(item: &str) -> Option<String> {
    if item.chars().any(char::is_control) {
        return None;
    }
    let (scheme, rest) = item.split_once("://")?;
    if PLACES.iter().any(|p| scheme.eq_ignore_ascii_case(p)) {
        return Some(format!("{}://{rest}", scheme.to_ascii_lowercase()));
    }
    crate::link(&item.replace(' ', "%20"))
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
            let title = name.take();
            if let Some(file) = resolve(line, base) {
                list.push(Entry { file, title });
            }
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
    let mut titles: HashMap<u32, String> = HashMap::new();
    for line in text.lines() {
        let Some((key, value)) = line.trim().split_once('=') else {
            continue;
        };
        let key = key.trim().to_ascii_lowercase();
        let number = |word: &str| key.strip_prefix(word)?.parse::<u32>().ok();
        if let Some(n) = number("file") {
            if let Some(file) = resolve(value, base) {
                items.push((n, file));
            }
        } else if let Some(n) = number("title")
            && let Some(t) = title(value)
        {
            titles.entry(n).or_insert(t);
        }
    }
    items.sort_by_key(|i| i.0);
    items
        .into_iter()
        .map(|(n, file)| Entry {
            file,
            title: titles.get(&n).cloned(),
        })
        .collect()
}

fn parse_xspf(text: &str, base: &Path) -> Vec<Entry> {
    let Ok(doc) = roxmltree::Document::parse(text) else {
        return parse_broken_xspf(text, base);
    };
    let mut out = Vec::new();
    for track_list in doc
        .descendants()
        .filter(|n| n.is_element() && n.tag_name().name() == "trackList")
    {
        for track in track_list
            .children()
            .filter(|n| n.is_element() && n.tag_name().name() == "track")
        {
            let child_text = |tag: &str| -> Option<String> {
                let node = track
                    .children()
                    .find(|c| c.is_element() && c.tag_name().name() == tag)?;
                let text: String = node
                    .children()
                    .filter(|c| c.is_text())
                    .filter_map(|c| c.text())
                    .collect();
                Some(text)
            };
            let Some(raw_location) = child_text("location") else {
                continue;
            };
            let location = raw_location.trim();
            if location.is_empty() {
                continue;
            }
            // Relative ones are web addresses too: "a%20b.mp3".
            let file = if location.contains("://") {
                resolve(location, base)
            } else {
                resolve(&percent_decode(location), base)
            };
            let Some(file) = file else {
                continue;
            };
            out.push(Entry {
                file,
                title: child_text("title").and_then(|t| title(&t)),
            });
        }
    }
    out
}

/// One with a mistake in it, such as a bare "&": each track by itself.
fn parse_broken_xspf(text: &str, base: &Path) -> Vec<Entry> {
    let inside = |text: &str, tag: &str| {
        let from = text.find(&format!("<{tag}>"))? + tag.len() + 2;
        let length = text[from..].find(&format!("</{tag}>"))?;
        Some(xml_unescape(text[from..from + length].trim()))
    };
    text.split("<track>")
        .skip(1)
        .filter_map(|track| {
            let location = inside(track, "location")?;
            let file = if location.contains("://") {
                resolve(&location, base)
            } else {
                resolve(&percent_decode(&location), base)
            }?;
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
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            // Strip XML 1.0-illegal control characters.
            '\u{00}'..='\u{08}' | '\u{0B}' | '\u{0C}' | '\u{0E}'..='\u{1F}' => continue,
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(c),
        }
    }
    out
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
        if e.file.contains(['\r', '\n', '\0']) {
            continue;
        }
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

fn percent_encode_path(path: &str, out: &mut String) {
    for b in path.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'/' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
}

fn uri(file: &str) -> String {
    if file.contains("://") {
        return file.to_owned();
    }
    let b = file.as_bytes();
    // Windows drive path: "C:/Music/a b.mp3" or "C:\Music\a b.mp3" -> "file:///C:/Music/a%20b.mp3"
    if b.len() > 2 && b[0].is_ascii_alphabetic() && b[1] == b':' && matches!(b[2], b'/' | b'\\') {
        let mut out = String::from("file:///");
        out.push(b[0] as char);
        out.push(':');
        let rest = file[2..].replace('\\', "/");
        percent_encode_path(&rest, &mut out);
        return out;
    }
    // Windows UNC path: "//server/share/a b.mp3" -> "file://server/share/a%20b.mp3"
    if file.starts_with("//") || file.starts_with("\\\\") {
        let mut out = String::from("file://");
        let rest = file[2..].replace('\\', "/");
        percent_encode_path(&rest, &mut out);
        return out;
    }
    // Unix absolute path: "/m/a b.mp3" -> "file:///m/a%20b.mp3"
    if file.starts_with('/') {
        let mut out = String::from("file://");
        percent_encode_path(file, &mut out);
        return out;
    }
    // Relative path: keep relative (RFC 8089 forbids relative file:// URIs).
    let mut out = String::with_capacity(file.len());
    percent_encode_path(file, &mut out);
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
        let xspf = "<?xml version=\"1.0\"?><playlist><title>No</title><trackList><track><title>A</title>\
            <location>a%20b.mp3</location></track></trackList></playlist>";
        assert_eq!(read(xspf), [entry("/music/a b.mp3", "A")]);
        assert_eq!(read(""), []);
        // Broken ones don't hurt.
        assert_eq!(read("#EXTINF\n<track>"), [entry("/music/<track>", "")]);
        assert_eq!(read("<track><location>x"), []);
    }

    #[test]
    fn keeps_every_kind_of_address() {
        let files =
            |text: &str| -> Vec<String> { read(text).into_iter().map(|e| e.file).collect() };
        assert_eq!(
            files(
                "#EXTM3U\n#EXTINF:-1,TV\nudp://@239.0.0.1:1234\nrtp://239.0.0.2:5004\n\
                 smb://nas/My Music/a.mp3\nhttp://x.example/a b.mp3\nedl://x\nlavfi://y\n"
            ),
            [
                "udp://@239.0.0.1:1234",
                "rtp://239.0.0.2:5004",
                "smb://nas/My Music/a.mp3",
                "http://x.example/a%20b.mp3",
            ]
        );
    }

    #[test]
    fn xspf_with_a_mistake_is_still_read() {
        let list = read(
            "<playlist><trackList><track><location>http://x.example/a?b=1&c=2</location>\
             <title>Simon & Garfunkel</title></track>\
             <track><location>edl://x</location></track>\
             <track><location>http://x.example/2.mp3</location></track></trackList></playlist>",
        );
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].file, "http://x.example/a?b=1&c=2");
        assert_eq!(list[0].title.as_deref(), Some("Simon & Garfunkel"));
    }

    #[test]
    fn xspf_xml_features_and_escaping() {
        let xspf = r#"<?xml version="1.0" encoding="UTF-8"?>
        <xspf:playlist version="1" xmlns:xspf="http://xspf.org/ns/0/">
          <xspf:trackList>
            <!-- comment between tracks -->
            <xspf:track id="1">
              <xspf:location xml:space="preserve"><![CDATA[https://example.com/a&b]]></xspf:location>
              <xspf:title>Rock &#38; <!-- mid --> Roll &#x21;</xspf:title>
            </xspf:track>
            <xspf:track>
              <xspf:location>FILE://LOCALHOST/C:/Music/song%201.mp3</xspf:location>
              <xspf:title>Win</xspf:title>
            </xspf:track>
          </xspf:trackList>
        </xspf:playlist>"#;
        assert_eq!(
            read(xspf),
            [
                entry("https://example.com/a&b", "Rock &  Roll !"),
                entry("C:/Music/song 1.mp3", "Win"),
            ]
        );

        // xml_escape strips XML 1.0-illegal control characters so output parses cleanly.
        let with_ctrl = [entry("/m/a.mp3", "A\u{0000}\u{0007}\u{000B}\u{001F}B")];
        let written = write_xspf(&with_ctrl);
        assert_eq!(read(&written), [entry("/m/a.mp3", "AB")]);
    }

    #[test]
    fn rejects_unsafe_protocols_in_playlists() {
        let m3u = "#EXTM3U\n\
            #EXTINF:-1,Bad1\nfdclose://3\n\
            #EXTINF:-1,Bad2\nedl://%5%/etc/x\n\
            #EXTINF:-1,Bad3\nlavfi://testsrc\n\
            #EXTINF:-1,Bad4\nmemory://#EXTM3U\n\
            #EXTINF:-1,Bad5\nfd://0\n\
            #EXTINF:-1,Bad6\nav://lavfi:sine\n\
            #EXTINF:-1,Bad7\nhex://00\n\
            #EXTINF:-1,Bad8\nmf://*.png\n\
            #EXTINF:-1,Bad9\nappending://a\n\
            #EXTINF:-1,Good\nhttps://radio.example/live\n";
        assert_eq!(read(m3u), [entry("https://radio.example/live", "Good")]);

        let pls =
            "[playlist]\nFile1=edl://abc\nTitle1=Bad\nFile2=https://radio.example/ok\nTitle2=OK\n";
        assert_eq!(read(pls), [entry("https://radio.example/ok", "OK")]);

        let xspf = "<?xml version=\"1.0\"?><playlist><trackList>\
            <track><location>lavfi://sine</location><title>Bad</title></track>\
            <track><location>https://radio.example/ok</location><title>OK</title></track>\
            </trackList></playlist>";
        assert_eq!(read(xspf), [entry("https://radio.example/ok", "OK")]);
    }

    #[test]
    fn file_uris_unc_and_unix_backslashes() {
        // Case-insensitive file:// and Windows UNC paths.
        let m3u = "FILE:///a%20b.ogg\nFile://LOCALHOST/C:/e.mp3\nfile://server/share/a%20b.mp3\n\
            \\\\server\\share\\c.mp3\n/abs/AC\\DC.mp3\nalbum/AC\\DC.mp3\n";
        assert_eq!(
            read(m3u),
            [
                entry("/a b.ogg", ""),
                entry("C:/e.mp3", ""),
                entry("//server/share/a b.mp3", ""),
                entry("//server/share/c.mp3", ""),
                entry("/abs/AC\\DC.mp3", ""),
                entry("/music/album/AC\\DC.mp3", ""),
            ]
        );
    }

    #[test]
    fn uri_formatting_and_m3u_newline_sanitization() {
        // Relative paths must not get a file:// prefix.
        assert_eq!(uri("a b.mp3"), "a%20b.mp3");
        assert_eq!(uri("sub/a & b.mp3"), "sub/a%20%26%20b.mp3");
        // Windows drive paths format as RFC 8089 file:///C:/... with ':' unencoded.
        assert_eq!(uri("C:/Music/a b.mp3"), "file:///C:/Music/a%20b.mp3");
        assert_eq!(uri("C:\\Music\\a b.mp3"), "file:///C:/Music/a%20b.mp3");
        // UNC paths format as file://server/share/...
        assert_eq!(
            uri("//server/share/a b.mp3"),
            "file://server/share/a%20b.mp3"
        );
        // Unix absolute paths format as file:///...
        assert_eq!(uri("/m/a b.mp3"), "file:///m/a%20b.mp3");

        // XSPF round-trip with relative and Windows drive paths.
        let win_and_rel = [
            entry("C:/Music/a b.mp3", "Win"),
            entry("sub/a b.mp3", "Rel"),
        ];
        let xspf = write_xspf(&win_and_rel);
        assert!(xspf.contains("<location>file:///C:/Music/a%20b.mp3</location>"));
        assert!(xspf.contains("<location>sub/a%20b.mp3</location>"));
        assert_eq!(
            read(&xspf),
            [
                entry("C:/Music/a b.mp3", "Win"),
                entry("/music/sub/a b.mp3", "Rel"),
            ]
        );

        // write_m3u drops entries containing \r or \n in file path to prevent injection.
        let entries = [
            entry("/m/ok.mp3", "OK"),
            entry(
                "/m/bad.mp3\n#EXTINF:-1,Injected\nhttps://evil/x",
                "Injected",
            ),
            entry("/m/cr.mp3\rhttps://evil/y", "CR"),
        ];
        let m3u = write_m3u(&entries);
        assert_eq!(read(&m3u), [entry("/m/ok.mp3", "OK")]);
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
