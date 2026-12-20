//! What finding devices and talking to them needs of the network: UPnP's
//! search (SSDP), small pages, links, and this computer's own address.

use std::io::Read;
use std::net::UdpSocket;
use std::time::{Duration, Instant};

pub const AGENT: &str = concat!(
    "SuperMediaPlayer/",
    env!("CARGO_PKG_VERSION"),
    " UPnP/1.0 DLNADOC/1.50"
);

/// Ask for UPnP devices of type `st` on the network (or only the computer
/// `only`) and report each one's description link, once, as it answers.
pub fn ssdp(
    st: &str,
    wait: Duration,
    only: Option<std::net::Ipv4Addr>,
    mut found: impl FnMut(String),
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
        only.unwrap_or(std::net::Ipv4Addr::new(239, 255, 255, 250))
            .into(),
        1900,
    );
    // UDP can drop a packet: ask twice.
    for _ in 0..2 {
        let _ = sock.send_to(msg.as_bytes(), to);
    }
    let mut seen: Vec<String> = Vec::new();
    let end = Instant::now() + wait;
    let mut buf = [0u8; 4096];
    while Instant::now() < end {
        if let Ok((n, _)) = sock.recv_from(&mut buf) {
            let text = String::from_utf8_lossy(&buf[..n]);
            // Some devices answer every search, whatever it asks for.
            let right = header(&text, "st").is_none_or(|t| {
                let no_version =
                    |s: &str| s.trim_end_matches(|c: char| c.is_ascii_digit()).to_owned();
                no_version(&t) == no_version(st)
            });
            if let Some(loc) = header(&text, "location").filter(|l| right && !seen.contains(l)) {
                seen.push(loc.clone());
                found(loc);
            }
        }
    }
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
        .timeout_global(Some(Duration::from_secs(8)))
        .build()
        .call()
        .map_err(|e| e.to_string())?;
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
    let host = rest.split('/').next().unwrap_or(rest);
    if let Some(abs) = href.strip_prefix('/') {
        return format!("{scheme}://{host}/{abs}");
    }
    let dir = base.rsplit_once('/').map_or(base, |x| x.0);
    format!("{dir}/{href}")
}

pub fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// 128 random bits as hex, from the system's random source.
pub fn secret() -> String {
    let mut b = [0u8; 16];
    let ok = std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut b))
        .is_ok();
    if !ok {
        // No /dev/urandom (Windows): the std hasher's random keys.
        use std::hash::{BuildHasher, Hasher};
        for chunk in b.chunks_mut(8) {
            let mut h = std::collections::hash_map::RandomState::new().build_hasher();
            h.write_u128(
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_nanos(),
            );
            chunk.copy_from_slice(&h.finish().to_le_bytes());
        }
    }
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// This computer's address on the local network (no packet is sent: a UDP
/// "connect" only picks the route).
pub fn lan_ip() -> Option<std::net::IpAddr> {
    let s = UdpSocket::bind("0.0.0.0:0").ok()?;
    s.connect("192.0.2.1:80").ok()?;
    Some(s.local_addr().ok()?.ip()).filter(|ip| !ip.is_loopback() && !ip.is_unspecified())
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!(join_url("http://h/x.xml", "http://o/c"), "http://o/c");
    }
}
