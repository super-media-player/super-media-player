//! Watching together: play, pause and seeking stay in step between several
//! players, each playing its own copy of the same file.
//!
//! One player hosts: it listens on a TCP port and sends its state (file
//! name, position, paused) to everyone about once a second and whenever it
//! changes. The others join with the invite `address:port/code`; when they
//! pause or seek, the host does the same, and so everyone follows. Only the
//! file's name is sent, never the file or its path.
//!
//! The protocol is lines of text:
//!   guest → host   `HELLO <code> <name>`, then `CTRL pause|play|seek <secs>`
//!   host → guest   `WELCOME`, `STATE <0|1 paused> <secs> <file name>`,
//!                  `PEOPLE <name>|<name>…`

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender, SyncSender, channel, sync_channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const PORT: u16 = 47_800;
const MAX_GUESTS: usize = 32;
const MAX_CONNECTIONS: usize = MAX_GUESTS + 8;
const MAX_LINE_BYTES: usize = 4096;
const WRITE_TIMEOUT: Duration = Duration::from_secs(1);
const READ_POLL_TIMEOUT: Duration = Duration::from_secs(2);
const AUTH_WINDOW: Duration = Duration::from_secs(60);
const AUTH_FAIL_LIMIT: u32 = 10;

/// A change asked for by someone in the party.
#[derive(Clone, Debug, PartialEq)]
pub enum Control {
    Pause,
    Play,
    Seek(f64),
}

/// The host's state, as guests hear it.
#[derive(Clone, Debug, PartialEq)]
pub struct Shared {
    pub paused: bool,
    pub position: f64,
    pub file: String,
}

/// News for the UI thread.
#[derive(Debug, PartialEq)]
pub enum Event {
    /// (Host) a guest asks for this.
    Control(Control),
    /// (Guest) the host's state.
    State(Shared),
    People(Vec<String>),
    /// The connection ended (guest), with why.
    Closed(String),
}

struct Peer {
    id: u64,
    stream: TcpStream,
    name: String,
}

pub struct Party {
    pub hosting: bool,
    pub invite: String,
    pub events: Receiver<Event>,
    out: Arc<Mutex<Vec<Peer>>>,
    writer_tx: Option<SyncSender<String>>,
    stop: Arc<AtomicBool>,
}

impl Drop for Party {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        self.writer_tx.take();
        if let Ok(mut peers) = self.out.lock() {
            for p in peers.drain(..) {
                let _ = p.stream.shutdown(std::net::Shutdown::Both);
            }
        }
    }
}

struct ConnSlot(Arc<AtomicUsize>);

impl ConnSlot {
    fn acquire(counter: &Arc<AtomicUsize>) -> Option<Self> {
        let mut cur = counter.load(Ordering::Acquire);
        loop {
            if cur >= MAX_CONNECTIONS {
                return None;
            }
            match counter.compare_exchange_weak(cur, cur + 1, Ordering::AcqRel, Ordering::Acquire) {
                Ok(_) => return Some(Self(counter.clone())),
                Err(actual) => cur = actual,
            }
        }
    }
}

impl Drop for ConnSlot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

struct PeerGuard {
    id: u64,
    out: Arc<Mutex<Vec<Peer>>>,
    tx: Sender<Event>,
}

impl Drop for PeerGuard {
    fn drop(&mut self) {
        if let Ok(mut o) = self.out.lock() {
            o.retain(|p| p.id != self.id);
        }
        let _ = self.tx.send(Event::People(Vec::new()));
    }
}

#[derive(Default)]
struct AuthTracker {
    failures: HashMap<IpAddr, (u32, Instant)>,
}

impl AuthTracker {
    fn is_throttled(&mut self, ip: IpAddr) -> bool {
        self.failures
            .retain(|_, (_, at)| at.elapsed() < AUTH_WINDOW);
        self.failures
            .get(&ip)
            .is_some_and(|(count, _)| *count >= AUTH_FAIL_LIMIT)
    }

    fn record_failure(&mut self, ip: IpAddr) -> u32 {
        self.failures
            .retain(|_, (_, at)| at.elapsed() < AUTH_WINDOW);
        if self.failures.len() >= 64 && !self.failures.contains_key(&ip) {
            return AUTH_FAIL_LIMIT;
        }
        let entry = self.failures.entry(ip).or_insert((0, Instant::now()));
        entry.0 = entry.0.saturating_add(1);
        entry.1 = Instant::now();
        entry.0
    }
}

enum LineRead {
    Line(String),
    Eof,
    Timeout,
    Error,
}

fn read_line_limited<R: BufRead>(reader: &mut R, limit: usize) -> LineRead {
    let mut buf = Vec::new();
    loop {
        let avail = match reader.fill_buf() {
            Ok(b) => b,
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                return if buf.is_empty() {
                    LineRead::Timeout
                } else {
                    LineRead::Error
                };
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return LineRead::Error,
        };
        if avail.is_empty() {
            return if buf.is_empty() {
                LineRead::Eof
            } else {
                match String::from_utf8(buf) {
                    Ok(s) => LineRead::Line(s),
                    Err(_) => LineRead::Error,
                }
            };
        }
        if let Some(pos) = avail.iter().position(|&b| b == b'\n') {
            let take = pos + 1;
            if buf.len() + take > limit {
                return LineRead::Error;
            }
            buf.extend_from_slice(&avail[..take]);
            reader.consume(take);
            return match String::from_utf8(buf) {
                Ok(s) => LineRead::Line(s),
                Err(_) => LineRead::Error,
            };
        }
        if buf.len() + avail.len() > limit {
            return LineRead::Error;
        }
        let len = avail.len();
        buf.extend_from_slice(avail);
        reader.consume(len);
    }
}

fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Names travel inside lines and lists: keep them short and plain.
pub fn clean_name(name: &str) -> String {
    let n: String = name
        .chars()
        .filter(|c| !c.is_control() && *c != '|')
        .take(32)
        .collect();
    let n = n.trim().to_owned();
    if n.is_empty() { "Someone".into() } else { n }
}

fn code() -> String {
    let mut b = [0u8; 8];
    casting::tls::provider()
        .secure_random
        .fill(&mut b)
        .expect("system CSPRNG failed");
    b.iter().map(|x| format!("{x:02x}")).collect()
}

pub fn encode_state(s: &Shared) -> String {
    let file: String = s.file.chars().filter(|c| !c.is_control()).collect();
    let pos = if s.position.is_finite() && s.position >= 0.0 {
        s.position
    } else {
        0.0
    };
    format!("STATE {} {:.2} {file}\n", u8::from(s.paused), pos)
}

pub fn parse_line(line: &str) -> Option<Event> {
    let line = line.trim_end_matches(['\r', '\n']);
    let (kind, rest) = line.split_once(' ').unwrap_or((line, ""));
    match kind {
        "STATE" => {
            let mut p = rest.splitn(3, ' ');
            let paused = match p.next()? {
                "0" => false,
                "1" => true,
                _ => return None,
            };
            let position: f64 = p
                .next()?
                .parse()
                .ok()
                .filter(|x: &f64| x.is_finite() && *x >= 0.0)?;
            Some(Event::State(Shared {
                paused,
                position,
                file: p.next().unwrap_or("").to_owned(),
            }))
        }
        "PEOPLE" => Some(Event::People(
            rest.split('|')
                .filter(|s| !s.is_empty())
                .map(clean_name)
                .collect(),
        )),
        "CTRL" => {
            let mut p = rest.split(' ');
            Some(Event::Control(match p.next()? {
                "pause" => Control::Pause,
                "play" => Control::Play,
                "seek" => Control::Seek(
                    p.next()?
                        .parse()
                        .ok()
                        .filter(|x: &f64| x.is_finite() && *x >= 0.0)?,
                ),
                _ => return None,
            }))
        }
        _ => None,
    }
}

fn control_line(c: &Control) -> String {
    match c {
        Control::Pause => "CTRL pause\n".into(),
        Control::Play => "CTRL play\n".into(),
        Control::Seek(t) => format!("CTRL seek {t:.2}\n"),
    }
}

/// Parse an invite like `192.168.1.20:47800/code`, `[::1]:47800/code`,
/// `[::1]/code`, or `host/code` into `(host_and_port, code)`.
fn parse_invite(invite: &str) -> Result<(String, String), String> {
    let invite = invite.trim().trim_start_matches("smp://");
    let (addr, code) = invite
        .rsplit_once('/')
        .ok_or("the invite looks like 192.168.1.20:47800/ab12cd34")?;
    if code.is_empty() || code.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("invalid invite code".into());
    }
    let addr = addr.trim();
    if addr.is_empty() || addr.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("bad address".into());
    }
    let host_port = if let Some(rest) = addr.strip_prefix('[') {
        let Some((ip, after)) = rest.split_once(']') else {
            return Err("bad IPv6 address".into());
        };
        if after.is_empty() {
            format!("[{ip}]:{PORT}")
        } else if let Some(port_str) = after.strip_prefix(':') {
            let _: u16 = port_str.parse().map_err(|_| "bad port".to_owned())?;
            addr.to_owned()
        } else {
            return Err("bad IPv6 address".into());
        }
    } else if let Ok(ip) = addr.parse::<IpAddr>() {
        SocketAddr::new(ip, PORT).to_string()
    } else if let Some((h, port_str)) = addr.rsplit_once(':') {
        if h.contains(':') || h.is_empty() {
            return Err("bad address".into());
        }
        let _: u16 = port_str.parse().map_err(|_| "bad port".to_owned())?;
        addr.to_owned()
    } else {
        format!("{addr}:{PORT}")
    };
    Ok((host_port, code.to_owned()))
}

fn spawn_writer(
    out: Arc<Mutex<Vec<Peer>>>,
    notify_tx: Option<Sender<Event>>,
    stop: Arc<AtomicBool>,
) -> SyncSender<String> {
    let (tx, rx) = sync_channel::<String>(128);
    let _ = std::thread::Builder::new()
        .name("party-writer".into())
        .spawn(move || {
            while let Ok(line) = rx.recv() {
                if stop.load(Ordering::Acquire) {
                    break;
                }
                let snapshot: Vec<(u64, TcpStream)> = out
                    .lock()
                    .map(|peers| {
                        peers
                            .iter()
                            .filter_map(|p| p.stream.try_clone().ok().map(|s| (p.id, s)))
                            .collect()
                    })
                    .unwrap_or_default();
                let mut dead = Vec::new();
                for (id, mut s) in snapshot {
                    if s.write_all(line.as_bytes()).is_err() {
                        let _ = s.shutdown(std::net::Shutdown::Both);
                        dead.push(id);
                    }
                }
                if !dead.is_empty() {
                    if let Ok(mut peers) = out.lock() {
                        peers.retain(|p| !dead.contains(&p.id));
                    }
                    if let Some(ev) = &notify_tx {
                        let _ = ev.send(Event::People(Vec::new()));
                    }
                }
            }
        });
    tx
}

impl Party {
    /// Host a party. `name` is the host's own name in the list.
    pub fn host(name: &str) -> Result<Party, String> {
        let ip = crate::remote::lan_ip().ok_or("this computer is not on a network")?;
        let listener = TcpListener::bind(SocketAddr::new([0, 0, 0, 0].into(), PORT))
            .or_else(|_| TcpListener::bind("0.0.0.0:0"))
            .map_err(|e| format!("couldn't open a port: {e}"))?;
        let port = listener.local_addr().map_err(|e| e.to_string())?.port();
        listener.set_nonblocking(true).map_err(|e| e.to_string())?;
        let code = code();
        let (tx, events) = channel();
        let out: Arc<Mutex<Vec<Peer>>> = Arc::default();
        let stop = Arc::new(AtomicBool::new(false));
        let writer_tx = spawn_writer(out.clone(), Some(tx.clone()), stop.clone());
        let party = Party {
            hosting: true,
            invite: format!("{ip}:{port}/{code}"),
            events,
            out: out.clone(),
            writer_tx: Some(writer_tx),
            stop: stop.clone(),
        };
        let host_name = clean_name(name);
        let active_conns = Arc::new(AtomicUsize::new(0));
        let next_id = Arc::new(AtomicU64::new(1));
        let auth_tracker = Arc::new(Mutex::new(AuthTracker::default()));
        std::thread::spawn(move || {
            while !stop.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((s, peer_addr)) => {
                        let Some(slot) = ConnSlot::acquire(&active_conns) else {
                            continue;
                        };
                        let (tx, out, code, stop, host_name, next_id, auth_tracker) = (
                            tx.clone(),
                            out.clone(),
                            code.clone(),
                            stop.clone(),
                            host_name.clone(),
                            next_id.clone(),
                            auth_tracker.clone(),
                        );
                        let _ = std::thread::spawn(move || {
                            let _slot = slot;
                            guest_conn(
                                s,
                                peer_addr.ip(),
                                &code,
                                &host_name,
                                &out,
                                &tx,
                                &stop,
                                &next_id,
                                &auth_tracker,
                            )
                        });
                    }
                    Err(_) => std::thread::sleep(Duration::from_millis(100)),
                }
            }
        });
        Ok(party)
    }

    /// Join with an invite `address:port/code`.
    pub fn join(invite: &str, name: &str) -> Result<Party, String> {
        let invite_clean = invite.trim().trim_start_matches("smp://");
        let (addr, code) = parse_invite(invite)?;
        let sock: SocketAddr = std::net::ToSocketAddrs::to_socket_addrs(&addr)
            .map_err(|e| format!("{addr}: {e}"))?
            .next()
            .ok_or("bad address")?;
        let mut s = TcpStream::connect_timeout(&sock, Duration::from_secs(5))
            .map_err(|e| format!("couldn't reach the host: {e}"))?;
        s.set_read_timeout(Some(Duration::from_secs(5)))
            .map_err(|e| e.to_string())?;
        s.set_write_timeout(Some(WRITE_TIMEOUT))
            .map_err(|e| e.to_string())?;
        writeln!(s, "HELLO {} {}", code, clean_name(name)).map_err(|e| e.to_string())?;
        let mut reader = BufReader::new(s.try_clone().map_err(|e| e.to_string())?);
        let first = match read_line_limited(&mut reader, MAX_LINE_BYTES) {
            LineRead::Line(l) => l,
            _ => return Err("the host didn't answer".to_owned()),
        };
        if first.trim() != "WELCOME" {
            return Err("the host turned the invite down (wrong code?)".into());
        }
        s.set_read_timeout(Some(READ_POLL_TIMEOUT))
            .map_err(|e| e.to_string())?;
        let (tx, events) = channel();
        let stop = Arc::new(AtomicBool::new(false));
        let out = Arc::new(Mutex::new(vec![Peer {
            id: 1,
            stream: s,
            name: String::new(),
        }]));
        let writer_tx = spawn_writer(out.clone(), None, stop.clone());
        let stop2 = stop.clone();
        std::thread::spawn(move || {
            loop {
                if stop2.load(Ordering::Acquire) {
                    return;
                }
                match read_line_limited(&mut reader, MAX_LINE_BYTES) {
                    LineRead::Timeout => continue,
                    LineRead::Eof | LineRead::Error => {
                        if !stop2.load(Ordering::Acquire) {
                            let _ = tx.send(Event::Closed("The host ended the party".into()));
                        }
                        return;
                    }
                    LineRead::Line(line) => {
                        if let Some(e) = parse_line(&line) {
                            let _ = tx.send(e);
                        }
                    }
                }
            }
        });
        Ok(Party {
            hosting: false,
            invite: invite_clean.to_owned(),
            events,
            out,
            writer_tx: Some(writer_tx),
            stop,
        })
    }

    /// (Host) tell everyone the state.
    pub fn broadcast(&self, s: &Shared) {
        self.send_all(&encode_state(s));
    }

    /// (Guest) ask the host for a change.
    pub fn control(&self, c: &Control) {
        self.send_all(&control_line(c));
    }

    /// Names of the guests (host side).
    pub fn guests(&self) -> Vec<String> {
        self.out
            .lock()
            .map(|o| o.iter().map(|p| p.name.clone()).collect())
            .unwrap_or_default()
    }

    /// (Host) tell everyone who is watching.
    pub fn send_people(&self, names: &[String]) {
        let clean: Vec<String> = names.iter().map(|n| clean_name(n)).collect();
        self.send_all(&format!("PEOPLE {}\n", clean.join("|")));
    }

    fn send_all(&self, line: &str) {
        if let Some(tx) = &self.writer_tx {
            let _ = tx.try_send(line.to_owned());
        }
    }
}

/// One guest's connection, on the host.
#[allow(clippy::too_many_arguments)]
fn guest_conn(
    s: TcpStream,
    peer_ip: IpAddr,
    code: &str,
    _host: &str,
    out: &Arc<Mutex<Vec<Peer>>>,
    tx: &Sender<Event>,
    stop: &AtomicBool,
    next_id: &AtomicU64,
    auth_tracker: &Mutex<AuthTracker>,
) {
    let throttled = auth_tracker
        .lock()
        .map(|mut t| t.is_throttled(peer_ip))
        .unwrap_or(false);
    if throttled {
        std::thread::sleep(Duration::from_millis(500));
        return;
    }
    let _ = s.set_nonblocking(false);
    let _ = s.set_read_timeout(Some(Duration::from_secs(10)));
    let _ = s.set_write_timeout(Some(WRITE_TIMEOUT));
    let Ok(clone) = s.try_clone() else { return };
    let mut reader = BufReader::new(clone);
    let hello = match read_line_limited(&mut reader, MAX_LINE_BYTES) {
        LineRead::Line(l) => l,
        _ => return,
    };
    let mut parts = hello.trim_end_matches(['\r', '\n']).splitn(3, ' ');
    let ok = parts.next() == Some("HELLO")
        && parts
            .next()
            .is_some_and(|got| ct_eq(got.as_bytes(), code.as_bytes()));
    if !ok {
        let fails = auth_tracker
            .lock()
            .map(|mut t| t.record_failure(peer_ip))
            .unwrap_or(1);
        let delay_ms = u64::from(fails.min(10)) * 100;
        std::thread::sleep(Duration::from_millis(delay_ms));
        return;
    }
    let name = clean_name(parts.next().unwrap_or(""));
    let id = next_id.fetch_add(1, Ordering::Relaxed);
    let Ok(write_clone) = s.try_clone() else {
        return;
    };
    // Reserve the guest slot atomically under the mutex before sending WELCOME.
    let reserved = {
        let mut o = out.lock().unwrap_or_else(|e| e.into_inner());
        if o.len() >= MAX_GUESTS {
            false
        } else {
            // Greeted before anyone else can write to them: a guest takes
            // any other first line for a refusal.
            let greeted = (&s).write_all(b"WELCOME\n").is_ok();
            if greeted {
                o.push(Peer {
                    id,
                    stream: write_clone,
                    name,
                });
            }
            greeted
        }
    };
    if !reserved {
        return;
    }
    let _guard = PeerGuard {
        id,
        out: out.clone(),
        tx: tx.clone(),
    };
    let _ = s.set_read_timeout(Some(READ_POLL_TIMEOUT));
    let _ = tx.send(Event::People(Vec::new()));
    while !stop.load(Ordering::Acquire) {
        match read_line_limited(&mut reader, MAX_LINE_BYTES) {
            LineRead::Timeout => continue,
            LineRead::Eof | LineRead::Error => break,
            LineRead::Line(line) => {
                if let Some(Event::Control(c)) = parse_line(&line) {
                    let _ = tx.send(Event::Control(c));
                }
            }
        }
    }
}

/// What a guest should do to match the host: a pause change and/or a seek.
/// `local` is this player's position; `latency` how old the host's report is.
pub fn follow(
    host: &Shared,
    local_paused: bool,
    local: f64,
    latency: f64,
) -> (Option<bool>, Option<f64>) {
    let expected = host.position + if host.paused { 0.0 } else { latency };
    let pause = (host.paused != local_paused).then_some(host.paused);
    let seek = ((expected - local).abs() > 1.5).then_some(expected);
    (pause, seek)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_round_trip() {
        let s = Shared {
            paused: true,
            position: 61.5,
            file: "Show S01E02.mkv".into(),
        };
        assert_eq!(parse_line(&encode_state(&s)), Some(Event::State(s)));
        assert_eq!(parse_line("STATE 2 10.0 a.mkv"), None);
        assert_eq!(parse_line("STATE true 10.0 a.mkv"), None);
        assert_eq!(code().len(), 16);
        assert_eq!(
            parse_invite("[::1]:47800/abcdef01").unwrap(),
            ("[::1]:47800".into(), "abcdef01".into())
        );
        assert_eq!(
            parse_invite("[::1]/abcdef01").unwrap(),
            ("[::1]:47800".into(), "abcdef01".into())
        );
        assert_eq!(
            parse_invite("host/abcdef01").unwrap(),
            ("host:47800".into(), "abcdef01".into())
        );
        assert!(parse_invite("127.0.0.1:47800/bad code").is_err());
        assert!(parse_invite("127.0.0.1:47800/bad\ncode").is_err());
        assert_eq!(
            parse_line("CTRL seek 12.5\n"),
            Some(Event::Control(Control::Seek(12.5)))
        );
        assert_eq!(parse_line("CTRL seek NaN"), None);
        assert_eq!(parse_line("CTRL format c:"), None);
        assert_eq!(
            parse_line("PEOPLE Ann|Bob"),
            Some(Event::People(vec!["Ann".into(), "Bob".into()]))
        );
        assert_eq!(clean_name("Evil\n|Name"), "EvilName");
        assert_eq!(
            follow(
                &Shared {
                    paused: false,
                    position: 100.0,
                    file: String::new()
                },
                false,
                100.2,
                0.1
            ),
            (None, None)
        );
        assert_eq!(
            follow(
                &Shared {
                    paused: true,
                    position: 50.0,
                    file: String::new()
                },
                false,
                100.0,
                0.1
            ),
            (Some(true), Some(50.0))
        );
    }

    /// A host and a guest on this computer: the guest hears the state, the
    /// host hears the guest's seek, a wrong code is turned down.
    #[test]
    fn host_and_guest() {
        let Ok(host) = Party::host("Ann") else {
            eprintln!("no network; skipping");
            return;
        };
        let (addr, code) = host.invite.rsplit_once('/').unwrap();
        assert!(Party::join(&format!("{addr}/wrongcode"), "Eve").is_err());
        let guest = Party::join(&host.invite, "Bob").unwrap();
        // Wait for the guest to be listed.
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        while host.guests().is_empty() && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(host.guests(), vec!["Bob".to_owned()]);
        let s = Shared {
            paused: false,
            position: 10.0,
            file: "a.mkv".into(),
        };
        host.broadcast(&s);
        assert_eq!(
            guest.events.recv_timeout(Duration::from_secs(3)).unwrap(),
            Event::State(s)
        );
        guest.control(&Control::Seek(42.0));
        let got = loop {
            if let Event::Control(c) = host.events.recv_timeout(Duration::from_secs(3)).unwrap() {
                break c;
            }
        };
        assert_eq!(got, Control::Seek(42.0));
        let _ = code;
    }
}
