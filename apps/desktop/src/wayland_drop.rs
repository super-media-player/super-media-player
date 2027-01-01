//! Files dropped on the window on Wayland, and files copied in the file
//! manager (Slint's clipboard reads only text). winit 0.30 hears of them only on
//! X11, Windows and macOS: on Wayland the mouse showed a "forbidden" sign.
//! This listens for them itself, on the window's own connection to the
//! desktop, with a queue and a thread of its own (as the clipboard does).
//! Remove it when Slint uses a winit that does this (0.31).

use std::ffi::c_void;
use std::io::{PipeReader, PipeWriter, Read};
use std::os::fd::{AsFd, AsRawFd, BorrowedFd};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use wayland_client::backend::Backend;
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{
    wl_data_device::{self, WlDataDevice},
    wl_data_device_manager::{DndAction, WlDataDeviceManager},
    wl_data_offer::{self, WlDataOffer},
    wl_registry::{self, WlRegistry},
    wl_seat::{self, WlSeat},
};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, WEnum, event_created_child};

/// Files and links, one per line, as every file manager and browser gives them.
const URI_LIST: &str = "text/uri-list";
/// How long the other program may take to hand the list over, and how long
/// the list may be.
const PATIENCE: Duration = Duration::from_secs(5);
/// The same for copied files: the window waits for these.
const COPY_PATIENCE: Duration = Duration::from_secs(1);
const MAX_LIST: usize = 4 << 20;
/// How long after a keyboard or mouse came or went to ask for drops (again).
/// GNOME tells only the program's newest listener, and the clipboard library
/// starts one of its own when a keyboard appears: ours has to come after it.
const SETTLE: Duration = Duration::from_millis(500);

/// What happens over a window; `surface` is its `wl_surface`.
pub enum DropEvent {
    /// Something that can be dropped is over the window.
    Over { surface: usize },
    /// It went away again, or was dropped.
    Gone,
    /// Dropped: the lines of its list (`file://` addresses and links).
    Dropped { surface: usize, lines: Vec<String> },
}

/// Listens until it is dropped. Drop it before the window.
pub struct Listener {
    stop: Option<PipeWriter>,
    thread: Option<JoinHandle<()>>,
    conn: Connection,
    copied: Copied,
}

/// What is on the clipboard, when it has a list of files.
type Copied = Arc<Mutex<Option<WlDataOffer>>>;

impl Listener {
    /// The lines of the list of files that was copied last; empty when
    /// something else was.
    pub fn copied(&self) -> Vec<String> {
        let list = {
            let copied = self.copied.lock().unwrap_or_else(PoisonError::into_inner);
            let Some(offer) = copied.as_ref() else {
                return Vec::new();
            };
            ask(&self.conn, offer)
        };
        list.and_then(|from| read_list(from, COPY_PATIENCE))
            .map(|text| lines(&text))
            .inspect_err(|e| log::warn!("copied files: {e}"))
            .unwrap_or_default()
    }
}

/// Ask for the list of an offer; it comes through the pipe.
fn ask(conn: &Connection, offer: &WlDataOffer) -> std::io::Result<PipeReader> {
    let (reader, writer) = std::io::pipe()?;
    offer.receive(URI_LIST.into(), writer.as_fd());
    conn.flush()
        .map_err(|e| std::io::Error::other(e.to_string()))?;
    // Only the other program holds `writer` now: the list ends when it is done.
    Ok(reader)
}

impl Drop for Listener {
    fn drop(&mut self) {
        // Closing the pipe wakes the thread up.
        self.stop = None;
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Start listening on `display`. `on_event` is called on another thread.
///
/// # Safety
///
/// `display` is a `wl_display` that stays connected until the returned
/// [`Listener`] is dropped.
pub unsafe fn listen(
    display: *mut c_void,
    on_event: impl Fn(DropEvent) + Send + 'static,
) -> Result<Listener, Box<dyn std::error::Error>> {
    // SAFETY: as promised by the caller.
    let backend = unsafe { Backend::from_foreign_display(display.cast()) };
    let conn = Connection::from_backend(backend);
    let (globals, mut queue) = registry_queue_init::<State>(&conn)?;
    let qh = queue.handle();
    let manager: WlDataDeviceManager = globals.bind(&qh, 1..=3, ())?;
    let seats: Vec<WlSeat> = globals.contents().with_list(|list| {
        list.iter()
            .filter(|g| g.interface == WlSeat::interface().name)
            .map(|g| globals.registry().bind(g.name, 1, &qh, ()))
            .collect()
    });
    conn.flush()?;
    let (woken, stop) = std::io::pipe()?;
    let copied = Copied::default();
    let (ours, conn_ours) = (copied.clone(), conn.clone());
    let thread = std::thread::Builder::new()
        .name("wayland-drop".into())
        .spawn(move || {
            let mut state = State {
                conn: conn.clone(),
                on_event: Box::new(on_event),
                over: None,
                manager,
                seats: seats.into_iter().map(|s| (s, None)).collect(),
                renew: Some(Instant::now() + SETTLE),
                copied,
            };
            loop {
                if let Err(e) = queue.dispatch_pending(&mut state) {
                    log::warn!("drag and drop stopped: {e}");
                    return;
                }
                state.renew_when_due(&queue.handle());
                let _ = conn.flush();
                // None: more came in meanwhile.
                let Some(guard) = queue.prepare_read() else {
                    continue;
                };
                let most = state
                    .renew
                    .map(|t| t.saturating_duration_since(Instant::now()));
                let ready = wait([guard.connection_fd(), woken.as_fd()], most);
                if ready[1] {
                    return;
                }
                if ready[0]
                    && let Err(e) = guard.read()
                    && !would_block(&e)
                {
                    log::warn!("drag and drop stopped: {e}");
                    return;
                }
            }
        })?;
    Ok(Listener {
        stop: Some(stop),
        thread: Some(thread),
        conn: conn_ours,
        copied: ours,
    })
}

fn would_block(e: &wayland_client::backend::WaylandError) -> bool {
    matches!(e, wayland_client::backend::WaylandError::Io(e)
        if e.kind() == std::io::ErrorKind::WouldBlock)
}

/// Wait until one of `fds` has something to read or was closed.
fn wait<const N: usize>(fds: [BorrowedFd<'_>; N], most: Option<Duration>) -> [bool; N] {
    let mut list = fds.map(|fd| libc::pollfd {
        fd: fd.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    });
    let ms = most.map_or(-1, |d| d.as_millis().min(60_000) as i32 + 1);
    // SAFETY: `list` is an array of N, and the fds are open while borrowed.
    unsafe { libc::poll(list.as_mut_ptr(), N as libc::nfds_t, ms) };
    list.map(|p| p.revents != 0)
}

/// What is being dragged over one of our windows.
struct Over {
    offer: WlDataOffer,
    surface: usize,
}

struct State {
    conn: Connection,
    on_event: Box<dyn Fn(DropEvent) + Send>,
    over: Option<Over>,
    manager: WlDataDeviceManager,
    /// Each seat (mouse and keyboard) and our listener there.
    seats: Vec<(WlSeat, Option<WlDataDevice>)>,
    /// When to start listening anew (see `SETTLE`).
    renew: Option<Instant>,
    copied: Copied,
}

/// Kept with each offer: what it is, and whether the other program agreed to
/// let us copy it.
#[derive(Default)]
struct Offer {
    files: AtomicBool,
    agreed: AtomicBool,
}

impl State {
    fn renew_when_due(&mut self, qh: &QueueHandle<Self>) {
        if self.renew.is_none_or(|t| Instant::now() < t) {
            return;
        }
        if self.over.is_some() {
            // Not in the middle of a drag.
            self.renew = Some(Instant::now() + SETTLE);
            return;
        }
        self.renew = None;
        for (seat, device) in &mut self.seats {
            if let Some(old) = device.take()
                && old.version() >= 2
            {
                old.release();
            }
            *device = Some(self.manager.get_data_device(seat, qh, ()));
        }
    }

    fn leave(&mut self) {
        if let Some(over) = self.over.take() {
            over.offer.destroy();
            (self.on_event)(DropEvent::Gone);
        }
    }

    fn dropped(&mut self) {
        let Some(Over { offer, surface }) = self.over.take() else {
            return;
        };
        (self.on_event)(DropEvent::Gone);
        let list = ask(&self.conn, &offer).and_then(|from| read_list(from, PATIENCE));
        // It is an error to finish what was never agreed on.
        let agreed = offer
            .data::<Offer>()
            .is_some_and(|o| o.agreed.load(Relaxed));
        if agreed && offer.version() >= 3 {
            offer.finish();
        }
        offer.destroy();
        match list {
            Ok(text) => (self.on_event)(DropEvent::Dropped {
                surface,
                lines: lines(&text),
            }),
            Err(e) => log::warn!("dropped files: {e}"),
        }
    }
}

fn read_list(mut from: PipeReader, patience: Duration) -> std::io::Result<String> {
    let until = Instant::now() + patience;
    let mut all = Vec::new();
    let mut buf = [0u8; 8192];
    loop {
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() || !wait([from.as_fd()], Some(left))[0] {
            return Err(std::io::ErrorKind::TimedOut.into());
        }
        match from.read(&mut buf)? {
            0 => return Ok(String::from_utf8_lossy(&all).into_owned()),
            n => all.extend_from_slice(&buf[..n]),
        }
        if all.len() > MAX_LIST {
            return Err(std::io::Error::other("the list is too long"));
        }
    }
}

fn has_files(offer: &WlDataOffer) -> bool {
    offer.data::<Offer>().is_some_and(|o| o.files.load(Relaxed))
}

/// The entries of a `text/uri-list` (RFC 2483: lines starting with # are notes).
pub fn lines(list: &str) -> Vec<String> {
    list.lines()
        .map(|l| l.trim_matches(['\0', ' ', '\r']))
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(str::to_owned)
        .collect()
}

impl Dispatch<WlDataDevice, ()> for State {
    fn event(
        state: &mut Self,
        _: &WlDataDevice,
        event: wl_data_device::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_data_device::Event::Enter {
                serial,
                surface,
                id: Some(offer),
                ..
            } => {
                state.leave();
                if !has_files(&offer) {
                    offer.accept(serial, None);
                    offer.destroy();
                    return;
                }
                offer.accept(serial, Some(URI_LIST.into()));
                // Only ever a copy: after a move the file manager would
                // delete the file.
                if offer.version() >= 3 {
                    offer.set_actions(DndAction::Copy, DndAction::Copy);
                }
                let surface = surface.id().as_ptr() as usize;
                state.over = Some(Over { offer, surface });
                (state.on_event)(DropEvent::Over { surface });
            }
            wl_data_device::Event::Leave => state.leave(),
            wl_data_device::Event::Drop => state.dropped(),
            // The clipboard. Slint looks after the rest of it.
            wl_data_device::Event::Selection { id } => {
                let (files, other) = match id {
                    Some(offer) if has_files(&offer) => (Some(offer), None),
                    other => (None, other),
                };
                let mut copied = state.copied.lock().unwrap_or_else(PoisonError::into_inner);
                for old in [std::mem::replace(&mut *copied, files), other]
                    .into_iter()
                    .flatten()
                {
                    old.destroy();
                }
            }
            _ => {}
        }
    }

    event_created_child!(State, WlDataDevice, [
        wl_data_device::EVT_DATA_OFFER_OPCODE => (WlDataOffer, Offer::default()),
    ]);
}

impl Dispatch<WlDataOffer, Offer> for State {
    fn event(
        _: &mut Self,
        _: &WlDataOffer,
        event: wl_data_offer::Event,
        offer: &Offer,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_data_offer::Event::Offer { mime_type } if mime_type == URI_LIST => {
                offer.files.store(true, Relaxed);
            }
            wl_data_offer::Event::Action { dnd_action } => {
                let agreed = matches!(dnd_action, WEnum::Value(a) if a == DndAction::Copy);
                offer.agreed.store(agreed, Relaxed);
            }
            _ => {}
        }
    }
}

impl Dispatch<WlRegistry, GlobalListContents> for State {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlSeat, ()> for State {
    fn event(
        state: &mut Self,
        _: &WlSeat,
        event: wl_seat::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_seat::Event::Capabilities { .. } = event {
            state.renew = Some(Instant::now() + SETTLE);
        }
    }
}

wayland_client::delegate_noop!(State: WlDataDeviceManager);

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn reads_uri_lists() {
        let list = "# from a browser\r\nfile:///v/My%20film.mp4\r\nhttps://example.com/a\r\n\0";
        assert_eq!(
            lines(list),
            ["file:///v/My%20film.mp4", "https://example.com/a"]
        );
        assert!(lines("").is_empty());
    }

    #[test]
    fn a_list_arrives_through_a_pipe() {
        let (reader, mut writer) = std::io::pipe().unwrap();
        let t = std::thread::spawn(move || {
            for part in ["file:///a", ".mkv\r\n"] {
                writer.write_all(part.as_bytes()).unwrap();
                std::thread::sleep(Duration::from_millis(20));
            }
        });
        assert_eq!(read_list(reader, PATIENCE).unwrap(), "file:///a.mkv\r\n");
        t.join().unwrap();
    }
}
