//! The Library: links you saved (radio, audio, video), the internet radio
//! directory, and podcasts.
//!
//! - Saved links: `links.tsv` in the config folder (group, name, URL).
//! - Radio: radio-browser.info, a free community database of ~50,000
//!   stations with an open API meant for players.
//! - Podcasts: found with Apple's free podcast search; episodes come from
//!   each show's own RSS feed. Subscriptions: `podcasts.tsv`.
//!
//! Network calls run on worker threads; the UI only gets the results.

use std::cell::{Cell, RefCell};
use std::net::{IpAddr, Ipv4Addr, ToSocketAddrs};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use player_core::Player;
use serde_json::Value;
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use crate::{AppWindow, LibraryRow, network, settings};
pub use online::name_from_url;
use online::{Station, enc};

const AGENT: &str = concat!("SuperMediaPlayer/", env!("CARGO_PKG_VERSION"));
/// Saved link groups, as the Saved tab shows them.
pub const GROUPS: [&str; 3] = ["radio", "audio", "video"];
#[derive(Clone, Debug, PartialEq)]
pub struct Link {
    pub group: String,
    pub name: String,
    pub url: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Show {
    pub name: String,
    pub feed: String,
    pub author: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Episode {
    pub title: String,
    pub url: String,
    pub detail: String,
    /// The feed it came from.
    pub show: String,
}

// ---- saved links ----

fn links_file() -> Option<PathBuf> {
    settings::config_dir().map(|d| d.join("links.tsv"))
}

fn podcasts_file() -> Option<PathBuf> {
    settings::config_dir().map(|d| d.join("podcasts.tsv"))
}

fn clean(s: &str) -> String {
    s.replace(['\t', '\n', '\r'], " ").trim().to_owned()
}

pub fn parse_links(text: &str) -> Vec<Link> {
    text.lines()
        .filter_map(|l| {
            let mut it = l.splitn(3, '\t');
            let group = it.next()?.to_owned();
            let name = it.next()?.to_owned();
            let url = it.next()?.trim().to_owned();
            (GROUPS.contains(&group.as_str()) && !url.is_empty()).then_some(Link {
                group,
                name,
                url,
            })
        })
        .collect()
}

fn load_links() -> Vec<Link> {
    links_file()
        .and_then(|f| std::fs::read_to_string(f).ok())
        .map(|t| parse_links(&t))
        .unwrap_or_default()
}

fn save_links(list: &[Link]) {
    let Some(f) = links_file() else { return };
    let text: String = list
        .iter()
        .map(|l| format!("{}\t{}\t{}\n", l.group, clean(&l.name), clean(&l.url)))
        .collect();
    if let Err(e) = crate::process::atomic_write(&f, text.as_bytes(), true) {
        log::warn!("could not save links to {}: {e}", f.display());
    }
}

/// What a URL most likely is, for the group to save it in.
pub fn guess_group(url: &str, has_video: bool) -> &'static str {
    let u = url.to_lowercase();
    if has_video
        || [
            "youtube.", "youtu.be", "vimeo.", "twitch.", ".mp4", ".mkv", ".webm",
        ]
        .iter()
        .any(|k| u.contains(k))
    {
        "video"
    } else if [
        ".mp3",
        ".flac",
        ".m4a",
        ".ogg",
        ".opus",
        "soundcloud.",
        "bandcamp.",
    ]
    .iter()
    .any(|k| u.contains(k))
    {
        "audio"
    } else {
        "radio"
    }
}

// ---- radio-browser.info ----

fn get_text(url: &str) -> Result<String, String> {
    let mut resp = ureq::get(url)
        .header("User-Agent", AGENT)
        .config()
        .timeout_global(Some(Duration::from_secs(15)))
        .build()
        .call()
        .map_err(|e| e.to_string())?;
    resp.body_mut()
        .with_config()
        .limit(8 * 1024 * 1024)
        .read_to_string()
        .map_err(|e| e.to_string())
}

fn get_json(url: &str) -> Result<Value, String> {
    serde_json::from_str(&get_text(url)?).map_err(|e| e.to_string())
}

/// Stations by name or genre in a country ("MD", "" for all).
fn search_stations(text: &str, country: &str) -> Result<Vec<Station>, String> {
    online::search_stations(text, country, get_text)
}

/// Tell the directory a station was played (it ranks stations by this;
/// the API asks players to).
fn count_click(uuid: String) {
    if uuid.is_empty() {
        return;
    }
    std::thread::spawn(move || {
        let _ = get_text(&online::played_url(&uuid));
    });
}

// ---- podcasts ----

const MAX_FEED_BYTES: u64 = 10 * 1024 * 1024;
const MAX_FEED_REDIRECTS: usize = 5;

fn is_blocked_v4(ip: Ipv4Addr) -> bool {
    ip.is_loopback()
        || ip.is_private()
        || ip.is_link_local()
        || ip.is_unspecified()
        || ip.is_broadcast()
        || ip.is_multicast()
}

fn is_blocked_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_blocked_v4(v4),
        IpAddr::V6(v6) => {
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (v6.segments()[0] & 0xfe00) == 0xfc00
                || (v6.segments()[0] & 0xffc0) == 0xfe80
                || v6.to_ipv4_mapped().is_some_and(is_blocked_v4)
        }
    }
}

/// Reject non-canonical numeric IP literals like `2130706433`, `0x7f000001`, or `127.1`.
fn is_numeric_host(host: &str) -> bool {
    !host.is_empty()
        && host.split('.').all(|part| {
            if part.is_empty() {
                return false;
            }
            if let Some(hex) = part.strip_prefix("0x").or_else(|| part.strip_prefix("0X")) {
                !hex.is_empty() && hex.bytes().all(|b| b.is_ascii_hexdigit())
            } else {
                part.bytes().all(|b| b.is_ascii_digit())
            }
        })
}

/// Strictly require `http://` or `https://` and reject loopback, private, and link-local hosts.
fn validate_public_http_url(url: &str) -> Result<ureq::http::Uri, String> {
    if url.is_empty() || url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("Invalid podcast URL".into());
    }
    let uri: ureq::http::Uri = url.parse().map_err(|_| "Invalid podcast URL".to_owned())?;
    let scheme = uri
        .scheme_str()
        .ok_or_else(|| "Podcast URL must start with http:// or https://".to_owned())?;
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return Err("Podcast URL must start with http:// or https://".into());
    }
    let raw_host = uri
        .host()
        .filter(|h| !h.is_empty())
        .ok_or_else(|| "Podcast URL has no host".to_owned())?;
    let host = raw_host
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if host.is_empty()
        || host == "localhost"
        || host.ends_with(".localhost")
        || host == "ip6-localhost"
        || host == "ip6-loopback"
    {
        return Err("Podcast URLs on local or private addresses aren't allowed".into());
    }
    if let Ok(ip) = host.parse::<IpAddr>() {
        if is_blocked_ip(ip) {
            return Err("Podcast URLs on local or private addresses aren't allowed".into());
        }
    } else if is_numeric_host(&host) {
        return Err("Podcast URLs with numeric IP forms aren't allowed".into());
    }
    Ok(uri)
}

fn check_resolved_addrs(uri: &ureq::http::Uri) -> Result<(), String> {
    let host = uri
        .host()
        .unwrap_or_default()
        .trim_start_matches('[')
        .trim_end_matches(']');
    let default_port = if uri
        .scheme_str()
        .is_some_and(|s| s.eq_ignore_ascii_case("https"))
    {
        443
    } else {
        80
    };
    let port = uri.port_u16().unwrap_or(default_port);
    if let Ok(addrs) = (host, port).to_socket_addrs() {
        for addr in addrs {
            if is_blocked_ip(addr.ip()) {
                return Err("Podcast URLs on local or private addresses aren't allowed".into());
            }
        }
    }
    Ok(())
}

fn resolve_redirect(base: &ureq::http::Uri, location: &str) -> Result<String, String> {
    let loc = location.trim();
    if loc.is_empty() || loc.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("The podcast feed redirected to an invalid address".into());
    }
    let scheme = base.scheme_str().unwrap_or("https");
    let authority = base
        .authority()
        .map(|a| a.as_str())
        .ok_or_else(|| "Invalid podcast feed address".to_owned())?;
    if loc.starts_with("//") {
        return Ok(format!("{scheme}:{loc}"));
    }
    if let Some((s, _)) = loc.split_once("://") {
        if s.eq_ignore_ascii_case("http") || s.eq_ignore_ascii_case("https") {
            return Ok(loc.to_owned());
        }
        return Err("The podcast feed redirected to a disallowed scheme".into());
    }
    if loc.starts_with('/') {
        return Ok(format!("{scheme}://{authority}{loc}"));
    }
    let dir = match base.path().rfind('/') {
        Some(i) => &base.path()[..=i],
        None => "/",
    };
    Ok(format!("{scheme}://{authority}{dir}{loc}"))
}

pub fn search_podcasts(text: &str) -> Result<Vec<Show>, String> {
    let v = get_json(&format!(
        "https://itunes.apple.com/search?media=podcast&limit=50&term={}",
        enc(text.trim())
    ))
    .map_err(|e| format!("Podcast search couldn't be reached ({e})"))?;
    Ok(v["results"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|r| {
                    let feed = r["feedUrl"].as_str()?.trim().to_owned();
                    validate_public_http_url(&feed).ok()?;
                    Some(Show {
                        name: r["collectionName"].as_str()?.to_owned(),
                        feed,
                        author: r["artistName"].as_str().unwrap_or("").to_owned(),
                    })
                })
                .collect()
        })
        .unwrap_or_default())
}

/// Episodes from a feed, newest first as the feed lists them.
pub fn episodes(feed: &str) -> Result<Vec<Episode>, String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(20)))
        .max_redirects(0)
        .http_status_as_error(false)
        .build()
        .into();
    let mut current = feed.trim().to_owned();
    let mut resp = None;
    for _ in 0..=MAX_FEED_REDIRECTS {
        let uri = validate_public_http_url(&current)?;
        check_resolved_addrs(&uri)?;
        let r = agent
            .get(&current)
            .header("User-Agent", AGENT)
            .call()
            .map_err(|e| format!("The podcast feed couldn't be loaded ({e})"))?;
        let code = r.status().as_u16();
        if matches!(code, 301 | 302 | 303 | 307 | 308) {
            let Some(loc) = r.headers().get("location").and_then(|v| v.to_str().ok()) else {
                return Err("The podcast feed redirected without a target".into());
            };
            current = resolve_redirect(&uri, loc)?;
            continue;
        }
        if !(200..300).contains(&code) {
            return Err(format!("The podcast feed couldn't be loaded (HTTP {code})"));
        }
        resp = Some(r);
        break;
    }
    let mut resp = resp.ok_or_else(|| "The podcast feed redirected too many times".to_owned())?;
    let xml = resp
        .body_mut()
        .with_config()
        .limit(MAX_FEED_BYTES)
        .read_to_string()
        .map_err(|e| e.to_string())?;
    let mut list = parse_feed(&xml)?;
    list.iter_mut().for_each(|e| feed.clone_into(&mut e.show));
    Ok(list)
}

pub fn parse_feed(xml: &str) -> Result<Vec<Episode>, String> {
    let doc = roxmltree::Document::parse(xml)
        .map_err(|e| format!("The podcast feed isn't valid ({e})"))?;
    let child_text = |n: roxmltree::Node, name: &str| {
        n.children()
            .find(|c| c.tag_name().name() == name)
            .and_then(|c| c.text())
            .map(|t| t.trim().to_owned())
    };
    let mut out = Vec::new();
    for item in doc.descendants().filter(|n| n.has_tag_name("item")) {
        let Some(url) = item
            .children()
            .find(|c| c.tag_name().name() == "enclosure")
            .and_then(|e| e.attribute("url"))
            .map(|u| u.trim().to_owned())
            .filter(|u| validate_public_http_url(u).is_ok())
        else {
            continue;
        };
        let title = child_text(item, "title").unwrap_or_else(|| name_from_url(&url));
        let mut d = Vec::new();
        if let Some(date) = child_text(item, "pubDate") {
            // "Tue, 18 Nov 2026 10:00:00 GMT" → "18 Nov 2026"
            let words: Vec<&str> = date.split_whitespace().collect();
            d.push(if words.len() >= 4 {
                words[1..4].join(" ")
            } else {
                date
            });
        }
        if let Some(dur) = child_text(item, "duration").filter(|s| !s.is_empty()) {
            d.push(fmt_duration(&dur));
        }
        out.push(Episode {
            title,
            url,
            detail: d.join(" · "),
            show: String::new(),
        });
    }
    Ok(out)
}

/// itunes:duration is seconds or h:mm:ss.
fn fmt_duration(d: &str) -> String {
    match d.parse::<u64>() {
        Ok(s) => crate::fmt_clock(s as f64),
        Err(_) => d.to_owned(),
    }
}

fn load_shows() -> Vec<Show> {
    let text = podcasts_file()
        .and_then(|f| std::fs::read_to_string(f).ok())
        .unwrap_or_default();
    text.lines()
        .filter_map(|l| {
            let mut it = l.splitn(3, '\t');
            Some(Show {
                name: it.next()?.to_owned(),
                author: it.next()?.to_owned(),
                feed: it.next()?.trim().to_owned(),
            })
        })
        .filter(|s| !s.feed.is_empty())
        .collect()
}

fn save_shows(list: &[Show]) {
    let Some(f) = podcasts_file() else { return };
    let text: String = list
        .iter()
        .map(|s| {
            format!(
                "{}\t{}\t{}\n",
                clean(&s.name),
                clean(&s.author),
                clean(&s.feed)
            )
        })
        .collect();
    if let Err(e) = crate::process::atomic_write(&f, text.as_bytes(), true) {
        log::warn!("could not save podcasts to {}: {e}", f.display());
    }
}

/// The country part of the locale: "ro_MD.UTF-8" → "MD".
fn country_from_locale() -> String {
    ["LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .filter_map(|k| std::env::var(k).ok())
        .find_map(|l| {
            let region = l
                .split(['.', '@'])
                .next()?
                .split('_')
                .nth(1)?
                .to_uppercase();
            (region.len() == 2).then_some(region)
        })
        .unwrap_or_default()
}

// ---- UI ----

/// What the list in the Library shows now.
#[derive(Clone)]
enum Rows {
    Links,
    Stations(Vec<Station>),
    Shows(Vec<Show>),
    Episodes(Vec<Episode>),
    Net(Vec<Net>),
}

/// A row of the Network tab.
#[derive(Clone, Debug)]
enum Net {
    Server(network::Server),
    Share {
        uri: String,
        user: String,
    },
    Folder {
        control: String,
        id: String,
        title: String,
        count: Option<u32>,
    },
    Item {
        url: String,
        title: String,
        detail: String,
    },
    Dir(PathBuf),
    File(PathBuf),
}

thread_local! {
    /// The Network tab's folders above the one shown (for Back).
    static NET_STACK: RefCell<Vec<Vec<Net>>> = const { RefCell::new(Vec::new()) };
    static SERVERS: RefCell<Vec<network::Server>> = const { RefCell::new(Vec::new()) };
    static SHARES: RefCell<Vec<(String, String)>> = const { RefCell::new(Vec::new()) };
    static LINKS: RefCell<Vec<Link>> = const { RefCell::new(Vec::new()) };
    static SHOWS: RefCell<Vec<Show>> = const { RefCell::new(Vec::new()) };
    static ROWS: RefCell<Option<Rows>> = const { RefCell::new(None) };
    /// Bumped on tab switches, Back, and new async requests so stale replies are ignored.
    static GEN: Cell<u64> = const { Cell::new(0) };
}

fn next_gen() -> u64 {
    GEN.with(|c| {
        let next = c.get().wrapping_add(1);
        c.set(next);
        next
    })
}

fn is_current_gen(g: u64) -> bool {
    GEN.with(|c| c.get() == g)
}

fn row(title: &str, detail: &str, primary: &str, secondary: &str) -> LibraryRow {
    LibraryRow {
        title: title.into(),
        detail: detail.into(),
        primary: primary.into(),
        secondary: secondary.into(),
    }
}

fn file_name(p: &std::path::Path) -> String {
    p.file_name().map_or_else(
        || p.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    )
}

fn net_row(n: &Net) -> LibraryRow {
    match n {
        Net::Server(s) => row(
            &s.name,
            "Media server (DLNA / UPnP) on your network",
            "Open",
            "",
        ),
        Net::Share { uri, user } => row(
            uri,
            &if user.is_empty() {
                "Saved share".to_string()
            } else {
                format!("Saved share · {user}")
            },
            "Connect",
            "Forget",
        ),
        Net::Folder { title, count, .. } => row(
            title,
            &count
                .map(|c| format!("{c} items"))
                .unwrap_or_else(|| "Folder".into()),
            "Open",
            "Play all",
        ),
        Net::Item { title, detail, .. } => row(title, detail, "Play", "Add"),
        Net::Dir(p) => row(&file_name(p), "Folder", "Open", "Play all"),
        Net::File(p) => row(&file_name(p), "", "Play", "Add"),
    }
}

fn show_rows(ui: &AppWindow, rows: Rows) {
    let saved_urls: Vec<String> = LINKS.with_borrow(|l| l.iter().map(|x| x.url.clone()).collect());
    let saved_feeds: Vec<String> =
        SHOWS.with_borrow(|l| l.iter().map(|x| x.feed.clone()).collect());
    let group = GROUPS
        .get(ui.get_library_group().max(0) as usize)
        .copied()
        .unwrap_or("radio");
    let list: Vec<LibraryRow> = match &rows {
        Rows::Links => LINKS.with_borrow(|l| {
            l.iter()
                .filter(|x| x.group == group)
                .map(|x| row(&x.name, &x.url, "Play", "Remove"))
                .collect()
        }),
        Rows::Stations(s) => s
            .iter()
            .map(|x| {
                row(
                    &x.name,
                    &x.detail,
                    "Play",
                    if saved_urls.contains(&x.url) {
                        "★ Saved"
                    } else {
                        "☆ Save"
                    },
                )
            })
            .collect(),
        Rows::Shows(s) => s
            .iter()
            .map(|x| {
                row(
                    &x.name,
                    &x.author,
                    "Episodes",
                    if saved_feeds.contains(&x.feed) {
                        "Unsubscribe"
                    } else {
                        "Subscribe"
                    },
                )
            })
            .collect(),
        Rows::Episodes(e) => e
            .iter()
            .map(|x| row(&x.title, &x.detail, "Play", "Add"))
            .collect(),
        Rows::Net(n) => n.iter().map(net_row).collect(),
    };
    ui.set_library_rows(ModelRc::new(VecModel::from(list)));
    let can_back = matches!(rows, Rows::Episodes(_))
        || (matches!(rows, Rows::Net(_)) && NET_STACK.with_borrow(|s| !s.is_empty()));
    ui.set_library_episodes(can_back);
    ROWS.with_borrow_mut(|r| *r = Some(rows));
}

/// The saved links of the chosen group, in list order.
fn group_links(ui: &AppWindow) -> Vec<Link> {
    let group = GROUPS
        .get(ui.get_library_group().max(0) as usize)
        .copied()
        .unwrap_or("radio");
    LINKS.with_borrow(|l| l.iter().filter(|x| x.group == group).cloned().collect())
}

fn play(ui: &AppWindow, url: &str, append: bool) {
    if let Some(input) = crate::parse_input(url) {
        crate::open_inputs(ui, vec![input], append);
    }
}

pub fn install(ui: &AppWindow, player: &Rc<Player>, settings: Rc<RefCell<settings::Settings>>) {
    LINKS.with_borrow_mut(|l| *l = load_links());
    SHOWS.with_borrow_mut(|l| *l = load_shows());
    let saved = settings.borrow().radio_country.clone();
    ui.set_library_country(
        if saved.is_empty() {
            country_from_locale()
        } else {
            saved
        }
        .into(),
    );

    // Switching tabs (0 saved, 1 radio, 2 podcasts) or saved groups.
    let weak = ui.as_weak();
    ui.on_library_show(move || {
        let Some(ui) = weak.upgrade() else { return };
        next_gen();
        ui.set_library_busy(false);
        ui.set_library_status(SharedString::new());
        match ui.get_library_tab() {
            0 => show_rows(&ui, Rows::Links),
            1 => {
                // Opening the radio tab: the country's most played stations.
                let had = ROWS.with_borrow(|r| matches!(r, Some(Rows::Stations(_))));
                if !had {
                    ui.invoke_library_search(SharedString::new());
                }
            }
            2 => show_rows(&ui, Rows::Shows(SHOWS.with_borrow(|s| s.clone()))),
            _ => {
                NET_STACK.with_borrow_mut(|s| s.clear());
                show_rows(&ui, Rows::Net(net_home()));
                if SERVERS.with_borrow(|s| s.is_empty()) {
                    ui.invoke_library_rescan();
                }
            }
        }
    });
    install_network(ui);

    let weak = ui.as_weak();
    ui.on_library_search(move |text| {
        let Some(ui) = weak.upgrade() else { return };
        let tab = ui.get_library_tab();
        if tab == 0 {
            return;
        }
        let country = ui.get_library_country().trim().to_uppercase();
        if tab == 1 && (country.len() == 2 || country.is_empty()) {
            let mut s = settings.borrow_mut();
            if s.radio_country != country {
                s.radio_country = country.clone();
                s.save();
            }
        }
        let req = next_gen();
        ui.set_library_busy(true);
        ui.set_library_status("Searching…".into());
        let weak = ui.as_weak();
        let text = text.to_string();
        std::thread::spawn(move || {
            let result: Result<Rows, String> = if tab == 1 {
                search_stations(&text, &country).map(Rows::Stations)
            } else if text.trim().is_empty() {
                Ok(Rows::Shows(Vec::new()))
            } else {
                search_podcasts(&text).map(Rows::Shows)
            };
            let _ = weak.upgrade_in_event_loop(move |ui| {
                if !is_current_gen(req) {
                    return;
                }
                ui.set_library_busy(false);
                match result {
                    Ok(rows) => {
                        let n = match &rows {
                            Rows::Stations(s) => s.len(),
                            Rows::Shows(s) => s.len(),
                            _ => 0,
                        };
                        ui.set_library_status(
                            if n == 0 {
                                "Nothing found".to_string()
                            } else {
                                format!("{n} found")
                            }
                            .into(),
                        );
                        show_rows(&ui, rows);
                    }
                    Err(e) => ui.set_library_status(e.into()),
                }
            });
        });
    });

    // A row: play it (stations, links, episodes) or open it (a podcast).
    let weak = ui.as_weak();
    ui.on_library_activate(move |i| {
        let Some(ui) = weak.upgrade() else { return };
        let i = i.max(0) as usize;
        let rows = ROWS.with_borrow(|r| r.clone());
        match rows {
            Some(Rows::Links) => {
                if let Some(l) = group_links(&ui).get(i) {
                    play(&ui, &l.url, false);
                }
            }
            Some(Rows::Stations(s)) => {
                if let Some(st) = s.get(i) {
                    count_click(st.uuid.clone());
                    play(&ui, &st.url, false);
                    ui.set_toast(format!("Playing {}", st.name).into());
                }
            }
            Some(Rows::Episodes(e)) => {
                if let Some(ep) = e.get(i) {
                    crate::pace::episode_of(&ep.url, &ep.show);
                    play(&ui, &ep.url, false);
                }
            }
            Some(Rows::Shows(s)) => {
                let Some(show) = s.get(i).cloned() else {
                    return;
                };
                let req = next_gen();
                ui.set_library_busy(true);
                ui.set_library_status(format!("Loading {}…", show.name).into());
                let weak = ui.as_weak();
                std::thread::spawn(move || {
                    let r = episodes(&show.feed);
                    let _ = weak.upgrade_in_event_loop(move |ui| {
                        if !is_current_gen(req) {
                            return;
                        }
                        ui.set_library_busy(false);
                        match r {
                            Ok(eps) => {
                                ui.set_library_status(
                                    format!("{} · {} episodes", show.name, eps.len()).into(),
                                );
                                show_rows(&ui, Rows::Episodes(eps));
                            }
                            Err(e) => ui.set_library_status(e.into()),
                        }
                    });
                });
            }
            Some(Rows::Net(n)) => {
                if let Some(entry) = n.get(i).cloned() {
                    net_activate(&ui, entry);
                }
            }
            None => {}
        }
    });

    // The star / remove button of a row.
    let weak = ui.as_weak();
    ui.on_library_toggle_save(move |i| {
        let Some(ui) = weak.upgrade() else { return };
        let i = i.max(0) as usize;
        let rows = ROWS.with_borrow(|r| r.clone());
        match &rows {
            Some(Rows::Links) => {
                if let Some(l) = group_links(&ui).get(i) {
                    LINKS.with_borrow_mut(|all| {
                        all.retain(|x| x != l);
                        save_links(all);
                    });
                }
            }
            Some(Rows::Stations(s)) => {
                if let Some(st) = s.get(i) {
                    LINKS.with_borrow_mut(|all| {
                        if let Some(p) = all.iter().position(|x| x.url == st.url) {
                            all.remove(p);
                        } else {
                            all.push(Link {
                                group: "radio".into(),
                                name: st.name.clone(),
                                url: st.url.clone(),
                            });
                        }
                        save_links(all);
                    });
                }
            }
            Some(Rows::Shows(s)) => {
                if let Some(show) = s.get(i) {
                    SHOWS.with_borrow_mut(|all| {
                        if let Some(p) = all.iter().position(|x| x.feed == show.feed) {
                            all.remove(p);
                        } else {
                            all.push(show.clone());
                        }
                        save_shows(all);
                    });
                }
            }
            Some(Rows::Episodes(e)) => {
                if let Some(ep) = e.get(i) {
                    crate::pace::episode_of(&ep.url, &ep.show);
                    play(&ui, &ep.url, true);
                    ui.set_toast(format!("Added to the playlist: {}", ep.title).into());
                }
                return;
            }
            Some(Rows::Net(n)) => {
                if let Some(entry) = n.get(i).cloned() {
                    net_secondary(&ui, entry);
                }
                return;
            }
            _ => return,
        }
        if let Some(rows) = rows {
            show_rows(&ui, rows);
        }
    });

    // Adding a link by hand, or what is playing.
    let weak = ui.as_weak();
    ui.on_library_add(move |name, url| {
        let Some(ui) = weak.upgrade() else { return };
        let Some(url) = online::link(&url) else {
            ui.set_library_status("Type a full link, starting with http:// or https://".into());
            return;
        };
        let group = GROUPS
            .get(ui.get_library_group().max(0) as usize)
            .copied()
            .unwrap_or("radio")
            .to_owned();
        let name = if name.trim().is_empty() {
            name_from_url(&url)
        } else {
            name.trim().to_owned()
        };
        LINKS.with_borrow_mut(|all| {
            all.retain(|x| x.url != url || x.group != group);
            all.push(Link {
                group,
                name: name.clone(),
                url,
            });
            save_links(all);
        });
        ui.set_library_status(format!("Saved {name}").into());
        show_rows(&ui, Rows::Links);
    });
    let (p, weak) = (player.clone(), ui.as_weak());
    ui.on_library_save_current(move || {
        let Some(ui) = weak.upgrade() else { return };
        let Some(url) = p.get_string("path").filter(|u| !u.is_empty()) else {
            ui.set_toast("Nothing is playing".into());
            return;
        };
        let has_video = ui.get_has_video();
        let group = if url.contains("://") {
            guess_group(&url, has_video)
        } else if has_video {
            "video"
        } else {
            "audio"
        };
        // A stream's own name, else the title shown, else from the link.
        let name = p
            .get_string("metadata/by-key/icy-name")
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                p.get_string("media-title")
                    .filter(|t| !t.is_empty() && *t != url)
            })
            .unwrap_or_else(|| name_from_url(&url));
        LINKS.with_borrow_mut(|all| {
            all.retain(|x| x.url != url);
            all.push(Link {
                group: group.into(),
                name: name.clone(),
                url,
            });
            save_links(all);
        });
        let gi = GROUPS.iter().position(|g| *g == group).unwrap_or(0) as i32;
        ui.set_library_group(gi);
        ui.set_toast(
            format!(
                "Saved to {}: {name}",
                ["Radio", "Audio", "Video"][gi as usize]
            )
            .into(),
        );
        if ui.get_library_open() && ui.get_library_tab() == 0 {
            show_rows(&ui, Rows::Links);
        }
    });
    // Queue every saved link of the group (a radio night, a video list).
    let weak = ui.as_weak();
    ui.on_library_play_all(move || {
        let Some(ui) = weak.upgrade() else { return };
        let inputs: Vec<_> = group_links(&ui)
            .iter()
            .filter_map(|l| crate::parse_input(&l.url))
            .collect();
        if !inputs.is_empty() {
            crate::open_inputs(&ui, inputs, false);
        }
    });
}

// ---- the Network tab ----

fn shares_file() -> Option<PathBuf> {
    settings::config_dir().map(|d| d.join("shares.tsv"))
}

/// Strip any embedded password from a share URI (`scheme://user:pass@host/...`)
/// so passwords are never passed on the command line, shown in the UI, or saved to disk.
fn strip_uri_password(uri: &str) -> (String, Option<String>, Option<String>) {
    let Some((scheme, rest)) = uri.split_once("://") else {
        return (uri.to_owned(), None, None);
    };
    let auth_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, tail) = rest.split_at(auth_end);
    let Some((userinfo, host)) = authority.rsplit_once('@') else {
        return (uri.to_owned(), None, None);
    };
    let Some((user, pass)) = userinfo.split_once(':') else {
        return (uri.to_owned(), None, None);
    };
    let clean_uri = if user.is_empty() {
        format!("{scheme}://{host}{tail}")
    } else {
        format!("{scheme}://{user}@{host}{tail}")
    };
    (
        clean_uri,
        (!user.is_empty()).then(|| user.to_owned()),
        (!pass.is_empty()).then(|| pass.to_owned()),
    )
}

fn load_shares() -> Vec<(String, String)> {
    let text = shares_file()
        .and_then(|f| std::fs::read_to_string(f).ok())
        .unwrap_or_default();
    text.lines()
        .filter_map(|l| {
            let (uri, user) = l.split_once('\t').unwrap_or((l, ""));
            let uri = uri.trim();
            network::is_share(uri).then(|| {
                let (clean_uri, _, _) = strip_uri_password(uri);
                (clean_uri, user.trim().to_owned())
            })
        })
        .collect()
}

fn save_shares(list: &[(String, String)]) {
    let Some(f) = shares_file() else { return };
    let text: String = list
        .iter()
        .map(|(u, n)| {
            let (clean_uri, _, _) = strip_uri_password(u);
            format!("{}\t{}\n", clean(&clean_uri), clean(n))
        })
        .collect();
    if let Err(e) = crate::process::atomic_write(&f, text.as_bytes(), true) {
        log::warn!("could not save shares to {}: {e}", f.display());
    }
}

/// The top of the Network tab: media servers found, then saved shares.
fn net_home() -> Vec<Net> {
    let mut v: Vec<Net> = SERVERS.with_borrow(|s| s.iter().cloned().map(Net::Server).collect());
    v.extend(SHARES.with_borrow(|s| {
        s.iter()
            .map(|(uri, user)| Net::Share {
                uri: uri.clone(),
                user: user.clone(),
            })
            .collect::<Vec<_>>()
    }));
    v
}

/// Open a folder of the Network tab (keeping the current one for Back).
fn enter(ui: &AppWindow, entries: Vec<Net>, status: String) {
    if let Some(Rows::Net(cur)) = ROWS.with_borrow(|r| r.clone()) {
        NET_STACK.with_borrow_mut(|s| s.push(cur));
    }
    ui.set_library_status(status.into());
    show_rows(ui, Rows::Net(entries));
}

fn dir_entries(dir: &std::path::Path) -> Result<Vec<Net>, String> {
    let (dirs, files) = network::list_dir(dir)?;
    Ok(dirs
        .into_iter()
        .map(Net::Dir)
        .chain(files.into_iter().map(Net::File))
        .collect())
}

fn dlna_entries(control: &str, list: Vec<network::Entry>) -> Vec<Net> {
    list.into_iter()
        .map(|e| match e {
            network::Entry::Folder { title, id, count } => Net::Folder {
                control: control.to_owned(),
                id,
                title,
                count,
            },
            network::Entry::Item { title, url, detail } => Net::Item { url, title, detail },
        })
        .collect()
}

/// Browse a DLNA folder on a worker thread, then show it.
fn open_dlna(ui: &AppWindow, control: String, id: String, title: String) {
    let req = next_gen();
    ui.set_library_busy(true);
    ui.set_library_status(format!("Opening {title}…").into());
    let weak = ui.as_weak();
    std::thread::spawn(move || {
        let r = network::browse(&control, &id);
        let _ = weak.upgrade_in_event_loop(move |ui| {
            if !is_current_gen(req) {
                return;
            }
            ui.set_library_busy(false);
            match r {
                Ok(list) => {
                    let n = list.len();
                    enter(
                        &ui,
                        dlna_entries(&control, list),
                        format!("{title} · {n} items"),
                    );
                }
                Err(e) => ui.set_library_status(e.into()),
            }
        });
    });
}

fn net_activate(ui: &AppWindow, entry: Net) {
    match entry {
        Net::Server(s) => open_dlna(ui, s.control, "0".into(), s.name),
        Net::Folder {
            control, id, title, ..
        } => open_dlna(ui, control, id, title),
        Net::Item { url, .. } => play(ui, &url, false),
        Net::File(p) => crate::open_inputs(ui, vec![crate::Input::Path(p)], false),
        Net::Dir(p) => match dir_entries(&p) {
            Ok(list) => {
                let n = list.len();
                enter(ui, list, format!("{} · {n} items", file_name(&p)));
            }
            Err(e) => ui.set_library_status(e.into()),
        },
        Net::Share { uri, user } => {
            // The password field, when filled, is for this share.
            let password = ui.get_library_password().to_string();
            let user = if ui.get_library_user().trim().is_empty() {
                user
            } else {
                ui.get_library_user().trim().to_owned()
            };
            connect(ui, uri, user, password);
        }
    }
}

fn net_secondary(ui: &AppWindow, entry: Net) {
    match entry {
        Net::Share { uri, .. } => {
            SHARES.with_borrow_mut(|s| {
                s.retain(|x| x.0 != uri);
                save_shares(s);
            });
            show_rows(ui, Rows::Net(net_home()));
        }
        Net::Item { url, title, .. } => {
            play(ui, &url, true);
            ui.set_toast(format!("Added to the playlist: {title}").into());
        }
        Net::File(p) => crate::open_inputs(ui, vec![crate::Input::Path(p)], true),
        Net::Dir(p) => crate::open_inputs(ui, vec![crate::Input::Path(p)], false),
        Net::Folder {
            control, id, title, ..
        } => {
            // Everything playable in the folder (not its subfolders).
            ui.set_library_status(format!("Queueing {title}…").into());
            let weak = ui.as_weak();
            std::thread::spawn(move || {
                let r = network::browse(&control, &id);
                let _ = weak.upgrade_in_event_loop(move |ui| match r {
                    Ok(list) => {
                        let inputs: Vec<_> = list
                            .iter()
                            .filter_map(|e| match e {
                                network::Entry::Item { url, .. } => crate::parse_input(url),
                                _ => None,
                            })
                            .collect();
                        ui.set_library_status(
                            format!("{}: {} files queued", title, inputs.len()).into(),
                        );
                        if !inputs.is_empty() {
                            crate::open_inputs(&ui, inputs, false);
                        }
                    }
                    Err(e) => ui.set_library_status(e.into()),
                });
            });
        }
        Net::Server(_) => {}
    }
}

/// Mount a share on a worker thread, remember it, and open its folder.
fn connect(ui: &AppWindow, uri: String, mut user: String, mut password: String) {
    let raw_uri = uri.trim().to_owned();
    if !network::is_share(&raw_uri) {
        ui.set_library_status("Type an address like smb://nas/music, sftp://me@server/videos or davs://cloud.example/dav".into());
        return;
    }
    let (uri, embedded_user, embedded_pass) = strip_uri_password(&raw_uri);
    if user.is_empty()
        && let Some(u) = embedded_user
    {
        user = u;
    }
    if password.is_empty()
        && let Some(p) = embedded_pass
    {
        password = p;
    }
    let req = next_gen();
    ui.set_library_busy(true);
    ui.set_library_status(format!("Connecting to {uri}…").into());
    let weak = ui.as_weak();
    std::thread::spawn(move || {
        let r = network::mount(&uri, &user, &password)
            .and_then(|dir| dir_entries(&dir).map(|e| (dir, e)));
        let _ = weak.upgrade_in_event_loop(move |ui| {
            if !is_current_gen(req) {
                return;
            }
            ui.set_library_busy(false);
            match r {
                Ok((dir, list)) => {
                    SHARES.with_borrow_mut(|s| {
                        if !s.iter().any(|x| x.0 == uri) {
                            s.push((uri.clone(), user.clone()));
                            save_shares(s);
                        }
                    });
                    ui.set_library_password(SharedString::new());
                    let n = list.len();
                    // Back from the share goes to the Network tab's top.
                    NET_STACK.with_borrow_mut(|s| s.clear());
                    ROWS.with_borrow_mut(|r| *r = Some(Rows::Net(net_home())));
                    enter(&ui, list, format!("{} · {n} items", dir.display()));
                }
                Err(e) => ui.set_library_status(e.into()),
            }
        });
    });
}

fn install_network(ui: &AppWindow) {
    SHARES.with_borrow_mut(|s| *s = load_shares());
    let weak = ui.as_weak();
    ui.on_library_rescan(move || {
        let Some(ui) = weak.upgrade() else { return };
        let req = next_gen();
        ui.set_library_busy(true);
        ui.set_library_status("Looking for media servers on your network…".into());
        let weak = ui.as_weak();
        std::thread::spawn(move || {
            let found = network::discover(Duration::from_secs(3));
            let _ = weak.upgrade_in_event_loop(move |ui| {
                if !is_current_gen(req) {
                    return;
                }
                ui.set_library_busy(false);
                let n = found.len();
                SERVERS.with_borrow_mut(|s| *s = found);
                ui.set_library_status(
                    match n {
                        0 => "No media servers (DLNA / UPnP) answered. Shares (SMB, SFTP, WebDAV) connect with the fields above.".to_string(),
                        1 => "1 media server found".into(),
                        n => format!("{n} media servers found"),
                    }
                    .into(),
                );
                if ui.get_library_tab() == 3 && NET_STACK.with_borrow(|s| s.is_empty()) {
                    show_rows(&ui, Rows::Net(net_home()));
                }
            });
        });
    });
    let weak = ui.as_weak();
    ui.on_library_connect(move |uri, user, password| {
        if let Some(ui) = weak.upgrade() {
            connect(
                &ui,
                uri.to_string(),
                user.trim().to_owned(),
                password.to_string(),
            );
        }
    });
    let weak = ui.as_weak();
    ui.on_library_back(move || {
        let Some(ui) = weak.upgrade() else { return };
        next_gen();
        ui.set_library_busy(false);
        match ROWS.with_borrow(|r| r.clone()) {
            Some(Rows::Episodes(_)) => {
                show_rows(&ui, Rows::Shows(SHOWS.with_borrow(|s| s.clone())))
            }
            Some(Rows::Net(_)) => {
                let prev = NET_STACK
                    .with_borrow_mut(|s| s.pop())
                    .unwrap_or_else(net_home);
                ui.set_library_status(SharedString::new());
                show_rows(&ui, Rows::Net(prev));
            }
            _ => {}
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Against the real services: cargo test -- --ignored live_services
    #[test]
    #[ignore]
    fn live_services() {
        crate::tls::install();
        let st = search_stations("kiss", "MD").unwrap();
        println!(
            "{} stations; first: {} | {} | {}",
            st.len(),
            st[0].name,
            st[0].url,
            st[0].detail
        );
        assert!(st.iter().any(|s| s.name.to_lowercase().contains("kiss")));
        let jazz = search_stations("jazz", "").unwrap();
        println!("jazz: {} stations", jazz.len());
        let shows = search_podcasts("history").unwrap();
        println!("{} podcasts; first: {}", shows.len(), shows[0].name);
        let eps = episodes(&shows[0].feed).unwrap();
        println!(
            "{} episodes; first: {} | {}",
            eps.len(),
            eps[0].title,
            eps[0].detail
        );
        assert!(!eps.is_empty());
    }

    #[test]
    fn link_names_and_groups() {
        assert_eq!(
            guess_group("https://www.youtube.com/watch?v=x", false),
            "video"
        );
        assert_eq!(guess_group("https://x/song.flac", false), "audio");
        assert_eq!(
            guess_group("https://live.kissfm.ro/kissfm.chisinau", false),
            "radio"
        );
    }

    #[test]
    fn links_file_round_trip() {
        let l = parse_links(
            "radio\tKiss FM\thttps://live.kissfm.ro/kissfm.chisinau\nbad\tx\ty\nvideo\tT\t\n",
        );
        assert_eq!(l.len(), 1);
        assert_eq!(l[0].name, "Kiss FM");
    }

    #[test]
    fn feeds() {
        let feed = r#"<?xml version="1.0"?><rss xmlns:itunes="http://www.itunes.com/dtds/podcast-1.0.dtd"><channel>
            <item><title>Ep 2</title><pubDate>Tue, 18 Nov 2026 10:00:00 GMT</pubDate><itunes:duration>3725</itunes:duration>
            <enclosure url="https://x/2.mp3" type="audio/mpeg"/></item>
            <item><title>No audio</title></item></channel></rss>"#;
        let e = parse_feed(feed).unwrap();
        assert_eq!(e.len(), 1);
        assert_eq!(e[0].detail, "18 Nov 2026 · 1:02:05");

        // Unsafe / local / private podcast URLs are rejected.
        for bad in [
            "file:///etc/passwd",
            "http://127.0.0.1/feed.xml",
            "http://localhost/feed.xml",
            "http://[::1]/feed.xml",
            "http://169.254.169.254/latest/meta-data/",
            "http://10.0.0.1/feed.xml",
            "http://172.16.0.1/feed.xml",
            "http://192.168.1.1/feed.xml",
            "http://[fc00::1]/feed.xml",
            "http://0.0.0.0/feed.xml",
            "edl://%5%/etc/passwd",
        ] {
            assert!(validate_public_http_url(bad).is_err(), "{bad}");
        }
        assert!(validate_public_http_url("https://feeds.example.com/show.xml").is_ok());
        assert_eq!(
            strip_uri_password("sftp://alice:s3cr3t@nas.local/videos"),
            (
                "sftp://alice@nas.local/videos".to_owned(),
                Some("alice".to_owned()),
                Some("s3cr3t".to_owned()),
            )
        );
    }
}
