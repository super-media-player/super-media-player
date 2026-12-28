//! What finding devices and talking to them needs of the network: UPnP's
//! search (SSDP), small pages, links, and this computer's own address.

use std::net::{IpAddr, Ipv4Addr, UdpSocket};
use std::time::{Duration, Instant};

pub const AGENT: &str = concat!(
    "SuperMediaPlayer/",
    env!("CARGO_PKG_VERSION"),
    " UPnP/1.0 DLNADOC/1.50"
);

/// Maximum unique SSDP locations collected in a single search.
const MAX_SSDP_LOCATIONS: usize = 64;

/// Whether `ip` is a routable local-network address we are willing to contact
/// for SSDP/UPnP discovery (rejects loopback, unspecified, multicast, broadcast,
/// public Internet, and cloud metadata `169.254.169.254`).
fn is_allowed_lan_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_allowed_lan_v4(v4),
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_allowed_lan_v4(v4);
            }
            if v6.is_loopback() || v6.is_unspecified() || v6.is_multicast() {
                return false;
            }
            let seg0 = v6.segments()[0];
            // Unique Local Address (fc00::/7) or link-local unicast (fe80::/10).
            (seg0 & 0xfe00) == 0xfc00 || (seg0 & 0xffc0) == 0xfe80
        }
    }
}

fn is_allowed_lan_v4(v4: Ipv4Addr) -> bool {
    if v4.is_loopback() || v4.is_unspecified() || v4.is_multicast() || v4.is_broadcast() {
        return false;
    }
    // Cloud metadata endpoint (AWS/GCP/Azure IMDS).
    if v4 == Ipv4Addr::new(169, 254, 169, 254) {
        return false;
    }
    // 100.64.0.0/10: devices reached through Tailscale.
    let tailscale = v4.octets()[0] == 100 && v4.octets()[1] & 0xc0 == 64;
    v4.is_private() || v4.is_link_local() || tailscale
}

fn canonical_ip(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(ip, IpAddr::V4),
        IpAddr::V4(_) => ip,
    }
}

/// Validate a UPnP/DLNA `http://` URL so SSDP/XML responses cannot steer
/// requests to loopback, cloud metadata, foreign hosts, or non-HTTP schemes.
///
/// When `expected_ip` is `Some(ip)`, the URL's host must parse to that same IP
/// address (and still be an allowed LAN address). When `expected_ip` is `None`,
/// the host must be a valid non-loopback LAN/private IP address.
pub fn validate_lan_url(url: &str, expected_ip: Option<IpAddr>) -> Option<String> {
    if url.is_empty() || url.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return None;
    }
    let uri = ureq::http::Uri::try_from(url).ok()?;
    if !uri
        .scheme_str()
        .is_some_and(|s| s.eq_ignore_ascii_case("http"))
    {
        return None;
    }
    let auth = uri.authority()?;
    if auth.as_str().contains('@') {
        return None;
    }
    let host = auth.host();
    let ip_str = host
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(host);
    let ip: IpAddr = ip_str.parse().ok()?;
    if !is_allowed_lan_ip(ip) {
        return None;
    }
    if let Some(expected) = expected_ip
        && canonical_ip(ip) != canonical_ip(expected)
    {
        return None;
    }
    Some(url.to_owned())
}

/// Ask for UPnP devices of type `st` on the network (or only the computer
/// `only`) and report each one's validated description link along with the
/// UDP responder's IP address, once, as it answers.
pub fn ssdp_peers(
    st: &str,
    wait: Duration,
    only: Option<Ipv4Addr>,
    mut found: impl FnMut(String, IpAddr),
) {
    let Ok(sock) = UdpSocket::bind("0.0.0.0:0") else {
        return;
    };
    let _ = sock.set_multicast_ttl_v4(2);
    let _ = sock.set_read_timeout(Some(Duration::from_millis(300)));
    let msg = format!(
        "M-SEARCH * HTTP/1.1\r\nHOST: 239.255.255.250:1900\r\nMAN: \"ssdp:discover\"\r\nMX: 2\r\nST: {st}\r\n\r\n"
    );
    let to = std::net::SocketAddr::new(
        only.unwrap_or(Ipv4Addr::new(239, 255, 255, 250)).into(),
        1900,
    );
    // UDP can drop a packet: ask twice.
    for _ in 0..2 {
        let _ = sock.send_to(msg.as_bytes(), to);
    }
    let mut seen: Vec<String> = Vec::new();
    let end = Instant::now() + wait;
    let mut buf = [0u8; 4096];
    while Instant::now() < end && seen.len() < MAX_SSDP_LOCATIONS {
        if let Ok((n, peer)) = sock.recv_from(&mut buf) {
            let text = String::from_utf8_lossy(&buf[..n]);
            // Some devices answer every search, whatever it asks for.
            let right = header(&text, "st").is_none_or(|t| {
                let no_version =
                    |s: &str| s.trim_end_matches(|c: char| c.is_ascii_digit()).to_owned();
                no_version(&t) == no_version(st)
            });
            if !right {
                continue;
            }
            let Some(loc) = header(&text, "location") else {
                continue;
            };
            let Some(valid) = validate_lan_url(&loc, Some(peer.ip())) else {
                log::debug!("ssdp: rejected location {loc:?} from {}", peer.ip());
                continue;
            };
            if !seen.contains(&valid) {
                seen.push(valid.clone());
                found(valid, peer.ip());
            }
        }
    }
}

/// Ask for UPnP devices of type `st` on the network (or only the computer
/// `only`) and report each one's description link, once, as it answers.
pub fn ssdp(
    st: &str,
    wait: Duration,
    only: Option<Ipv4Addr>,
    mut found: impl FnMut(String),
) {
    ssdp_peers(st, wait, only, |loc, _| found(loc));
}

pub fn header(response: &str, name: &str) -> Option<String> {
    response.lines().find_map(|l| {
        let (k, v) = l.split_once(':')?;
        k.trim()
            .eq_ignore_ascii_case(name)
            .then(|| v.trim().to_owned())
    })
}

pub fn get_text(url: &str) -> Result<String, String> {
    let mut resp = ureq::get(url)
        .header("User-Agent", AGENT)
        .config()
        .max_redirects(0)
        .timeout_global(Some(Duration::from_secs(8)))
        .build()
        .call()
        .map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        return Err(format!("HTTP {}", resp.status()));
    }
    resp.body_mut()
        .with_config()
        .limit(8 * 1024 * 1024)
        .read_to_string()
        .map_err(|e| e.to_string())
}

/// Resolve `href` against `base` ("http://host:port/desc.xml").
pub fn join_url(base: &str, href: &str) -> String {
    if href.contains("://") {
        return href.to_owned();
    }
    let Some((scheme, rest)) = base.split_once("://") else {
        return href.to_owned();
    };
    if href.starts_with("//") {
        return format!("{scheme}:{href}");
    }
    let without_qf = rest.split(['?', '#']).next().unwrap_or(rest);
    let (authority, path) = match without_qf.split_once('/') {
        Some((a, p)) => (a, Some(p)),
        None => (without_qf, None),
    };
    if let Some(abs) = href.strip_prefix('/') {
        return format!("{scheme}://{authority}/{abs}");
    }
    if href.is_empty() {
        return format!("{scheme}://{without_qf}");
    }
    match path.and_then(|p| p.rsplit_once('/')) {
        Some((dir, _)) if !dir.is_empty() => format!("{scheme}://{authority}/{dir}/{href}"),
        _ => format!("{scheme}://{authority}/{href}"),
    }
}

pub fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            // Strip XML 1.0-illegal control characters.
            '\x00'..='\x08' | '\x0B' | '\x0C' | '\x0E'..='\x1F' => {}
            _ => out.push(c),
        }
    }
    out
}

/// 128 random bits as hex, from the system's CSPRNG (via ring).
pub fn secret() -> String {
    let mut b = [0u8; 16];
    crate::tls::provider()
        .secure_random
        .fill(&mut b)
        .expect("system CSPRNG failed");
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// This computer's address on the local network (no packet is sent: a UDP
/// "connect" only picks the route).
pub fn lan_ip() -> Option<IpAddr> {
    let s = UdpSocket::bind("0.0.0.0:0").ok()?;
    s.connect("192.0.2.1:80").ok()?;
    Some(s.local_addr().ok()?.ip()).filter(|ip| !ip.is_loopback() && !ip.is_unspecified())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    #[test]
    fn ssdp_headers_and_urls() {
        let r = "HTTP/1.1 200 OK\r\nCACHE-CONTROL: max-age=1800\r\nLocation: http://192.168.1.5:8200/rootDesc.xml\r\n\r\n";
        assert_eq!(
            header(r, "location").as_deref(),
            Some("http://192.168.1.5:8200/rootDesc.xml")
        );
        assert_eq!(
            join_url("http://h:8200/rootDesc.xml", "/ctl/ContentDir"),
            "http://h:8200/ctl/ContentDir"
        );
        assert_eq!(
            join_url("http://h:8200/dev/desc.xml", "ctl"),
            "http://h:8200/dev/ctl"
        );
        assert_eq!(
            join_url("http://192.168.1.5:8200", "ctl"),
            "http://192.168.1.5:8200/ctl"
        );
        assert_eq!(
            join_url("http://192.168.1.5:8200?a=1/2#f/3", "ctl"),
            "http://192.168.1.5:8200/ctl"
        );
        assert_eq!(
            join_url("http://192.168.1.5:8200/dev/desc.xml?a=1/2#f/3", "ctl"),
            "http://192.168.1.5:8200/dev/ctl"
        );
        assert_eq!(
            join_url("http://192.168.1.5:8200/desc.xml", "//192.168.1.5:8201/ctl"),
            "http://192.168.1.5:8201/ctl"
        );
        assert_eq!(join_url("http://h/x.xml", "http://o/c"), "http://o/c");
    }

    #[test]
    fn validate_lan_url_checks() {
        let lan: IpAddr = "192.168.1.5".parse().unwrap();
        let other_lan: IpAddr = "192.168.1.6".parse().unwrap();
        assert_eq!(
            validate_lan_url("http://192.168.1.5:8200/desc.xml", Some(lan)).as_deref(),
            Some("http://192.168.1.5:8200/desc.xml")
        );
        assert_eq!(
            validate_lan_url("http://192.168.1.5:8200/desc.xml", Some(other_lan)),
            None
        );
        assert!(validate_lan_url("http://10.0.0.5/x", None).is_some());
        assert!(validate_lan_url("http://172.16.1.2:9000/x", None).is_some());
        assert!(validate_lan_url("http://169.254.1.2/x", None).is_some());
        assert!(validate_lan_url("http://100.101.102.103:9197/dmr", None).is_some());
        assert!(validate_lan_url("http://100.128.0.1/x", None).is_none());
        assert!(validate_lan_url("http://[fd00::1]:8080/x", None).is_some());
        assert!(validate_lan_url("http://[fe80::1]:8080/x", None).is_some());
        // Rejected targets: loopback, unspecified, multicast, metadata, public, wrong scheme, userinfo, control chars.
        for bad in [
            "http://127.0.0.1:8080/x",
            "http://[::1]:8080/x",
            "http://[::ffff:127.0.0.1]:8080/x",
            "http://0.0.0.0/x",
            "http://[::]/x",
            "http://239.255.255.250:1900/x",
            "http://[ff02::1]/x",
            "http://169.254.169.254/latest/meta-data/",
            "http://[::ffff:169.254.169.254]/latest/meta-data/",
            "http://8.8.8.8/x",
            "http://localhost/x",
            "https://192.168.1.5/x",
            "file:///etc/passwd",
            "http://user:pass@192.168.1.5/x",
            "http://192.168.1.5/x\r\nEvil: 1",
        ] {
            assert_eq!(validate_lan_url(bad, None), None, "should reject {bad}");
        }
        assert_eq!(
            validate_lan_url("http://127.0.0.1/x", Some("127.0.0.1".parse().unwrap())),
            None
        );
    }

    #[test]
    fn secret_and_xml_escape() {
        let a = secret();
        let b = secret();
        assert_eq!(a.len(), 32);
        assert!(a.chars().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(a, b);
        assert_eq!(
            xml_escape("a\x00b\x08c\x0Bd\x0Ce\x1Ff\t\n\r<>&\""),
            "abcdef\t\n\r&lt;&gt;&amp;&quot;"
        );
    }

    #[test]
    fn get_text_does_not_follow_redirects() {
        let target = TcpListener::bind("127.0.0.1:0").unwrap();
        let target_addr = target.local_addr().unwrap();
        target.set_nonblocking(true).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let t = std::thread::spawn(move || {
            if let Ok((mut s, _)) = listener.accept() {
                let mut buf = [0u8; 512];
                let _ = s.read(&mut buf);
                let _ = write!(
                    s,
                    "HTTP/1.1 302 Found\r\nLocation: http://{target_addr}/secret\r\nContent-Length: 0\r\n\r\n"
                );
            }
        });
        let res = get_text(&format!("http://{addr}/desc.xml"));
        assert!(res.is_err(), "redirect should fail, got {res:?}");
        assert!(target.accept().is_err(), "redirect target must not be contacted");
        let _ = t.join();
    }
}
