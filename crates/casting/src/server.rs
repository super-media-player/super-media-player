//! The web server the TV fetches the media from. Like the phone remote's,
//! every address holds a random secret, so nothing else on the network can
//! list or read anything; and it only serves what is being cast. It runs
//! only while casting.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use super::convert::{Encoder, Job};

/// Port tried first, so one firewall rule is enough (then any free one).
const PORT: u16 = 47_811;
const MAX_CLIENTS: usize = 32;
/// Encoders at once for one file: TVs often open a link twice.
const MAX_ENCODERS: usize = 3;
/// Maximum HTTP request header bytes before a blank line.
const MAX_HEADER_BYTES: usize = 16 * 1024;
/// Total time allowed for a client to send request headers.
const HEADER_READ_DEADLINE: Duration = Duration::from_secs(10);
/// So unresponsive peers cannot hold slots forever. Only for headers: a
/// paused TV takes nothing more of the film for as long as it is paused.
const HEADER_WRITE_STALL: Duration = Duration::from_secs(5);
/// How long the source of a film may give nothing.
const BODY_READ_STALL: Duration = Duration::from_secs(30);

/// Text made when first asked for (subtitles read out of a film).
pub type Lazy = Arc<OnceLock<Vec<u8>>>;

#[derive(Clone)]
pub enum Content {
    File(PathBuf),
    /// The same for one that has no path here (Android hands over open files).
    Open(Arc<std::fs::File>),
    /// Passed on from another server, which wants these headers.
    Remote(String, Vec<(String, String)>),
    /// Converted while it is sent.
    Live(Arc<Job>),
    /// Filled in by another thread.
    Text(Lazy),
}

#[derive(Clone)]
pub struct Item {
    pub content: Content,
    pub mime: String,
    pub dlna: String,
    /// The subtitles, for Samsung TVs, which ask for them in a header.
    pub srt: Option<String>,
    cancel: Arc<AtomicBool>,
    encoders: Arc<AtomicUsize>,
}

impl Item {
    pub fn new(content: Content, mime: &str) -> Self {
        Self {
            content,
            mime: mime.to_owned(),
            dlna: String::new(),
            srt: None,
            cancel: Arc::default(),
            encoders: Arc::default(),
        }
    }
}

struct Shared {
    token: String,
    items: Mutex<HashMap<String, Item>>,
    stop: Arc<AtomicBool>,
    /// Requests of others for something we serve.
    hits: AtomicU64,
    clients: AtomicUsize,
}

struct SlotGuard<'a>(&'a AtomicUsize);

impl Drop for SlotGuard<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

struct ClientGuard(Arc<Shared>);

impl Drop for ClientGuard {
    fn drop(&mut self) {
        self.0.clients.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Constant-time byte slice equality for bearer token comparison.
fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    std::hint::black_box(diff) == 0
}

pub struct Server {
    shared: Arc<Shared>,
    pub port: u16,
    ip: IpAddr,
    listener: Option<std::thread::JoinHandle<()>>,
}

impl Drop for Server {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Release);
        self.clear();
        // Moments: then the port is free for the next device.
        if let Some(t) = self.listener.take() {
            let _ = t.join();
        }
    }
}

impl Server {
    /// Serve to `device` (which picks the network address it can reach).
    pub fn start(device: SocketAddr) -> Result<Self, String> {
        let bind_addr = if device.is_ipv6() {
            "[::]:0"
        } else {
            "0.0.0.0:0"
        };
        let ip = UdpSocket::bind(bind_addr)
            .and_then(|s| {
                s.connect(device)?;
                s.local_addr()
            })
            .map_err(|e| format!("this computer has no way to the device ({e})"))?
            .ip();
        // Only on the network the device is on.
        let listener = TcpListener::bind((ip, PORT))
            .or_else(|_| TcpListener::bind((ip, 0)))
            .map_err(|e| format!("couldn't open a port ({e})"))?;
        let port = listener.local_addr().map_err(|e| e.to_string())?.port();
        // So it notices `stop` by itself: when the network has changed, nothing
        // can connect to this address any more to wake it.
        listener.set_nonblocking(true).map_err(|e| e.to_string())?;
        let shared = Arc::new(Shared {
            token: crate::net::secret(),
            items: Mutex::default(),
            stop: Arc::new(AtomicBool::new(false)),
            hits: AtomicU64::new(0),
            clients: AtomicUsize::new(0),
        });
        let sh = shared.clone();
        let thread = std::thread::Builder::new()
            .name("cast-server".into())
            .spawn(move || {
                while !sh.stop.load(Ordering::Acquire) {
                    let Ok((stream, _)) = listener.accept() else {
                        std::thread::sleep(Duration::from_millis(50));
                        continue;
                    };
                    if sh.clients.fetch_add(1, Ordering::AcqRel) >= MAX_CLIENTS {
                        sh.clients.fetch_sub(1, Ordering::AcqRel);
                        continue;
                    }
                    let guard = ClientGuard(sh.clone());
                    let _ = std::thread::Builder::new().spawn(move || {
                        let _guard = guard;
                        if let Err(e) = serve(stream, &_guard.0) {
                            log::debug!("cast server: {e}");
                        }
                    });
                }
            })
            .map_err(|e| e.to_string())?;
        log::info!("cast server on port {port}");
        Ok(Self {
            shared,
            port,
            ip,
            listener: Some(thread),
        })
    }

    /// Serve `item` as `name`; returns its link.
    pub fn add(&self, name: &str, item: Item) -> String {
        if let Ok(mut m) = self.shared.items.lock() {
            m.insert(name.to_owned(), item);
        }
        format!(
            "http://{}/{}/{name}",
            SocketAddr::new(self.ip, self.port),
            self.shared.token
        )
    }

    /// Stop serving everything; transfers under way end.
    pub fn clear(&self) {
        self.clear_but("");
    }

    /// The same for all but the one with this name.
    pub fn clear_but(&self, name: &str) {
        if let Ok(mut m) = self.shared.items.lock() {
            m.retain(|n, i| {
                let stays = n == name;
                if !stays {
                    i.cancel.store(true, Ordering::Relaxed);
                }
                stays
            });
        }
    }

    pub fn hits(&self) -> u64 {
        self.shared.hits.load(Ordering::Relaxed)
    }
}

struct Request {
    method: String,
    target: String,
    range: Option<String>,
    wants_captions: bool,
    /// HTTP/1.1: knows chunks.
    chunks: bool,
}

struct DeadlineReader<'a> {
    stream: &'a TcpStream,
    deadline: Instant,
}

impl Read for DeadlineReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let rem = self
            .deadline
            .checked_duration_since(Instant::now())
            .filter(|d| !d.is_zero())
            .ok_or_else(|| std::io::Error::from(ErrorKind::TimedOut))?;
        self.stream.set_read_timeout(Some(rem))?;
        self.stream.read(buf)
    }
}

fn read_request(stream: &TcpStream) -> std::io::Result<Request> {
    read_request_with_deadline(stream, Instant::now() + HEADER_READ_DEADLINE)
}

fn read_request_with_deadline(stream: &TcpStream, deadline: Instant) -> std::io::Result<Request> {
    let dr = DeadlineReader { stream, deadline };
    let mut reader = BufReader::new(dr.take((MAX_HEADER_BYTES + 1) as u64));
    let mut total = 0usize;
    let mut line = String::new();
    let n = reader.read_line(&mut line)?;
    total += n;
    if total > MAX_HEADER_BYTES {
        return Err(std::io::Error::new(
            ErrorKind::InvalidData,
            "request headers too large",
        ));
    }
    if n == 0 || !line.ends_with('\n') {
        return Err(ErrorKind::UnexpectedEof.into());
    }
    let mut parts = line.split_whitespace();
    let mut r = Request {
        method: parts.next().unwrap_or("").to_owned(),
        target: parts.next().unwrap_or("").to_owned(),
        range: None,
        wants_captions: false,
        chunks: parts.next() == Some("HTTP/1.1"),
    };
    loop {
        line.clear();
        let n = reader.read_line(&mut line)?;
        total += n;
        if total > MAX_HEADER_BYTES {
            return Err(std::io::Error::new(
                ErrorKind::InvalidData,
                "request headers too large",
            ));
        }
        if n == 0 {
            return Err(ErrorKind::UnexpectedEof.into());
        }
        if line == "\r\n" || line == "\n" {
            return Ok(r);
        }
        let Some((k, v)) = line.split_once(':') else {
            continue;
        };
        match k.trim().to_ascii_lowercase().as_str() {
            "range" => r.range = Some(v.trim().to_owned()),
            "getcaptioninfo.sec" => r.wants_captions = true,
            _ => {}
        }
    }
}

/// The bytes asked for by a Range header: first and last. `Err`: none that
/// exist. Several ranges at once count as no range.
fn parse_range(h: &str, size: u64) -> Result<Option<(u64, u64)>, ()> {
    let Some(spec) = h.strip_prefix("bytes=") else {
        return Ok(None);
    };
    let Some((a, b)) = spec.trim().split_once('-').filter(|_| !spec.contains(',')) else {
        return Ok(None);
    };
    let (a, b) = (a.trim(), b.trim());
    if a.is_empty() {
        // The last n bytes.
        let n: u64 = b.parse().map_err(|_| ())?;
        return if n == 0 || size == 0 {
            Err(())
        } else {
            Ok(Some((size.saturating_sub(n), size - 1)))
        };
    }
    let first: u64 = a.parse().map_err(|_| ())?;
    let last = if b.is_empty() {
        u64::MAX
    } else {
        b.parse().map_err(|_| ())?
    };
    if first >= size || last < first {
        return Err(());
    }
    Ok(Some((first, last.min(size - 1))))
}

fn serve(stream: TcpStream, sh: &Shared) -> std::io::Result<()> {
    stream.set_nonblocking(false)?;
    // Short write timeout so a transfer notices cancellation or shutdown promptly.
    stream.set_write_timeout(Some(Duration::from_millis(500)))?;
    let req = read_request(&stream)?;
    let path = req.target.split('?').next().unwrap_or("");
    let name = path
        .strip_prefix('/')
        .and_then(|p| p.split_once('/'))
        .filter(|(tok, _)| ct_eq(tok.as_bytes(), sh.token.as_bytes()))
        .map(|(_, rest)| rest);
    let item = name.and_then(|n| sh.items.lock().ok()?.get(n).cloned());
    let mut out = Out {
        stream,
        cancel: Arc::default(),
        stop: sh.stop.clone(),
        chunked: false,
    };
    let Some(item) = item else {
        return out.head("404 Not Found", "text/plain", Some(0), "");
    };
    log::debug!(
        "cast server: {} {} {:?}",
        req.method,
        name.unwrap_or(""),
        req.range
    );
    // (FFmpeg, converting here, reads from us too.)
    let ours = out.stream.peer_addr()?.ip() == out.stream.local_addr()?.ip();
    if !ours {
        sh.hits.fetch_add(1, Ordering::Relaxed);
    }
    out.cancel = item.cancel.clone();
    let head_only = req.method == "HEAD";
    if req.method == "OPTIONS" {
        return out.head("200 OK", &item.mime, Some(0), "");
    }
    if req.method != "GET" && !head_only {
        return out.head("405 Method Not Allowed", "text/plain", Some(0), "");
    }
    let mut extra = String::from("transferMode.dlna.org: Streaming\r\n");
    if !item.dlna.is_empty() {
        extra += &format!("contentFeatures.dlna.org: {}\r\n", item.dlna);
    }
    if let Some(srt) = item.srt.as_ref().filter(|_| req.wants_captions) {
        extra += &format!("CaptionInfo.sec: {srt}\r\n");
    }
    match &item.content {
        Content::File(path) => {
            let f = match std::fs::File::open(path) {
                Ok(f) => f,
                Err(e) => {
                    log::warn!("cast: {}: {e}", path.display());
                    return out.head("404 Not Found", "text/plain", Some(0), "");
                }
            };
            send_file(&mut out, &f, &item, &req, head_only, extra)
        }
        Content::Open(f) => send_file(&mut out, f, &item, &req, head_only, extra),
        Content::Text(lazy) => {
            // Still being read out of the file: give it a while.
            for _ in 0..600 {
                if lazy.get().is_some()
                    || item.cancel.load(Ordering::Relaxed)
                    || sh.stop.load(Ordering::Relaxed)
                {
                    break;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            let data = lazy.get().map(Vec::as_slice).unwrap_or_default();
            out.head("200 OK", &item.mime, Some(data.len() as u64), &extra)?;
            if !head_only {
                out.copy(&mut &data[..])?;
            }
            Ok(())
        }
        Content::Remote(url, headers) => {
            relay(&mut out, (url, headers), &item, &req, head_only, &extra)
        }
        Content::Live(job) => {
            // It has no bytes to jump to: only its start.
            let later = req
                .range
                .as_deref()
                .and_then(|r| r.strip_prefix("bytes="))
                .is_some_and(|r| !r.starts_with("0-"));
            if later {
                return out.head("416 Range Not Satisfiable", "text/plain", Some(0), &extra);
            }
            if head_only {
                return out.head("200 OK", &item.mime, None, &extra);
            }
            if item.encoders.fetch_add(1, Ordering::AcqRel) >= MAX_ENCODERS {
                item.encoders.fetch_sub(1, Ordering::AcqRel);
                return out.head("503 Service Unavailable", "text/plain", Some(0), "");
            }
            let _enc_guard = SlotGuard(&item.encoders);
            live(&mut out, job, &item, req.chunks, &extra)
        }
    }
}

/// Reads a file from a place of its own: others may read the same open one.
struct Part<'a> {
    file: &'a std::fs::File,
    at: u64,
}

impl Read for Part<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        #[cfg(unix)]
        let n = std::os::unix::fs::FileExt::read_at(self.file, buf, self.at)?;
        #[cfg(windows)]
        let n = std::os::windows::fs::FileExt::seek_read(self.file, buf, self.at)?;
        self.at += n as u64;
        Ok(n)
    }
}

/// The file, or the part of it that was asked for.
fn send_file(
    out: &mut Out,
    file: &std::fs::File,
    item: &Item,
    req: &Request,
    head_only: bool,
    mut extra: String,
) -> std::io::Result<()> {
    let size = file.metadata()?.len();
    extra += "Accept-Ranges: bytes\r\n";
    let (status, first, len) = match req.range.as_deref().map(|r| parse_range(r, size)) {
        Some(Ok(Some((a, b)))) => {
            extra += &format!("Content-Range: bytes {a}-{b}/{size}\r\n");
            ("206 Partial Content", a, b - a + 1)
        }
        Some(Err(())) => {
            extra += &format!("Content-Range: bytes */{size}\r\n");
            return out.head("416 Range Not Satisfiable", "text/plain", Some(0), &extra);
        }
        _ => ("200 OK", 0, size),
    };
    out.head(status, &item.mime, Some(len), &extra)?;
    if !head_only {
        out.copy(&mut Part { file, at: first }.take(len))?;
    }
    Ok(())
}

fn live(out: &mut Out, job: &Job, item: &Item, chunks: bool, extra: &str) -> std::io::Result<()> {
    let mut enc = match Encoder::start_cancellable(job, item.cancel.clone()) {
        Ok(e) => e,
        Err(e) => {
            log::warn!("cast: couldn't convert: {e}");
            return out.head("500 Internal Server Error", "text/plain", Some(0), "");
        }
    };
    // In chunks its end is certain; otherwise it ends with the connection.
    if !chunks {
        out.head("200 OK", &item.mime, None, extra)?;
        return out.copy(&mut enc);
    }
    out.head(
        "200 OK",
        &item.mime,
        None,
        &format!("{extra}Transfer-Encoding: chunked\r\n"),
    )?;
    out.chunked = true;
    out.copy(&mut enc)?;
    out.chunked = false;
    // Only reached when all of it was sent.
    out.write(b"0\r\n\r\n")
}

/// Pass another server's file on (radio, podcasts, a NAS), with the parts
/// asked for.
fn relay(
    out: &mut Out,
    (url, headers): (&str, &[(String, String)]),
    item: &Item,
    req: &Request,
    head_only: bool,
    extra: &str,
) -> std::io::Result<()> {
    let send = |use_head: bool| {
        let mut call = if use_head {
            ureq::head(url)
        } else {
            ureq::get(url)
        }
        .header(
            "User-Agent",
            concat!("SuperMediaPlayer/", env!("CARGO_PKG_VERSION")),
        )
        .header("Accept-Encoding", "identity");
        for (name, value) in headers {
            call = call.header(name, value);
        }
        if let Some(r) = &req.range {
            call = call.header("Range", r);
        }
        call.config()
            .http_status_as_error(false)
            .timeout_connect(Some(Duration::from_secs(10)))
            .timeout_recv_response(Some(Duration::from_secs(20)))
            .timeout_per_read(Some(Duration::from_secs(30)))
            .build()
            .call()
    };
    // Many servers refuse HEAD, each in its own way, and answer GET.
    let answer = match send(head_only) {
        Ok(r) if r.status().is_success() => Ok(r),
        _ if head_only => send(false),
        other => other,
    };
    let mut resp = match answer {
        Ok(r) => r,
        Err(e) => {
            log::warn!("cast: {url}: {e}");
            return out.head("502 Bad Gateway", "text/plain", Some(0), "");
        }
    };
    let code = resp.status().as_u16();
    let header = |r: &ureq::http::Response<ureq::Body>, n: &str| {
        r.headers()
            .get(n)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned)
    };
    if code == 416 {
        let mut extra = extra.to_owned();
        if let Some(r) = header(&resp, "content-range") {
            extra += &format!("Content-Range: {r}\r\n");
        }
        return out.head("416 Range Not Satisfiable", "text/plain", Some(0), &extra);
    }
    if !resp.status().is_success() {
        log::warn!("cast: {url}: {code}");
        return out.head("502 Bad Gateway", "text/plain", Some(0), "");
    }
    // A header with a line break can't get here: the HTTP library refuses it.
    let len = header(&resp, "content-length").and_then(|l| l.parse().ok());
    let mut extra = extra.to_owned();
    if let Some(r) = header(&resp, "content-range").filter(|_| code == 206) {
        extra += &format!("Content-Range: {r}\r\n");
    }
    if code == 206 || header(&resp, "accept-ranges").is_some_and(|a| a == "bytes") {
        extra += "Accept-Ranges: bytes\r\n";
    }
    out.head(
        if code == 206 {
            "206 Partial Content"
        } else {
            "200 OK"
        },
        &item.mime,
        len,
        &extra,
    )?;
    if head_only {
        return Ok(());
    }
    out.copy(&mut resp.body_mut().as_reader())
}

struct Out {
    stream: TcpStream,
    cancel: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    chunked: bool,
}

impl Out {
    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed) || self.stop.load(Ordering::Relaxed)
    }

    fn head(
        &mut self,
        status: &str,
        mime: &str,
        len: Option<u64>,
        extra: &str,
    ) -> std::io::Result<()> {
        let len = len
            .map(|l| format!("Content-Length: {l}\r\n"))
            .unwrap_or_default();
        // Chromecasts play cross-origin: they need the CORS headers.
        let h = format!(
            "HTTP/1.1 {status}\r\nContent-Type: {mime}\r\n{len}{extra}Access-Control-Allow-Origin: *\r\n\
             Access-Control-Allow-Headers: *\r\nAccess-Control-Expose-Headers: *\r\n\
             Cache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n"
        );
        self.write_with_limit(h.as_bytes(), HEADER_WRITE_STALL)
    }

    /// Write all of `data`, however long the TV is paused, unless it is
    /// called off.
    fn write(&mut self, data: &[u8]) -> std::io::Result<()> {
        self.write_with_limit(data, Duration::MAX)
    }

    /// The same, but the TV must take some of it every `stall_limit`.
    fn write_with_limit(&mut self, mut data: &[u8], stall_limit: Duration) -> std::io::Result<()> {
        let mut last_progress = Instant::now();
        while !data.is_empty() {
            if self.cancelled() {
                return Err(ErrorKind::Interrupted.into());
            }
            match self.stream.write(data) {
                Ok(0) => return Err(ErrorKind::WriteZero.into()),
                Ok(n) => {
                    data = &data[n..];
                    last_progress = Instant::now();
                }
                Err(e) if waiting(&e) => {
                    if last_progress.elapsed() >= stall_limit {
                        return Err(ErrorKind::TimedOut.into());
                    }
                }
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    fn copy(&mut self, from: &mut impl Read) -> std::io::Result<()> {
        let mut buf = vec![0u8; 64 * 1024];
        let mut last_read = Instant::now();
        loop {
            if self.cancelled() {
                return Err(ErrorKind::Interrupted.into());
            }
            match from.read(&mut buf) {
                Ok(0) => return Ok(()),
                Ok(n) if self.chunked => {
                    self.write(format!("{n:x}\r\n").as_bytes())?;
                    self.write(&buf[..n])?;
                    self.write(b"\r\n")?;
                    last_read = Instant::now();
                }
                Ok(n) => {
                    self.write(&buf[..n])?;
                    last_read = Instant::now();
                }
                Err(e) if waiting(&e) => {
                    if last_read.elapsed() >= BODY_READ_STALL {
                        return Err(ErrorKind::TimedOut.into());
                    }
                }
                Err(e) => return Err(e),
            }
        }
    }
}

fn waiting(e: &std::io::Error) -> bool {
    matches!(
        e.kind(),
        ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges() {
        assert_eq!(parse_range("bytes=0-", 100), Ok(Some((0, 99))));
        assert_eq!(parse_range("bytes=10-19", 100), Ok(Some((10, 19))));
        assert_eq!(parse_range("bytes=90-500", 100), Ok(Some((90, 99))));
        assert_eq!(parse_range("bytes=-5", 100), Ok(Some((95, 99))));
        assert_eq!(parse_range("bytes=-500", 100), Ok(Some((0, 99))));
        assert_eq!(parse_range("bytes=100-", 100), Err(()));
        assert_eq!(parse_range("bytes=20-10", 100), Err(()));
        assert_eq!(parse_range("bytes=x-", 100), Err(()));
        assert_eq!(parse_range("bytes=0-1,5-6", 100), Ok(None));
        assert_eq!(parse_range("items=1", 100), Ok(None));
        assert_eq!(parse_range("bytes=0-", 0), Err(()));
    }

    fn get(url: &str, head: &str) -> (String, Vec<u8>) {
        let rest = url.strip_prefix("http://").unwrap();
        let (host, path) = rest.split_once('/').unwrap();
        let mut s = TcpStream::connect(host).unwrap();
        write!(s, "GET /{path} HTTP/1.1\r\nHost: x\r\n{head}\r\n").unwrap();
        let mut all = Vec::new();
        s.read_to_end(&mut all).unwrap();
        let cut = all.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
        (
            String::from_utf8_lossy(&all[..cut]).into_owned(),
            all[cut + 4..].to_vec(),
        )
    }

    #[test]
    fn serves_only_what_is_cast() {
        let dir = std::env::temp_dir().join(format!("smp-cast-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a.bin");
        std::fs::write(&file, (0..=255u8).collect::<Vec<_>>()).unwrap();
        let server = Server::start("127.0.0.1:9".parse().unwrap()).unwrap();
        let mut item = Item::new(Content::File(file), "video/mp4");
        item.dlna = "DLNA.ORG_OP=01".into();
        let url = server.add("1/a.mp4", item);
        let (h, b) = get(&url, "");
        assert!(h.starts_with("HTTP/1.1 200"), "{h}");
        assert!(
            h.contains("contentFeatures.dlna.org: DLNA.ORG_OP=01")
                && h.contains("Content-Type: video/mp4")
        );
        assert_eq!(b.len(), 256);
        let (h, b) = get(&url, "Range: bytes=250-\r\n");
        assert!(
            h.starts_with("HTTP/1.1 206") && h.contains("Content-Range: bytes 250-255/256"),
            "{h}"
        );
        assert_eq!(b, [250, 251, 252, 253, 254, 255]);
        assert!(
            get(&url, "Range: bytes=256-\r\n")
                .0
                .starts_with("HTTP/1.1 416")
        );
        // Passed on from another server (here: ours), parts included.
        let relay = server.add(
            "2/b.mp4",
            Item::new(Content::Remote(url.clone(), Vec::new()), "audio/mpeg"),
        );
        let (h, b) = get(&relay, "Range: bytes=1-3\r\n");
        assert!(
            h.starts_with("HTTP/1.1 206") && h.contains("Content-Type: audio/mpeg"),
            "{h}"
        );
        assert_eq!(b, [1, 2, 3]);
        // Filled in late.
        let lazy = Lazy::default();
        let text = server.add(
            "1/s.vtt",
            Item::new(Content::Text(lazy.clone()), "text/vtt"),
        );
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            let _ = lazy.set(b"WEBVTT".to_vec());
        });
        let (h, b) = get(&text, "");
        assert!(h.contains("Access-Control-Allow-Origin: *"));
        assert_eq!(b, b"WEBVTT");
        // Nothing without the secret, outside the list, or after it ends.
        let host = url.split('/').nth(2).unwrap().to_owned();
        for bad in [
            format!("http://{host}/1/a.mp4"),
            format!("http://{host}/"),
            url.replace("a.mp4", "../../etc/passwd"),
        ] {
            assert!(get(&bad, "").0.starts_with("HTTP/1.1 404"), "{bad}");
        }
        server.clear();
        assert!(get(&url, "").0.starts_with("HTTP/1.1 404"));
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Takes 35 seconds: cargo test -p casting -- --ignored paused_tv
    #[test]
    #[ignore]
    fn a_paused_tv_gets_the_rest() {
        let file = std::env::temp_dir().join(format!("smp-pause-{}", std::process::id()));
        // More than the network's buffers hold.
        let size = 64 << 20;
        std::fs::write(&file, vec![7u8; size]).unwrap();
        let server = Server::start("127.0.0.1:9".parse().unwrap()).unwrap();
        let url = server.add("1/a", Item::new(Content::File(file.clone()), "video/mp4"));
        let (host, path) = url
            .strip_prefix("http://")
            .unwrap()
            .split_once('/')
            .unwrap();
        let mut s = TcpStream::connect(host).unwrap();
        write!(s, "GET /{path} HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
        std::thread::sleep(Duration::from_secs(35));
        let mut all = Vec::new();
        s.read_to_end(&mut all).unwrap();
        assert!(all.len() > size, "{}", all.len());
        // And a paused one doesn't hold up the end.
        let mut s = TcpStream::connect(host).unwrap();
        write!(s, "GET /{path} HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
        std::thread::sleep(Duration::from_millis(300));
        let t = Instant::now();
        drop(server);
        assert!(t.elapsed() < Duration::from_secs(1));
        let _ = std::fs::remove_file(file);
    }

    #[test]
    fn ct_eq_and_request_limits() {
        assert!(ct_eq(b"abcdef", b"abcdef"));
        assert!(!ct_eq(b"abcdef", b"abcdeg"));
        assert!(!ct_eq(b"abcdef", b"abcde"));
        assert!(ct_eq(b"", b""));

        // Oversized request (> 16 KiB without blank line) must be rejected.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let t = std::thread::spawn(move || {
            let mut c = TcpStream::connect(addr).unwrap();
            let _ = write!(c, "GET / HTTP/1.1\r\n");
            let big = format!("X-Pad: {}\r\n", "a".repeat(20 * 1024));
            let _ = c.write_all(big.as_bytes());
        });
        let (s, _) = listener.accept().unwrap();
        let err = read_request_with_deadline(&s, Instant::now() + Duration::from_secs(2))
            .err()
            .expect("oversized header must fail");
        assert_eq!(err.kind(), ErrorKind::InvalidData);
        let _ = t.join();

        // Slowloris (never completes header) must fail at total deadline.
        let t = std::thread::spawn(move || {
            let mut c = TcpStream::connect(addr).unwrap();
            let _ = write!(c, "GET / HTTP/1.1\r\nHost: x\r\n");
            std::thread::sleep(Duration::from_millis(400));
        });
        let (s, _) = listener.accept().unwrap();
        let start = Instant::now();
        let err = read_request_with_deadline(&s, start + Duration::from_millis(120))
            .err()
            .expect("slowloris must time out");
        assert!(waiting(&err), "unexpected error kind: {err:?}");
        assert!(start.elapsed() < Duration::from_millis(350));
        let _ = t.join();
    }

    #[test]
    fn relay_head_fallback_and_416() {
        let upstream = TcpListener::bind("127.0.0.1:0").unwrap();
        let up_addr = upstream.local_addr().unwrap();
        let t = std::thread::spawn(move || {
            // Refused in several ways, then the 416.
            let mut refusals = [
                "405 Method Not Allowed",
                "403 Forbidden",
                "501 Not Implemented",
            ]
            .into_iter()
            .cycle();
            for _ in 0..7 {
                let Ok((mut s, _)) = upstream.accept() else {
                    break;
                };
                let req = read_request(&s).unwrap();
                if req.method == "HEAD" {
                    let _ = write!(
                        s,
                        "HTTP/1.1 {}\r\nContent-Length: 0\r\n\r\n",
                        refusals.next().unwrap()
                    );
                } else if req.range.as_deref() == Some("bytes=999-") {
                    let _ = write!(
                        s,
                        "HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */10\r\nContent-Length: 0\r\n\r\n"
                    );
                } else {
                    let _ = write!(
                        s,
                        "HTTP/1.1 200 OK\r\nContent-Length: 10\r\nAccept-Ranges: bytes\r\n\r\n0123456789"
                    );
                }
            }
        });
        let server = Server::start("127.0.0.1:9".parse().unwrap()).unwrap();
        let url = server.add(
            "1/r.mp3",
            Item::new(
                Content::Remote(format!("http://{up_addr}/stream.mp3"), Vec::new()),
                "audio/mpeg",
            ),
        );
        // HEAD falls back to GET when refused and returns 200 with empty body.
        let rest = url.strip_prefix("http://").unwrap();
        let (host, path) = rest.split_once('/').unwrap();
        for _ in 0..3 {
            let mut s = TcpStream::connect(host).unwrap();
            write!(s, "HEAD /{path} HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
            let mut all = Vec::new();
            s.read_to_end(&mut all).unwrap();
            let cut = all.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
            let head_resp = String::from_utf8_lossy(&all[..cut]);
            assert!(head_resp.starts_with("HTTP/1.1 200"), "{head_resp}");
            assert!(all[cut + 4..].is_empty());
        }

        // Upstream 416 is propagated with Content-Range.
        let (h, _) = get(&url, "Range: bytes=999-\r\n");
        assert!(h.starts_with("HTTP/1.1 416"), "{h}");
        assert!(h.contains("Content-Range: bytes */10"), "{h}");
        drop(server);
        let _ = t.join();
    }
}
