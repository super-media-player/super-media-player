//! Playing on a TV or a speaker (the `casting` crate).
//!
//! The user chooses a device; it stays chosen until they stop it. While
//! something is open there is a session with the device: the player here is
//! paused and only knows the file, and the controls, the notification and the
//! volume work the device. Closing what plays ends the session, so the TV goes
//! back to its own screen; the next one starts a new session.
//!
//! [`App::cast_tick`] keeps the two in step four times a second.

use std::fs::File;
use std::os::fd::OwnedFd;
use std::sync::Arc;

use casting::convert::{self, OpenFile, Plan, Quality, Source, Target, VideoOut};
use casting::discovery::{self, Device, Kind};
use casting::send::{self, Offer};
use casting::server::{Content, Item, Server};
use casting::session::{Cmd, Phase, Session, Status};
use player_core::Value;

use super::*;

/// A search lasts this long.
const SEARCH: Duration = Duration::from_secs(5);
/// The device should have asked for the file by now.
const NO_FETCH: Duration = Duration::from_secs(12);
/// A seek counts once the place has rested this long (several skips in a row).
const SETTLE: Duration = Duration::from_millis(350);
/// After a change of volume or pause here, the device's own report of it is
/// believed again after this.
const ECHO: Duration = Duration::from_millis(1800);
/// What mpv may load ahead: it only has to know the file.
const LITTLE: &str = "2MiB";

/// What is on the device.
struct Loaded {
    /// The sound and subtitles chosen, as mpv's ids.
    tracks: (String, String),
    source: Source,
    plan: Plan,
    attempt: u8,
    id: u64,
    /// Where the stream sent starts in the file.
    base: f64,
    at: Instant,
    /// Sent to the device (a thread may still be preparing it).
    sent: bool,
    hits_before: u64,
    warned: bool,
    failed: bool,
}

struct Active {
    session: Session,
    server: Server,
    kind: Kind,
    video: bool,
    loaded: Option<Loaded>,
    /// Since when the player here has the file open, and whether it got so far
    /// that it knows all about it.
    opened: Option<Instant>,
    known: bool,
    /// It lost the file again. What is on the device goes on.
    lost: bool,
    /// Counts the files; the open one is served under this name.
    file: u32,
    /// The subtitles last read, for the next start of the same film.
    cues: Option<(String, send::Cues)>,
    /// Where the next one starts.
    start_at: f64,
    paused: bool,
    pause_set: Option<Instant>,
    /// 0 to 1, once the device said so.
    volume: Option<f64>,
    volume_set: Option<Instant>,
    /// Going there, and since when.
    moved: Option<(f64, Instant)>,
    /// Told to go there, when: until it has, it still reports the old place.
    hold: Option<(f64, Instant)>,
    /// Where the device last said it was.
    playing_at: f64,
    /// The position shown.
    position: f64,
    /// Last told to Android: playing, where, when.
    told: (bool, f64, Instant),
}

#[derive(Default)]
pub(super) struct Cast {
    device: RefCell<Option<Device>>,
    active: RefCell<Option<Active>>,
    found: RefCell<Vec<Device>>,
    searching: Cell<bool>,
    timer: Timer,
    /// Loads count up over all sessions.
    next_id: Cell<u64>,
}

/// A second way to the open file, for the server. (mpv closes its own; reading
/// one does not move the other, server.rs reads at places.)
pub(super) fn second_handle(fd: Option<&OwnedFd>) -> Option<Arc<File>> {
    let file = File::from(fd?.try_clone().ok()?);
    // Some apps send it bit by bit instead.
    file.metadata().ok()?.is_file().then(|| Arc::new(file))
}

/// Set up what casting needs.
pub(super) fn set_up(android: &AndroidApp, certificates: Option<&Path>) {
    casting::tls::install();
    let Some(folder) = platform::program_folder(android) else {
        return;
    };
    let program = |name| Path::new(&folder).join(name);
    let (ffmpeg, ffprobe) = (program("libffmpeg.so"), program("libffprobe.so"));
    if !ffmpeg.exists() || !ffprobe.exists() {
        log::warn!("no FFmpeg in this package: nothing can be converted for a TV");
        return;
    }
    // They find the libraries beside them this way.
    // SAFETY: as in platform::set_up_fonts.
    unsafe { std::env::set_var("LD_LIBRARY_PATH", &folder) };
    convert::set_tools(convert::Tools {
        ffmpeg,
        ffprobe,
        certificates: certificates.map(Path::to_owned),
    });
}

impl App {
    fn with_cast<R>(&self, f: impl FnOnce(&mut Active) -> R) -> Option<R> {
        self.cast.active.borrow_mut().as_mut().map(f)
    }

    /// What is open plays on a device, not here.
    pub(super) fn casting(&self) -> bool {
        self.cast.active.borrow().is_some()
    }

    pub(super) fn cast_device(&self) -> Option<String> {
        Some(self.cast.device.borrow().as_ref()?.name.clone())
    }

    pub(super) fn cast_position(&self) -> Option<f64> {
        self.with_cast(|a| a.position)
    }

    pub(super) fn cast_volume(&self) -> Option<f64> {
        self.with_cast(|a| a.volume.unwrap_or(0.5))
    }

    // ---- choosing a device ----

    pub(super) fn cast_found(&self) -> (Vec<Device>, bool) {
        (self.cast.found.borrow().clone(), self.cast.searching.get())
    }

    pub(super) fn cast_is_on(&self, device: &Device) -> bool {
        self.cast.device.borrow().as_ref().map(|d| &d.id) == Some(&device.id)
    }

    pub(super) fn cast_search(&self) {
        if self.cast.searching.replace(true) {
            return;
        }
        let chosen = self.cast.device.borrow().clone();
        self.cast.found.replace(chosen.into_iter().collect());
        let android = self.android.clone();
        std::thread::spawn(move || {
            struct MulticastGuard(AndroidApp);
            impl Drop for MulticastGuard {
                fn drop(&mut self) {
                    platform::set_multicast(&self.0, false);
                }
            }
            platform::set_multicast(&android, true);
            let _guard = MulticastGuard(android);
            discovery::search(SEARCH, |d| {
                let _ = slint::invoke_from_event_loop(|| with_app(|app| app.cast_add(d)));
            });
            let _ = slint::invoke_from_event_loop(|| {
                with_app(|app| {
                    app.cast.searching.set(false);
                    app.show_devices();
                })
            });
        });
    }

    fn cast_add(&self, device: Device) {
        let mut found = self.cast.found.borrow_mut();
        // The same one found by search and by address.
        let same = |d: &Device| d.id == device.id || (d.kind, d.addr) == (device.kind, device.addr);
        if !found.iter().any(same) {
            log::info!("cast: found {} ({})", device.name, device.detail());
            found.push(device);
            found.sort_by_key(|d| d.name.to_lowercase());
        }
        drop(found);
        self.show_devices();
    }

    fn show_devices(&self) {
        if self.ui.get_menu_open() {
            self.show_menu();
        }
    }

    /// The address was typed.
    pub(super) fn cast_by_address(&self, text: &str) {
        self.change_settings(|s| s.cast_address = text.into());
        self.message("Looking for it…", 60_000);
        let text = text.to_owned();
        std::thread::spawn(move || {
            let found = discovery::at_address(&text);
            let _ = slint::invoke_from_event_loop(move || {
                with_app(|app| match found {
                    Ok(device) => {
                        app.message("", 0);
                        app.cast_add(device.clone());
                        app.cast_to(device);
                    }
                    Err(e) => app.message(&e, 4000),
                })
            });
        });
    }

    /// From now on everything plays there.
    pub(super) fn cast_to(&self, device: Device) {
        let at = self.cast_position();
        self.end_session();
        log::info!("cast: to {} ({})", device.name, device.detail());
        self.ui.set_cast_name(device.name.as_str().into());
        if !self.ui.get_loaded() {
            self.message(&format!("Now play something on “{}”", device.name), 3000);
            self.cast.device.replace(Some(device));
            return;
        }
        self.cast.device.replace(Some(device));
        let started = self.current.borrow().started;
        let here = at
            .or_else(|| {
                started
                    .then(|| self.player.get_double("time-pos"))
                    .flatten()
            })
            .unwrap_or(f64::from(self.ui.get_position()));
        if self.start_session(here) && started {
            self.with_cast(|a| (a.opened, a.known) = (Some(Instant::now()), true));
            self.ask_for_h264(here);
        }
        self.touched();
        self.tell_android(true);
    }

    /// A site may have sent a kind of video that had to be converted first.
    fn ask_for_h264(&self, here: f64) {
        let codec = self.player.get_string("video-format").unwrap_or_default();
        let url = match &*self.stream.borrow() {
            Some(s) if tracks::needs_ytdl(&s.station.url) => s.station.url.clone(),
            _ => return,
        };
        if codec.is_empty() || codec == "h264" || self.ui.get_live() {
            return;
        }
        log::info!("cast: again without {codec}");
        self.with_cast(|a| (a.opened, a.known) = (None, false));
        self.current.borrow_mut().started = false;
        if let Err(e) = self
            .player
            .load_with(&url, &[("start", &format!("{here:.1}"))])
        {
            self.fail(&e.to_string());
        }
    }

    /// A file is about to open. True: for the device, so it stays paused here.
    pub(super) fn cast_opening(&self, start: f64) -> bool {
        if self.cast.device.borrow().is_none() {
            return false;
        }
        if !self.casting() {
            return self.start_session(start);
        }
        self.with_cast(|a| {
            a.server.clear();
            a.session.send(Cmd::Pause);
            a.loaded = None;
            (a.opened, a.known, a.lost) = (None, false, false);
            (a.moved, a.hold, a.pause_set) = (None, None, None);
            a.paused = false;
            a.file += 1;
            a.start_at = start;
            a.position = start;
        });
        self.ui.set_playing(true);
        self.show_cast_state("Loading");
        true
    }

    /// mpv opened the file.
    pub(super) fn cast_opened(&self) {
        self.with_cast(|a| a.opened = Some(Instant::now()));
    }

    /// mpv has read into it.
    pub(super) fn cast_known(&self) {
        self.with_cast(|a| a.known |= a.opened.is_some());
    }

    /// The file ended here, where it doesn't play. True: not the end of it.
    pub(super) fn cast_lost(&self) -> bool {
        self.with_cast(|a| {
            a.lost = a.loaded.is_some();
            a.lost
        }) == Some(true)
    }

    // ---- the session ----

    fn start_session(&self, start: f64) -> bool {
        let Some(device) = self.cast.device.borrow().clone() else {
            return false;
        };
        let server = match Server::start(device.addr) {
            Ok(server) => server,
            Err(e) => {
                log::warn!("cast: {e}");
                self.forget_device();
                self.message(&format!("No connection to “{}”", device.name), 4000);
                return false;
            }
        };
        self.set_speed(1.0);
        let _ = self.player.set_pause(true);
        self.use_for_tv(true);
        let session = Session::start(&device);
        self.cast.active.replace(Some(Active {
            session,
            server,
            kind: device.kind,
            video: device.video,
            loaded: None,
            opened: None,
            known: false,
            lost: false,
            file: 0,
            cues: None,
            start_at: start,
            paused: false,
            pause_set: None,
            volume: None,
            volume_set: None,
            moved: None,
            hold: None,
            playing_at: 0.0,
            position: start,
            told: (true, start, Instant::now()),
        }));
        self.ui.set_casting(true);
        self.ui.set_waiting(false);
        self.ui.set_playing(true);
        self.show_cast_state("Connecting");
        self.cast
            .timer
            .start(TimerMode::Repeated, Duration::from_millis(250), || {
                with_app(|app| app.cast_tick())
            });
        true
    }

    /// mpv's settings while it only looks at the files, and back.
    fn use_for_tv(&self, on: bool) {
        let lines = self.settings.borrow().quality;
        let (ahead, format) = if on {
            (LITTLE, menu::quality_for_tv(lines))
        } else {
            (AHEAD, menu::quality(lines))
        };
        let _ = self.player.set_string("demuxer-max-bytes", ahead);
        let _ = self.player.set_string("ytdl-format", &format);
    }

    /// The quality for videos from the internet changed.
    pub(super) fn quality_changed(&self) {
        self.use_for_tv(self.casting());
    }

    /// What plays there stops. The device stays chosen.
    pub(super) fn end_session(&self) {
        let Some(a) = self.cast.active.take() else {
            return;
        };
        self.cast.timer.stop();
        a.server.clear();
        a.session.send(Cmd::Quit);
        self.ui.set_casting(false);
        self.use_for_tv(false);
        // (The server waits for its thread.)
        std::thread::spawn(move || drop(a));
    }

    fn forget_device(&self) {
        self.cast.device.take();
        self.ui.set_cast_name("".into());
    }

    /// Back to the phone: what is open waits here, where the device was.
    pub(super) fn cast_stop(&self, message: &str) {
        self.forget_device();
        let state = self.with_cast(|a| (a.position, a.lost));
        self.end_session();
        if let Some((at, lost)) = state {
            if lost {
                // The player here has nothing open any more.
                self.close();
            } else {
                self.ui.set_playing(false);
                if !self.ui.get_live() {
                    let _ = self.player.seek(Seek::Absolute(at));
                }
                self.touched();
                self.tell_android(true);
            }
        }
        self.show_devices();
        self.message(message, 4000);
    }

    /// Other choices for how it is sent: send it again.
    pub(super) fn cast_again(&self) {
        self.with_cast(|a| {
            if let Some(l) = &mut a.loaded {
                l.tracks = Default::default();
            }
        });
    }

    // ---- the controls (true: taken care of) ----

    pub(super) fn cast_pause(&self, paused: bool) -> bool {
        let done = self.with_cast(|a| {
            a.paused = paused;
            a.pause_set = Some(Instant::now());
            if !paused && a.loaded.as_ref().is_some_and(|l| l.failed) {
                // Try again.
                a.loaded = None;
                a.start_at = a.position;
            }
            a.session.send(if paused { Cmd::Pause } else { Cmd::Play });
        });
        if done.is_some() {
            self.ui.set_playing(!paused);
            self.positions.borrow_mut().save(true);
            self.tell_android(true);
        }
        done.is_some()
    }

    pub(super) fn cast_seek(&self, to: f64) -> bool {
        let end = f64::from(self.ui.get_duration());
        let to = to.clamp(0.0, (end - 1.0).max(0.0));
        let done = self.with_cast(|a| {
            // Without a length (radio) there is nowhere to go.
            if end > 0.0 {
                a.moved = Some((to, Instant::now()));
                a.position = to;
                self.ui.set_position(to as f32);
            }
        });
        if done.is_some() {
            self.tell_android(true);
        }
        done.is_some()
    }

    /// From where the device is.
    pub(super) fn cast_seek_by(&self, seconds: f64) -> bool {
        self.cast_position()
            .is_some_and(|from| self.cast_seek(from + seconds))
    }

    pub(super) fn set_cast_volume(&self, volume: f64) {
        self.with_cast(|a| {
            a.volume = Some(volume);
            a.volume_set = Some(Instant::now());
            a.session.send(Cmd::Volume(volume));
        });
        self.tell_android(false);
    }

    // ---- keeping the two in step ----

    fn cast_tick(&self) {
        let Some(status) = self.with_cast(|a| a.session.status()) else {
            return;
        };
        if let Phase::Closed(why) = &status.phase {
            log::info!("cast: closed: {why}");
            self.cast_stop(if why.is_empty() {
                "Press play to go on here"
            } else {
                "The connection to the TV ended"
            });
            return;
        }
        if let Some(note) = self.with_cast(|a| a.session.take_note()).flatten() {
            self.message(&note, 4000);
        }
        let louder = self.with_cast(|a| {
            let believe = a.volume_set.is_none_or(|t| t.elapsed() > ECHO);
            let new = status.volume.filter(|_| believe);
            let changed = new.is_some() && new != a.volume;
            a.volume = new.or(a.volume);
            changed
        });
        if louder == Some(true) {
            self.tell_android(false);
        }
        if status.phase == Phase::Connecting {
            return;
        }
        // What has no picture here may never get that far.
        let ready = self.with_cast(|a| {
            a.opened
                .is_some_and(|t| a.known || t.elapsed() > Duration::from_secs(2))
        });
        if ready != Some(true) {
            return;
        }

        let track = |name| self.player.get_string(name).unwrap_or_default();
        let tracks = (track("aid"), track("sid"));
        let on = self.with_cast(|a| {
            let same = a.loaded.as_ref().map(|l| a.lost || l.tracks == tracks);
            (same, a.start_at, a.position, a.paused)
        });
        match on {
            Some((Some(true), ..)) => {}
            Some((None, start, ..)) => return self.cast_new(tracks, start, false),
            Some((Some(false), _, at, paused)) => return self.cast_new(tracks, at, paused),
            None => return,
        }

        // A seek.
        let seek = self.with_cast(|a| {
            let (to, _) = a.moved.filter(|(_, at)| at.elapsed() >= SETTLE)?;
            a.moved = None;
            let l = a.loaded.as_ref()?;
            if !l.plan.direct {
                return Some((to, l.source.clone(), l.tracks.clone(), a.paused, l.attempt));
            }
            a.session.send(Cmd::Seek(to));
            a.hold = Some((to, Instant::now()));
            a.pause_set = Some(Instant::now());
            None
        });
        if let Some((to, source, tracks, paused, attempt)) = seek.flatten() {
            self.cast_send(source, tracks, to, paused, attempt);
            return;
        }
        self.cast_follow(&status);
    }

    /// Show what the device does, and act on it.
    fn cast_follow(&self, status: &Status) {
        let duration = f64::from(self.ui.get_duration());
        let on = self.with_cast(|a| {
            let l = a.loaded.as_ref()?;
            (l.sent && !l.failed && l.id == status.id).then_some(l.base)
        });
        let Some(base) = on.flatten() else { return };
        match &status.phase {
            Phase::Playing | Phase::Paused | Phase::Buffering => {
                let mut at = base + status.position_now();
                if duration > 0.0 {
                    at = at.min(duration);
                }
                let now = self.with_cast(|a| {
                    let old = a
                        .hold
                        .is_some_and(|(to, t)| t.elapsed() < ECHO && (to - at).abs() > 4.0);
                    if !old {
                        a.hold = None;
                    }
                    let waits = old || a.moved.is_some();
                    if !waits {
                        a.position = at;
                        a.playing_at = at;
                    }
                    let believe = a.pause_set.is_none_or(|s| s.elapsed() > ECHO);
                    if believe && status.phase != Phase::Buffering {
                        a.paused = status.phase == Phase::Paused;
                    }
                    // Android counts on by itself: only tell it what it can't know.
                    let (playing, from, since) = a.told;
                    let expected = from
                        + if playing {
                            since.elapsed().as_secs_f64()
                        } else {
                            0.0
                        };
                    let news = playing == a.paused || (!waits && (expected - at).abs() > 1.5);
                    if news {
                        a.told = (!a.paused, a.position, Instant::now());
                    }
                    (waits, a.paused, news)
                });
                let Some((waits, paused, news)) = now else {
                    return;
                };
                self.worked();
                self.ui.set_playing(!paused);
                if !waits {
                    if !self.ui.get_seeking() && self.sliding.get().is_none() {
                        self.ui.set_position(at as f32);
                    }
                    let current = self.current.borrow();
                    if at > 0.0 && !self.ui.get_live() {
                        let mut positions = self.positions.borrow_mut();
                        positions.playing(&current.key, at, duration, current.video);
                        positions.save(false);
                    }
                }
                self.show_cast_state(match status.phase {
                    Phase::Paused => "Paused",
                    Phase::Buffering => "Loading",
                    _ => "Playing",
                });
                if news {
                    self.tell_android(true);
                }
                if !waits {
                    self.look_for_sponsors(at);
                }
            }
            Phase::Loading => {
                self.show_cast_state("Loading");
                let stuck = self.with_cast(|a| {
                    let hits = a.server.hits();
                    let l = a.loaded.as_mut()?;
                    let stuck = !l.warned && l.at.elapsed() > NO_FETCH && hits == l.hits_before;
                    l.warned |= stuck;
                    stuck.then_some(())
                });
                if stuck.flatten().is_some() {
                    self.message("The TV can't reach this phone. Same Wi-Fi?", 6000);
                }
            }
            Phase::Ended => self.cast_ended(),
            Phase::Stopped => {
                // A DLNA TV doesn't say why it stopped: at the end it ended.
                let state = self.with_cast(|a| (a.position, a.kind == Kind::Dlna));
                let (at, dlna) = state.unwrap_or_default();
                if dlna && duration > 0.0 && at > (duration * 0.97).min(duration - 10.0) {
                    self.cast_ended();
                } else {
                    self.cast_stop("Stopped on the TV. Press play to go on here");
                }
            }
            Phase::Failed(why) => {
                let again = self.with_cast(|a| {
                    let (at, paused) = (a.position, a.paused);
                    let l = a.loaded.as_ref()?;
                    Some((l.source.clone(), l.tracks.clone(), at, paused, l.attempt))
                });
                let Some((source, tracks, at, paused, attempt)) = again.flatten() else {
                    return;
                };
                // Some report a failure for the last moments of a stream.
                if duration > 0.0 && at > duration - 3.0 {
                    self.cast_ended();
                    return;
                }
                log::info!("cast: attempt {attempt}: {why}");
                // Another way of sending it changes nothing there.
                if why.starts_with("the TV doesn't let") {
                    self.cast_fail("The TV doesn't let this phone play. Answer its question, or allow the phone in its settings");
                    return;
                }
                if self.settings.borrow().cast_quality == "auto" && attempt < 2 {
                    self.cast_send(source, tracks, at, paused, attempt + 1);
                    return;
                }
                self.cast_fail(&format!("It can't play this ({why})"));
            }
            Phase::Connecting | Phase::Ready | Phase::Closed(_) => {}
        }
    }

    /// This can't be played there; the next one may.
    fn cast_fail(&self, why: &str) {
        if self.skip_broken() {
            self.with_cast(|a| (a.loaded, a.opened) = (None, None));
            return;
        }
        self.with_cast(|a| {
            if let Some(l) = &mut a.loaded {
                l.failed = true;
            }
            a.paused = true;
        });
        self.ui.set_playing(false);
        self.ui.set_cast_state(why.into());
        self.tell_android(true);
    }

    fn show_cast_state(&self, what: &str) {
        let how = self.with_cast(|a| a.loaded.as_ref().map(|l| l.plan.summary()));
        let text = match how.flatten() {
            Some(how) => format!("{what}, {how}"),
            None => format!("{what}…"),
        };
        if self.ui.get_cast_state() != text.as_str() {
            self.ui.set_cast_state(text.into());
        }
    }

    /// It played to its end there.
    fn cast_ended(&self) {
        if self.ui.get_live() {
            self.cast_fail("The station stopped. Press play to try again");
            return;
        }
        // Not twice: the next one takes a moment to open.
        let again = self.repeat.get() == Repeat::One;
        self.with_cast(|a| {
            a.loaded = None;
            a.start_at = 0.0;
            if !again {
                a.opened = None;
            }
        });
        if !again {
            self.ended();
        }
    }

    // ---- sending ----

    fn cast_new(&self, tracks: (String, String), start: f64, paused: bool) {
        match self.cast_source() {
            Ok(source) => self.cast_send(source, tracks, start, paused, 0),
            Err(why) => {
                // A place for the failure, so that it isn't tried all the time.
                self.remember_load(tracks, Source::default(), None);
                self.cast_fail(why);
            }
        }
    }

    /// What is open, as the planner needs it.
    fn cast_source(&self) -> Result<Source, &'static str> {
        let path = self.player.get_string("path").unwrap_or_default();
        // (Without a window mpv shows no picture.)
        let mut s = send::describe(&self.player, &path, true);
        let (title, from) = self.title();
        s.title = title.into();
        s.artist = from.into();
        if self.ui.get_live() {
            s.duration = 0.0;
        }
        if s.sub.as_ref().is_some_and(|t| t.is_picture()) {
            s.sub = None;
            self.message("These subtitles are pictures. The TV can't show them", 4000);
        }
        let file = self.current.borrow().file.clone();
        if self.stream.borrow().is_none() {
            let file = file.ok_or("This file can't be sent to a TV")?;
            let name = self.ui.get_video_title();
            let ending = Path::new(name.as_str())
                .extension()
                .map(|e| e.to_string_lossy().to_lowercase())
                .filter(|e| e.len() <= 5 && e.chars().all(|c| c.is_ascii_alphanumeric()))
                .unwrap_or_else(|| "bin".into());
            let link = self.with_cast(|a| {
                let item = Item::new(Content::Open(file.clone()), "application/octet-stream");
                a.server.add(&format!("file{}.{ending}", a.file), item)
            });
            s.path = link.unwrap_or_default();
            s.stream.clone_from(&s.path);
            s.file = Some(OpenFile(file));
            return Ok(s);
        }
        let (video, audio) = (
            s.video.as_ref().map(|t| t.id),
            s.audio.as_ref().map(|t| t.id),
        );
        if let Some((main, sound)) = send::links_of_site(&s.stream, video, audio) {
            s.path = main;
            let mp4 = |codec: &str| ["h264", "hevc", "aac"].contains(&codec);
            let codec = s.video.as_ref().map(|v| v.codec.as_str());
            let codec = codec.or(s.audio.as_ref().map(|a| a.codec.as_str()));
            s.format = if codec.is_some_and(mp4) {
                "mp4"
            } else {
                "webm"
            }
            .into();
            // Their numbers are of mpv's own making.
            if let Some(v) = &mut s.video {
                v.index = None;
            }
            if let Some(a) = &mut s.audio {
                a.index = None;
                a.file = sound;
                a.first = true;
            }
        } else if s.stream.starts_with("http") {
            s.path.clone_from(&s.stream);
        } else if s.stream.starts_with("edl:") {
            return Err("This video can't be sent to a TV");
        }
        s.stream.clone_from(&s.path);
        s.headers = self.web_headers();
        Ok(s)
    }

    /// What the site wants to be sent along, as yt-dlp told mpv.
    fn web_headers(&self) -> Vec<(String, String)> {
        let list = self.player.get_value("http-header-fields");
        let list = list.unwrap_or_default();
        let mut all: Vec<(String, String)> = list
            .as_array()
            .iter()
            .filter_map(Value::as_str)
            .filter_map(|l| l.split_once(':'))
            .map(|(n, v)| (n.trim().to_owned(), v.trim().to_owned()))
            .collect();
        for (option, name) in [("user-agent", "User-Agent"), ("referrer", "Referer")] {
            let value = self.player.get_string(option).unwrap_or_default();
            if !value.is_empty() && !all.iter().any(|(n, _)| n.eq_ignore_ascii_case(name)) {
                all.push((name.into(), value));
            }
        }
        all
    }

    /// Gives its number. `plan`: `None` when there is none.
    fn remember_load(
        &self,
        tracks: (String, String),
        source: Source,
        plan: Option<(Plan, u8)>,
    ) -> u64 {
        let id = self.cast.next_id.get() + 1;
        self.cast.next_id.set(id);
        let failed = plan.is_none();
        let (plan, attempt) = plan.unwrap_or((Plan::as_it_is(String::new()), 2));
        self.with_cast(|a| {
            a.loaded = Some(Loaded {
                tracks,
                source,
                plan,
                attempt,
                id,
                base: 0.0,
                at: Instant::now(),
                sent: false,
                hits_before: a.server.hits(),
                warned: failed,
                failed,
            });
        });
        id
    }

    fn cast_send(
        &self,
        source: Source,
        tracks: (String, String),
        start: f64,
        paused: bool,
        attempt: u8,
    ) {
        let quality = match self.settings.borrow().cast_quality {
            "original" => Quality::Original,
            "convert" => Quality::Convert,
            _ => Quality::Auto,
        };
        let planned = self.with_cast(|a| {
            let sink = a.session.status().sink.unwrap_or_default();
            // A network speaker: it lists no video.
            if a.kind == Kind::Dlna && !sink.is_empty() {
                a.video = sink.iter().any(|s| s.starts_with("video/") || s == "*");
            }
            let target = Target {
                kind: a.kind,
                video: a.video,
                sink: &sink,
            };
            // The same plan as the one refused: try the one after.
            let before = a.loaded.as_ref().filter(|l| l.attempt < attempt);
            let before = before.map(|l| l.plan.clone());
            let mut attempt = attempt;
            loop {
                let plan = convert::plan(&source, &target, quality, false, attempt, true);
                match &plan {
                    Ok(p) if Some(p) == before.as_ref() && attempt < 2 => attempt += 1,
                    _ => return plan.map(|p| (p, attempt)),
                }
            }
        });
        let (plan, attempt) = match planned {
            Some(Ok(p)) => p,
            Some(Err(e)) => {
                self.remember_load(tracks, source, None);
                self.with_cast(|a| a.session.send(Cmd::Pause));
                self.cast_fail(&e);
                return;
            }
            None => return,
        };
        let duration = source.duration;
        // A stream without an end can't be started in the middle.
        let start = if duration > 0.0 {
            start.clamp(0.0, (duration - 1.0).max(0.0))
        } else {
            0.0
        };
        let start = if start < 0.5 { 0.0 } else { start };
        log::info!(
            "cast: {} (attempt {attempt}, from {start:.1} s)",
            plan.summary()
        );
        let (direct, copied) = (plan.direct, plan.video == VideoOut::Copy);
        let link = source.file.is_some().then(|| source.path.clone());
        let id = self.remember_load(tracks, source.clone(), Some((plan, attempt)));
        let from = self.with_cast(|a| {
            let file = link.as_deref().and_then(|l| l.rsplit('/').next());
            a.server.clear_but(file.unwrap_or_default());
            a.paused = paused;
            a.position = start;
            a.pause_set = Some(Instant::now());
            a.playing_at
        });
        self.ui.set_playing(!paused);
        self.ui.set_position(start as f32);
        self.show_cast_state("Loading");
        // A copied picture can only start at a keyframe: find it, on a thread.
        if !direct && copied && source.video.is_some() && start > 0.0 {
            std::thread::spawn(move || {
                let near = convert::keyframe_near(&source, start, from.unwrap_or(0.0));
                let base = near.unwrap_or(start);
                let _ = slint::invoke_from_event_loop(move || {
                    with_app(|app| app.cast_hand_over(id, base, base, paused))
                });
            });
        } else {
            self.cast_hand_over(id, if direct { 0.0 } else { start }, start, paused);
        }
    }

    /// Offer the file planned as load `id`, and tell the device to fetch it.
    /// `base`: where the stream begins in the file; `start`: where to play from.
    fn cast_hand_over(&self, id: u64, base: f64, start: f64, paused: bool) {
        self.with_cast(|a| {
            let Some(l) = a.loaded.as_mut().filter(|l| l.id == id && !l.sent) else {
                return;
            };
            l.sent = true;
            l.base = base;
            l.at = Instant::now();
            let offer = Offer {
                id,
                src: &l.source,
                plan: &l.plan,
                base,
                start,
                paused,
                video: a.video,
            };
            let media = send::offer(&a.server, &offer, &mut a.cues);
            a.session.send(Cmd::Load(Box::new(media)));
        });
    }
}
