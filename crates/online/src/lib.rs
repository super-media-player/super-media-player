//! Internet radio, links, playlist files and sponsors in videos, shared by the desktop and the Android app. The
//! app fetches the pages, each in its own way.
//!
//! The stations come from radio-browser.info, a free community database of
//! ~50,000 stations with an open API meant for players.

use serde_json::Value;

pub mod javascript;
pub mod playlist;
pub mod release;
pub mod sponsor;

/// radio-browser.info mirrors, tried in turn.
const RADIO_SERVERS: [&str; 3] = [
    "https://de1.api.radio-browser.info",
    "https://nl1.api.radio-browser.info",
    "https://at1.api.radio-browser.info",
];

#[derive(Clone, Debug, PartialEq)]
pub struct Station {
    pub uuid: String,
    pub name: String,
    pub url: String,
    pub detail: String,
}

/// "kissfm.chisinau" from "https://live.kissfm.ro/kissfm.chisinau".
pub fn name_from_url(url: &str) -> String {
    let rest = url.split_once("://").map_or(url, |x| x.1);
    let rest = rest
        .split(['?', '#'])
        .next()
        .unwrap_or(rest)
        .trim_end_matches('/');
    let last = rest.rsplit('/').next().unwrap_or(rest);
    if last.is_empty() {
        rest.to_owned()
    } else {
        last.to_owned()
    }
}

/// For a part of a web address.
pub fn enc(s: &str) -> String {
    let mut o = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                o.push(b as char)
            }
            _ => o.push_str(&format!("%{b:02X}")),
        }
    }
    o
}

/// Stations by name (and / or genre tag) in a country ("MD", "" for all),
/// most popular first.
///
/// `get` fetches a web page as text.
pub fn search_stations(
    text: &str,
    country: &str,
    get: impl Fn(&str) -> Result<String, String>,
) -> Result<Vec<Station>, String> {
    let get = |query: &str| {
        let text = get(query)?;
        serde_json::from_str(&text).map_err(|e| e.to_string())
    };
    let mut q = String::from("hidebroken=true&order=clickcount&reverse=true&limit=200");
    let text = text.trim();
    if !text.is_empty() {
        q += &format!("&name={}", enc(text));
    }
    let cc = country.trim().to_uppercase();
    if cc.len() == 2 {
        q += &format!("&countrycode={cc}");
    }
    let mut last = String::new();
    for server in RADIO_SERVERS {
        match get(&format!("{server}/json/stations/search?{q}")) {
            Ok(v) => {
                let mut list = stations_of(&v);
                // Nothing by name: the words may be a genre ("jazz").
                if list.is_empty() && !text.is_empty() {
                    let q2 = q.replace(
                        &format!("&name={}", enc(text)),
                        &format!("&tag={}", enc(&text.to_lowercase())),
                    );
                    if let Ok(v) = get(&format!("{server}/json/stations/search?{q2}")) {
                        list = stations_of(&v);
                    }
                }
                return Ok(list);
            }
            Err(e) => last = e,
        }
    }
    Err(format!("The radio directory couldn't be reached ({last})"))
}

fn stations_of(v: &Value) -> Vec<Station> {
    v.as_array()
        .map(|a| {
            a.iter()
                .filter_map(|s| {
                    let url = s["url_resolved"]
                        .as_str()
                        .filter(|u| !u.is_empty())
                        .or(s["url"].as_str())?
                        .to_owned();
                    let name = s["name"].as_str()?.trim().to_owned();
                    let mut d = Vec::new();
                    if let Some(c) = s["country"].as_str().filter(|c| !c.is_empty()) {
                        d.push(c.to_owned());
                    }
                    let tags: Vec<&str> = s["tags"]
                        .as_str()
                        .unwrap_or("")
                        .split(',')
                        .filter(|t| !t.is_empty())
                        .take(3)
                        .collect();
                    if !tags.is_empty() {
                        d.push(tags.join(", "));
                    }
                    match (s["codec"].as_str(), s["bitrate"].as_i64()) {
                        (Some(c), Some(b)) if b > 0 => d.push(format!("{c} {b} kbit/s")),
                        (Some(c), _) if !c.is_empty() => d.push(c.to_owned()),
                        _ => {}
                    }
                    Some(Station {
                        uuid: s["stationuuid"].as_str().unwrap_or("").to_owned(),
                        name,
                        url,
                        detail: d.join(" · "),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Fetch this when a station is played: the directory ranks stations by it and
/// asks players to.
pub fn played_url(uuid: &str) -> String {
    format!("{}/json/url/{}", RADIO_SERVERS[0], enc(uuid))
}

/// The web address in what someone typed or pasted, if it is one.
pub fn link(text: &str) -> Option<String> {
    const SCHEMES: [&str; 8] = [
        "http", "https", "rtsp", "rtmp", "rtmps", "mms", "mmsh", "srt",
    ];
    let text = text.trim();
    if text.is_empty() || text.contains(char::is_whitespace) {
        return None;
    }
    if let Some((scheme, rest)) = text.split_once("://") {
        let scheme = scheme.to_lowercase();
        return (SCHEMES.contains(&scheme.as_str()) && !rest.is_empty())
            .then(|| format!("{scheme}://{rest}"));
    }
    // "radio.example/live", not "kiss.fm" or "AC/DC": those may be names.
    let (host, path) = text.split_once('/')?;
    let site = host.contains('.') && !host.starts_with('.') && !host.ends_with('.');
    (site && !path.is_empty()).then(|| format!("https://{text}"))
}

/// Where a link leads, to show it: "radio.example".
pub fn host(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |x| x.1);
    let host = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    // Not the password in front of it.
    host.rsplit('@').next().unwrap_or(host)
}

#[cfg(test)]
mod tests {
    use super::*;

    const KISS: &str = r#"[{"stationuuid":"u1","name":" Kiss FM Chișinău ","url":"http://a","url_resolved":"https://b",
        "country":"Moldova","tags":"pop,dance","codec":"AAC","bitrate":80}]"#;

    #[test]
    fn reads_stations() {
        let s = stations_of(&serde_json::from_str(KISS).unwrap());
        assert_eq!(s[0].url, "https://b");
        assert_eq!(s[0].name, "Kiss FM Chișinău");
        assert_eq!(s[0].detail, "Moldova · pop, dance · AAC 80 kbit/s");
    }

    #[test]
    fn searches_by_genre_and_on_other_servers() {
        let asked = std::cell::RefCell::new(Vec::new());
        let found = search_stations(" Jazz & Co ", "md", |url| {
            asked.borrow_mut().push(url.to_owned());
            match url {
                u if u.starts_with(RADIO_SERVERS[0]) => Err("down".into()),
                u if u.contains("&tag=jazz%20%26%20co") => Ok(KISS.into()),
                _ => Ok("[]".into()),
            }
        });
        assert_eq!(found.unwrap().len(), 1);
        let asked = asked.into_inner();
        assert_eq!(asked.len(), 3);
        assert!(asked[1].contains("&name=Jazz%20%26%20Co&countrycode=MD"));
        let e = search_stations("x", "", |_| Err("no network".into()));
        assert!(e.unwrap_err().contains("no network"));
    }

    #[test]
    fn names_for_links() {
        assert_eq!(
            name_from_url("https://live.kissfm.ro/kissfm.chisinau"),
            "kissfm.chisinau"
        );
        assert_eq!(name_from_url("https://radio.example/stream/?x=1"), "stream");
        assert_eq!(name_from_url("http://host:8000/"), "host:8000");
        assert_eq!(
            host("http://me:pw@radio.example:8000/live?x"),
            "radio.example:8000"
        );
    }

    #[test]
    fn tells_links_from_names() {
        let is = |t: &str, url: &str| assert_eq!(link(t).as_deref(), Some(url));
        is(" https://a.b/c ", "https://a.b/c");
        is("HTTP://a.b", "http://a.b");
        is("radio.example/live", "https://radio.example/live");
        for name in [
            "",
            "kiss fm",
            "kiss.fm",
            "AC/DC",
            "file:///etc/x",
            "fdclose://3",
            "https://",
        ] {
            assert_eq!(link(name), None, "{name}");
        }
    }
}
