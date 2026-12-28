//! Network sources: DLNA / UPnP media servers on the local network, and
//! SMB / SFTP / WebDAV shares through GNOME's gvfs (`gio mount`).
//!
//! DLNA: an SSDP search finds the media servers; each server's description
//! names its ContentDirectory service, whose Browse action lists folders
//! and files (DIDL-Lite) with plain HTTP links mpv plays directly.
//!
//! Shares: `gio mount` connects (answering its user / password prompts),
//! and gvfs shows the share as a local folder under /run/user/<uid>/gvfs,
//! which the player browses and plays like any folder.

use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use casting::net::{AGENT, get_text, join_url, ssdp_peers, validate_lan_url, xml_escape};

#[derive(Clone, Debug, PartialEq)]
pub struct Server {
    pub name: String,
    /// The ContentDirectory control URL.
    pub control: String,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Entry {
    /// A DLNA folder: its object id.
    Folder {
        title: String,
        id: String,
        count: Option<u32>,
    },
    /// A DLNA file: its HTTP link.
    Item {
        title: String,
        url: String,
        detail: String,
    },
}

// ---- DLNA ----

/// Media servers that answer within `wait`.
pub fn discover(wait: Duration) -> Vec<Server> {
    let mut locations = Vec::new();
    ssdp_peers(
        "urn:schemas-upnp-org:device:MediaServer:1",
        wait,
        None,
        |loc, peer| locations.push((loc, peer)),
    );
    let mut out: Vec<Server> = Vec::new();
    for (loc, peer) in locations {
        match describe(&loc, peer) {
            Ok(s) if !out.iter().any(|o| o.control == s.control) => out.push(s),
            Ok(_) => {}
            Err(e) => log::info!("DLNA {loc}: {e}"),
        }
    }
    out
}

fn describe(location: &str, peer: IpAddr) -> Result<Server, String> {
    let valid_loc = validate_lan_url(location, Some(peer))
        .ok_or_else(|| "rejected non-LAN server address".to_owned())?;
    let xml = get_text(&valid_loc)?;
    let server = parse_description(&xml, &valid_loc)
        .ok_or_else(|| "no ContentDirectory service".to_owned())?;
    if validate_lan_url(&server.control, Some(peer)).is_none() {
        return Err("rejected non-LAN ContentDirectory URL".into());
    }
    Ok(server)
}

fn url_host_ip(url: &str) -> Option<IpAddr> {
    let uri = ureq::http::Uri::try_from(url).ok()?;
    let host = uri.authority()?.host();
    let ip_str = host
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(host);
    ip_str.parse().ok()
}

pub fn parse_description(xml: &str, location: &str) -> Option<Server> {
    let loc_ip = url_host_ip(location);
    let valid_loc = validate_lan_url(location, loc_ip)?;
    let doc = roxmltree::Document::parse(xml).ok()?;
    let text = |n: roxmltree::Node, name: &str| {
        n.descendants()
            .find(|c| c.tag_name().name() == name)
            .and_then(|c| c.text())
            .map(|t| t.trim().to_owned())
    };
    let root = doc.root_element();
    let base = match text(root, "URLBase").filter(|b| !b.is_empty()) {
        Some(b) => validate_lan_url(&b, loc_ip)?,
        None => valid_loc,
    };
    let name = text(root, "friendlyName").unwrap_or_else(|| "Media server".into());
    let service = root.descendants().find(|n| {
        n.has_tag_name("service")
            && n.children().any(|c| {
                c.tag_name().name() == "serviceType"
                    && c.text().is_some_and(|t| t.contains("ContentDirectory"))
            })
    })?;
    let control = text(service, "controlURL")?;
    let joined = join_url(&base, &control);
    let control = validate_lan_url(&joined, loc_ip)?;
    Some(Server { name, control })
}

/// The children of folder `id` ("0" is the top).
pub fn browse(control: &str, id: &str) -> Result<Vec<Entry>, String> {
    let control =
        validate_lan_url(control, None).ok_or_else(|| "invalid media server address".to_owned())?;
    let mut out = Vec::new();
    let mut start = 0u32;
    loop {
        let body = format!(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?>\
             <s:Envelope xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\" s:encodingStyle=\"http://schemas.xmlsoap.org/soap/encoding/\">\
             <s:Body><u:Browse xmlns:u=\"urn:schemas-upnp-org:service:ContentDirectory:1\">\
             <ObjectID>{}</ObjectID><BrowseFlag>BrowseDirectChildren</BrowseFlag><Filter>*</Filter>\
             <StartingIndex>{start}</StartingIndex><RequestedCount>200</RequestedCount><SortCriteria></SortCriteria>\
             </u:Browse></s:Body></s:Envelope>",
            xml_escape(id)
        );
        let mut resp = ureq::post(&control)
            .header("User-Agent", AGENT)
            .header("Content-Type", "text/xml; charset=\"utf-8\"")
            .header(
                "SOAPAction",
                "\"urn:schemas-upnp-org:service:ContentDirectory:1#Browse\"",
            )
            .config()
            .max_redirects(0)
            .timeout_global(Some(Duration::from_secs(15)))
            .build()
            .send(body.as_bytes())
            .map_err(|e| format!("The media server didn't answer ({e})"))?;
        if !resp.status().is_success() {
            return Err(format!("The media server answered HTTP {}", resp.status()));
        }
        let xml = resp
            .body_mut()
            .with_config()
            .limit(32 * 1024 * 1024)
            .read_to_string()
            .map_err(|e| e.to_string())?;
        let (page, returned, total) = parse_browse(&xml)?;
        out.extend(page);
        start = start.saturating_add(returned);
        if returned == 0 || start >= total || start > 20_000 {
            break;
        }
    }
    Ok(out)
}

/// A Browse answer: the entries, how many items the server returned in this
/// page (`NumberReturned`), and how many there are in all (`TotalMatches`).
pub fn parse_browse(xml: &str) -> Result<(Vec<Entry>, u32, u32), String> {
    let doc = roxmltree::Document::parse(xml)
        .map_err(|e| format!("The media server's answer isn't valid ({e})"))?;
    let field = |name: &str| {
        doc.descendants()
            .find(|n| n.tag_name().name() == name)
            .and_then(|n| n.text())
    };
    let didl = field("Result").unwrap_or("");
    let returned = field("NumberReturned").and_then(|t| t.trim().parse().ok());
    let total = field("TotalMatches")
        .and_then(|t| t.trim().parse().ok())
        .unwrap_or(0);
    if didl.trim().is_empty() {
        return Ok((Vec::new(), returned.unwrap_or(0), total));
    }
    let entries = parse_didl(didl)?;
    let returned = returned.unwrap_or(entries.len() as u32);
    Ok((entries, returned, total))
}

fn is_safe_media_url(raw: &str) -> bool {
    let url = raw.trim();
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return false;
    }
    if url.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return false;
    }
    let Ok(uri) = ureq::http::Uri::try_from(url) else {
        return false;
    };
    let Some(auth) = uri.authority() else {
        return false;
    };
    if auth.as_str().contains('@') {
        return false;
    }
    let host = auth.host();
    if host.eq_ignore_ascii_case("localhost") {
        return false;
    }
    let ip_str = host
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(host);
    if let Ok(ip) = ip_str.parse::<IpAddr>() {
        let bad_v4 = |v4: Ipv4Addr| {
            v4.is_loopback()
                || v4.is_unspecified()
                || v4.is_multicast()
                || v4.is_broadcast()
                || v4 == Ipv4Addr::new(169, 254, 169, 254)
        };
        match ip {
            IpAddr::V4(v4) if bad_v4(v4) => return false,
            IpAddr::V6(v6) => {
                if let Some(v4) = v6.to_ipv4_mapped() {
                    if bad_v4(v4) {
                        return false;
                    }
                } else if v6.is_loopback() || v6.is_unspecified() || v6.is_multicast() {
                    return false;
                }
            }
            _ => {}
        }
    }
    true
}

pub fn parse_didl(didl: &str) -> Result<Vec<Entry>, String> {
    let doc = roxmltree::Document::parse(didl)
        .map_err(|e| format!("The media server's list isn't valid ({e})"))?;
    let child = |n: roxmltree::Node, name: &str| {
        n.children()
            .find(|c| c.tag_name().name() == name)
            .and_then(|c| c.text())
            .map(|t| t.trim().to_owned())
    };
    let mut out = Vec::new();
    for n in doc.root_element().children().filter(|n| n.is_element()) {
        let title = child(n, "title").unwrap_or_else(|| "(untitled)".into());
        match n.tag_name().name() {
            "container" => out.push(Entry::Folder {
                title,
                id: n.attribute("id").unwrap_or("").to_owned(),
                count: n.attribute("childCount").and_then(|c| c.parse().ok()),
            }),
            "item" => {
                let class = child(n, "class").unwrap_or_default();
                if class.contains("imageItem") {
                    continue;
                }
                // The first link mpv can fetch.
                let Some(res) = n
                    .children()
                    .filter(|c| c.tag_name().name() == "res")
                    .find(|r| {
                        r.attribute("protocolInfo")
                            .is_none_or(|p| p.starts_with("http-get"))
                            && r.text().is_some_and(is_safe_media_url)
                    })
                else {
                    continue;
                };
                let mut d = Vec::new();
                if let Some(a) = child(n, "artist").or_else(|| child(n, "creator")) {
                    d.push(a);
                }
                if let Some(dur) = res.attribute("duration") {
                    d.push(
                        dur.split('.')
                            .next()
                            .unwrap_or(dur)
                            .trim_start_matches("0:")
                            .to_owned(),
                    );
                }
                if let Some(r) = res.attribute("resolution") {
                    d.push(r.to_owned());
                }
                out.push(Entry::Item {
                    title,
                    url: res.text().unwrap_or("").trim().to_owned(),
                    detail: d.join(" · "),
                });
            }
            _ => {}
        }
    }
    Ok(out)
}

// ---- shares through gvfs ----

/// "smb://nas/music" style addresses gvfs can mount.
pub fn is_share(uri: &str) -> bool {
    [
        "smb://", "sftp://", "ssh://", "dav://", "davs://", "ftp://", "ftps://", "afp://", "nfs://",
    ]
    .iter()
    .any(|s| uri.to_lowercase().starts_with(s))
}

/// `gio`, without the GIO module folder a snap (VS Code's, say) sets for
/// the programs it starts: that folder lacks gvfs's client module, and
/// every share then fails with "Operation not supported".
fn gio() -> Command {
    let mut c = crate::process::command("gio");
    // Its prompts in English, and folder names whole ("C" alone prints "?"
    // for letters outside of ASCII).
    c.env("LC_ALL", "C.UTF-8").env_remove("LANGUAGE");
    if std::env::var_os("SNAP").is_some()
        || std::env::var("GIO_MODULE_DIR").is_ok_and(|d| d.contains("/snap/"))
    {
        c.env_remove("GIO_MODULE_DIR");
    }
    c
}

/// Why a share wasn't mounted.
#[derive(Debug, PartialEq)]
pub enum MountError {
    Failed(String),
    /// The server can't be vouched for (SSH, the first time) and the user
    /// has to decide: what gvfs says about it, with its fingerprint.
    Untrusted(String),
}

impl From<String> for MountError {
    fn from(e: String) -> Self {
        Self::Failed(e)
    }
}

impl From<&str> for MountError {
    fn from(e: &str) -> Self {
        Self::Failed(e.to_owned())
    }
}

/// gio's question about a server it doesn't know: the text, and the number
/// of the answer that goes on.
fn trust_question(seen: &str) -> (String, Option<u32>) {
    let mut text = Vec::new();
    let mut accept = None;
    for line in seen.lines().map(str::trim) {
        let option = line
            .strip_prefix('[')
            .and_then(|l| l.split_once("] "))
            .and_then(|(n, what)| Some((n.parse::<u32>().ok()?, what.to_lowercase())));
        match option {
            Some((n, what)) => {
                let goes_on = !["cancel", "no", "abort"]
                    .iter()
                    .any(|w| what.split_whitespace().next() == Some(w));
                if goes_on && accept.is_none() {
                    accept = Some(n);
                }
            }
            None if line.to_lowercase().starts_with("choice") => {}
            None if line.is_empty() => {}
            None => text.push(line),
        }
    }
    (text.join("\n"), accept)
}

/// Mount `uri` (answering gio's prompts with `user` / `password`), then
/// return the local folder gvfs shows it as. `trusted`: what the user was
/// asked about this server ([`MountError::Untrusted`]) and agreed to. If it
/// says anything else now, such as another fingerprint, they are asked again.
pub fn mount(
    uri: &str,
    user: &str,
    password: &str,
    trusted: Option<&str>,
) -> Result<PathBuf, MountError> {
    if uri.contains(['\r', '\n', '\0']) {
        return Err("Invalid share address".into());
    }
    if user.contains(['\r', '\n']) || password.contains(['\r', '\n']) {
        return Err("User name and password cannot contain line breaks".into());
    }
    if let Some(p) = local_path(uri) {
        return Ok(p);
    }
    let mut child = gio()
        .args(["mount", "--", uri])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Couldn't run gio (GNOME's gvfs tools) to connect: {e}"))?;
    let mut stdin = child.stdin.take();
    let mut stdout = child.stdout.take().ok_or("no gio output")?;
    let stderr = child.stderr.take();
    let stderr_reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(e) = stderr {
            let _ = e.take(64 * 1024).read_to_end(&mut buf);
        }
        String::from_utf8_lossy(&buf).into_owned()
    });
    let (user, password) = (user.to_owned(), password.to_owned());
    let trusted = trusted.map(str::to_owned);
    // Read gio's prompts as they come and answer each one.
    let reader = std::thread::spawn(move || {
        let mut raw = Vec::new();
        let mut asked_password = 0;
        let mut trust_prompt: Option<String> = None;
        let mut b = [0u8; 256];
        while let Ok(n) = stdout.read(&mut b) {
            if n == 0 {
                break;
            }
            if raw.len() < 64 * 1024 {
                let take = (64 * 1024 - raw.len()).min(n);
                raw.extend_from_slice(&b[..take]);
            }
            let seen = String::from_utf8_lossy(&raw);
            let last = seen.rsplit('\n').next().unwrap_or("").to_lowercase();
            if !last.trim_end().ends_with(':') {
                continue;
            }
            let answer = if last.contains("choice") {
                // Unknown SSH host keys and TLS certificates: for the user.
                let (question, accept) = trust_question(&seen);
                match accept.filter(|_| trusted.as_ref() == Some(&question)) {
                    Some(n) => n.to_string(),
                    None => {
                        trust_prompt = Some(question);
                        break;
                    }
                }
            } else if last.contains("password") {
                asked_password += 1;
                // Asked again: the password was wrong; stop rather than loop.
                if asked_password > 1 {
                    break;
                }
                password.clone()
            } else if last.contains("user") {
                user.clone()
            } else if last.contains("domain") {
                String::new()
            } else {
                continue;
            };
            if let Some(s) = stdin.as_mut() {
                let _ = writeln!(s, "{answer}");
            }
            raw.clear();
        }
        drop(stdin);
        (String::from_utf8_lossy(&raw).into_owned(), trust_prompt)
    });
    let deadline = Instant::now() + Duration::from_secs(45);
    let status = loop {
        if let Ok(Some(s)) = child.try_wait() {
            break Some(s);
        }
        if Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    let (out, trust_prompt) = reader.join().unwrap_or_default();
    let err = stderr_reader.join().unwrap_or_default();
    if let Some(prompt) = trust_prompt {
        return Err(MountError::Untrusted(prompt));
    }
    match status {
        Some(s) if s.success() => {}
        Some(_) => {
            let msg = err
                .lines()
                .chain(out.lines())
                .map(str::trim)
                .find(|l| !l.is_empty())
                .unwrap_or("");
            let hint = if msg.contains("implement mount") || msg.contains("not supported") {
                " (GNOME's network shares need the gvfs-backends package: sudo apt install gvfs-backends)"
            } else {
                ""
            };
            return Err(format!(
                "Couldn't connect to {uri}: {}{hint}",
                if msg.is_empty() {
                    "check the address, user and password"
                } else {
                    msg
                }
            )
            .into());
        }
        None => return Err(format!("Connecting to {uri} took too long").into()),
    }
    local_path(uri)
        .ok_or_else(|| format!("Connected to {uri}, but gvfs shows no folder for it").into())
}

/// The folder gvfs shows a mounted share as.
pub fn local_path(uri: &str) -> Option<PathBuf> {
    let out = gio().args(["info", "--", uri]).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    text.lines()
        .find_map(|l| l.strip_prefix("local path: "))
        .map(PathBuf::from)
        .filter(|p| p.exists())
}

/// Folders and media files in `dir`, folders first, natural order.
pub fn list_dir(dir: &Path) -> Result<(Vec<PathBuf>, Vec<PathBuf>), String> {
    let rd = std::fs::read_dir(dir).map_err(|e| format!("Couldn't read {}: {e}", dir.display()))?;
    let (mut dirs, mut files) = (Vec::new(), Vec::new());
    for e in rd.flatten() {
        let p = e.path();
        let hidden = p
            .file_name()
            .is_some_and(|n| n.to_string_lossy().starts_with('.'));
        if hidden {
            continue;
        }
        if p.is_dir() {
            dirs.push(p);
        } else if crate::is_folder_media(&p) {
            files.push(p);
        }
    }
    let key = |p: &PathBuf| {
        p.file_name()
            .map(|n| n.to_string_lossy().to_lowercase())
            .unwrap_or_default()
    };
    dirs.sort_by(|a, b| crate::natural_cmp(&key(a), &key(b)));
    files.sort_by(|a, b| crate::natural_cmp(&key(a), &key(b)));
    Ok((dirs, files))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asks_about_unknown_servers() {
        // As gio 2.80 with gvfs 1.54 asks.
        let ssh = "Identity Verification Failed\nVerifying the identity of “nas (10.0.0.2)” failed, \
                   this happens when you log in to a computer the first time.\n\n\
                   The identity sent by the remote computer is “SHA256:KhD5”. If you want to be \
                   absolutely sure it is safe to continue, contact the system administrator.\n\
                   [1] Log In Anyway\n[2] Cancel Login\nChoice: ";
        let (text, accept) = trust_question(ssh);
        assert!(text.contains("SHA256:KhD5") && !text.contains("Choice"));
        assert!(!text.contains("Log In"));
        assert_eq!(accept, Some(1));
        assert_eq!(
            trust_question("Sure?\n[1] No\n[2] Yes\nChoice: ").1,
            Some(2)
        );
        assert_eq!(trust_question("Sure?\n[1] Cancel\nChoice: ").1, None);
    }

    /// Against a real SSH server that is not known yet:
    /// SMP_SFTP_TEST=sftp://me@host/ cargo test -- --ignored live_sftp
    #[test]
    #[ignore]
    fn live_sftp() {
        let uri = std::env::var("SMP_SFTP_TEST").unwrap();
        let ask = |trusted: Option<&str>| mount(&uri, "", "", trusted);
        let Err(MountError::Untrusted(question)) = ask(None) else {
            panic!("not asked");
        };
        println!("{question}");
        assert!(question.contains("SHA256:"));
        // Agreed to something else: asked again.
        let other = question.replace("SHA256:", "SHA256:x");
        assert_eq!(
            ask(Some(&other)),
            Err(MountError::Untrusted(question.clone()))
        );
        // (Without FUSE there is no folder, but it is connected.)
        match ask(Some(&question)) {
            Ok(_) => {}
            Err(MountError::Failed(e)) => assert!(e.starts_with("Connected to"), "{e}"),
            Err(e) => panic!("{e:?}"),
        }
    }

    /// Against a media server on the network (scratch fake_dlna.py, or a
    /// real one): cargo test -- --ignored live_dlna
    #[test]
    #[ignore]
    fn live_dlna() {
        let servers = discover(Duration::from_secs(3));
        println!("{servers:?}");
        let s = servers.first().expect("no media server answered");
        let top = browse(&s.control, "0").unwrap();
        println!("top: {top:?}");
        let Entry::Folder { id, .. } = &top[0] else {
            panic!("no folder")
        };
        let inside = browse(&s.control, id).unwrap();
        println!("inside: {inside:?}");
        assert!(matches!(&inside[0], Entry::Item { url, .. } if url.starts_with("http")));
    }

    /// gio mount's failure comes back as a message: cargo test -- --ignored mount_failure
    #[test]
    #[ignore]
    fn mount_failure_is_reported() {
        let Err(MountError::Failed(e)) = mount("smb://192.0.2.1/nothing", "", "", None) else {
            panic!("no failure");
        };
        println!("{e}");
        assert!(
            e.starts_with("Couldn't connect") || e.contains("too long"),
            "{e}"
        );
    }

    #[test]
    fn description_names_the_content_directory() {
        let xml = r#"<?xml version="1.0"?><root xmlns="urn:schemas-upnp-org:device-1-0"><device>
            <friendlyName>NAS: minidlna</friendlyName><serviceList>
            <service><serviceType>urn:schemas-upnp-org:service:ConnectionManager:1</serviceType><controlURL>/ctl/CM</controlURL></service>
            <service><serviceType>urn:schemas-upnp-org:service:ContentDirectory:1</serviceType><controlURL>/ctl/ContentDir</controlURL></service>
            </serviceList></device></root>"#;
        let s = parse_description(xml, "http://192.168.1.5:8200/rootDesc.xml").unwrap();
        assert_eq!(s.name, "NAS: minidlna");
        assert_eq!(s.control, "http://192.168.1.5:8200/ctl/ContentDir");
    }

    #[test]
    fn browse_answer_lists_folders_and_files() {
        let didl = r#"<DIDL-Lite xmlns="urn:schemas-upnp-org:metadata-1-0/DIDL-Lite/" xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:upnp="urn:schemas-upnp-org:metadata-1-0/upnp/">
            <container id="64$1" parentID="64" childCount="12"><dc:title>Albums</dc:title><upnp:class>object.container.storageFolder</upnp:class></container>
            <item id="64$2"><dc:title>Song &amp; Dance</dc:title><upnp:artist>Band</upnp:artist><upnp:class>object.item.audioItem.musicTrack</upnp:class>
              <res protocolInfo="http-get:*:audio/mpeg:*" duration="0:03:25.000">http://192.168.1.5:8200/MediaItems/22.mp3</res></item>
            <item id="64$3"><dc:title>Photo</dc:title><upnp:class>object.item.imageItem.photo</upnp:class><res protocolInfo="http-get:*:image/jpeg:*">http://x/1.jpg</res></item>
            </DIDL-Lite>"#;
        let escaped = didl
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;");
        let soap = format!(
            r#"<?xml version="1.0"?><s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/"><s:Body>
               <u:BrowseResponse xmlns:u="urn:schemas-upnp-org:service:ContentDirectory:1"><Result>{escaped}</Result>
               <NumberReturned>3</NumberReturned><TotalMatches>3</TotalMatches></u:BrowseResponse></s:Body></s:Envelope>"#
        );
        let (entries, returned, total) = parse_browse(&soap).unwrap();
        assert_eq!((returned, total), (3, 3));
        assert_eq!(entries.len(), 2);
        assert_eq!(
            entries[0],
            Entry::Folder {
                title: "Albums".into(),
                id: "64$1".into(),
                count: Some(12)
            }
        );
        match &entries[1] {
            Entry::Item { title, url, detail } => {
                assert_eq!(title, "Song & Dance");
                assert!(url.ends_with("22.mp3"));
                assert_eq!(detail, "Band · 03:25");
            }
            e => panic!("{e:?}"),
        }
    }

    #[test]
    fn share_addresses() {
        assert!(
            is_share("smb://nas/music")
                && is_share("SFTP://me@host/x")
                && is_share("davs://cloud/dav")
        );
        assert!(!is_share("https://x/y") && !is_share("/home"));
    }
}
