//! The window and the player behind it.

mod cast;
mod menus;
mod queue;
mod sponsors;

use std::cell::{Cell, RefCell};
use std::fs::File;
use std::os::fd::IntoRawFd;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use online::Station;
use online::release::{self, Release};
use player_core::refused;
use player_core::{
    EndReason, LoadMode, Player, PlayerConfig, PlayerEvent, Property, Seek, Track, TrackKind,
};
use slint::android::AndroidApp;
use slint::android::android_activity::{MainEvent, PollEvent};
use slint::{
    ComponentHandle, Model, ModelRc, RenderingState, Rgba8Pixel, SharedPixelBuffer, SharedString,
    Timer, TimerMode, VecModel,
};

use crate::gestures::{DOUBLE_TAP, Dial, Move, SKIP, Swipes, Tap, Taps, clock, swipe_span};
use crate::library::{self, Sort};
use crate::lists::Lists;
use crate::menu::{self, Repeat, Sleep};
use crate::platform::{self, Command, Floating, Playback};
use crate::radio::{self, Radio};
use crate::resume::Positions;
use crate::settings::Settings;
use crate::subtitles::{self, SubtitleFiles};
use crate::tracks;
use crate::video::Video;
use crate::videos::Videos;
use crate::ytdl::{self, Outcome, Why};

slint::include_modules!();

use cast::Cast;
use menus::Menu;
use queue::Queue;
use sponsors::Sponsors;

/// The controls leave the picture after this long without a touch.
const HIDE_AFTER: Duration = Duration::from_secs(3);

/// How much mpv loads ahead.
const AHEAD: &str = "64MiB";

/// The file that is open.
#[derive(Default)]
struct Current {
    key: String,
    /// Its number in the list of videos.
    id: Option<i64>,
    /// mpv opened it; until then its events are about the file before.
    started: bool,
    video: bool,
    audio: bool,
    /// For a TV, when it is a file on this phone.
    file: Option<Arc<File>>,
}

/// What comes from the internet.
struct Stream {
    station: Station,
    /// Since when a live stream plays. `None` for what has an end.
    live: Option<Instant>,
    paused: Option<Instant>,
    /// What yt-dlp said when it didn't find a video.
    problem: String,
    /// How often it was tried again since it last played well.
    tries: usize,
    /// The slow way with JavaScript was tried for this one.
    slow: bool,
    /// It has begun to play since it was last opened.
    playing: bool,
    /// The site refused one of its parts; which one isn't known yet.
    refused: bool,
    /// How often it was opened again because of that.
    reopened: u32,
    /// It comes in many pieces, open since then.
    pieces: Option<Instant>,
}

/// The end of the name of this app's file in a release.
#[cfg(target_arch = "x86_64")]
const PACKAGE: &str = "-android-x86_64.apk";
#[cfg(not(target_arch = "x86_64"))]
const PACKAGE: &str = "-android-arm64-v8a.apk";

fn is_allowed_url(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://")
}

/// A part of the online video was refused: see in a moment which one.
fn look_for_missing() {
    slint::Timer::single_shot(refused::SETTLE, || {
        with_app(|app| app.look_what_is_missing());
    });
}

/// Whether this track came from that subtitle file.
fn is_kept(track: &Track, file: &Path) -> bool {
    track.external_file.as_deref().map(Path::new) == Some(file)
}

/// A live stream that broke off is tried again after these seconds.
const TRY_AGAIN: [u64; 7] = [1, 2, 4, 8, 15, 30, 30];
/// While a finger slides along the video, its picture follows this often.
const SLIDE_STEP: Duration = Duration::from_millis(120);
/// What was kept of a live stream that was paused for longer is too old.
const PAUSED_LONG: Duration = Duration::from_secs(8);

struct App {
    android: AndroidApp,
    ui: AppWindow,
    player: Player,
    video: RefCell<Option<Video>>,
    taps: RefCell<Taps>,
    swipes: RefCell<Swipes>,
    /// A swipe to the side: from where, and to where so far.
    sliding: Cell<Option<(f64, f64)>>,
    /// Last shown there while the finger moves.
    slid: Cell<Option<Instant>>,
    /// Chosen by swiping, for the videos until one is closed. `None`: the
    /// phone's own.
    brightness: Cell<Option<f32>>,
    /// Last sent to Android.
    brightness_sent: Cell<Option<f32>>,
    hide_level: Timer,
    single_tap: Timer,
    hide: Timer,
    /// Skips of quick double taps add up in the message on the picture.
    skipped: Cell<f64>,
    skip_message: Timer,
    /// Last sent to Android: keep the screen on, hide the system bars.
    screen: Cell<(bool, bool)>,
    /// The picture went away with the window and mpv has to start it again.
    restart_video: Cell<bool>,
    /// mpv can draw (or never will). Files wait for it: one that starts
    /// before plays without its picture.
    ready: Cell<bool>,
    current: RefCell<Current>,
    positions: Rc<RefCell<Positions>>,
    /// The list on the start screen.
    videos: Rc<Videos>,
    settings: RefCell<Settings>,
    radio: Radio,
    lists: Lists,
    menu: Menu,
    queue: RefCell<Option<Queue>>,
    cast: Cast,
    sponsors: RefCell<Sponsors>,
    /// Of the file that is open, as mpv told them.
    tracks: RefCell<Vec<Track>>,
    decoder: RefCell<String>,
    /// The version of yt-dlp, once it is known.
    ytdl: RefCell<String>,
    /// A newer version of this app.
    new_version: RefCell<Option<Release>>,
    look_again: Timer,
    /// For `ytdl-raw-options`: how yt-dlp runs the JavaScript of YouTube's
    /// pages. It takes many seconds, so only when there is no other way.
    javascript: Option<String>,
    /// The quick way did not work: it is in use.
    slow: Cell<bool>,
    repeat: Cell<Repeat>,
    speed: Cell<f64>,
    /// Places in the lists of menu.rs.
    shape: Cell<usize>,
    turned: Cell<usize>,
    sleep: Cell<Sleep>,
    sleep_at: Cell<Option<Instant>>,
    sleep_timer: Timer,
    stream: RefCell<Option<Stream>>,
    try_again: Timer,
    /// Its turn came while the app was not in front, but it has no sound:
    /// play it when the app is back.
    later: Cell<Option<i64>>,
    /// Last sent to the notification.
    playback: RefCell<Option<Playback>>,
    /// Last sent to Android: may the video float, and its size.
    float: Cell<(bool, (i32, i32))>,
    /// Files with subtitles that were opened for videos.
    files: SubtitleFiles,
    /// The video a subtitle file is being chosen for, and whether it goes on then.
    choosing: RefCell<Option<(String, bool)>>,
    /// `sub-pos` and `sub-scale` last sent to mpv.
    subtitles: Cell<(i32, i32)>,
}

// (It is `const`; clippy misses that in Android's version of the macro.)
#[allow(clippy::missing_const_for_thread_local)]
mod current {
    use super::*;
    thread_local! {
        pub static APP: RefCell<Option<Rc<App>>> = const { RefCell::new(None) };
    }
}
use current::APP;

fn with_app(f: impl FnOnce(&Rc<App>)) {
    // Cloned out, so that `f` may come back here.
    if let Some(app) = APP.with_borrow(|a| a.clone()) {
        f(&app);
    }
}

pub fn with_radio(f: impl FnOnce(&Radio)) {
    with_app(|app| f(&app.radio));
}

pub fn run(android: AndroidApp) -> Result<(), Box<dyn std::error::Error>> {
    slint::android::init_with_event_listener(android.clone(), |event| {
        // The window is gone: the sound goes on. (Not at `Pause`: a small
        // window may still show the video.)
        if let PollEvent::Main(MainEvent::Stop) = event {
            with_app(|app| {
                // (A station may not have answered yet.)
                if !app.current.borrow().audio && app.stream.borrow().is_none() {
                    let _ = app.player.set_pause(true);
                }
                app.positions.borrow_mut().save(true);
            });
        }
    })?;

    let data = android
        .internal_data_path()
        .ok_or("Android gave the app no folder")?;
    if let Err(e) = platform::set_up_fonts(&data) {
        log::warn!("subtitle fonts: {e}");
    }
    platform::give_ffmpeg_the_vm(&android)?;

    let mut config = PlayerConfig::default();
    config
        // Straight to the GPU; by way of memory where that fails.
        .set("hwdec", "mediacodec,mediacodec-copy")
        .set("ao", "audiotrack,aaudio,opensles")
        // Lighter scaling, for phone GPUs.
        .set("profile", "fast")
        .set("network-timeout", "20")
        .set("demuxer-max-bytes", AHEAD)
        .set("demuxer-max-back-bytes", "32MiB");
    let settings = Settings::load(data.join("settings.txt"));
    let certificates = platform::trusted_certificates(&data);
    match &certificates {
        Ok(file) => {
            config.set("tls-ca-file", &file.to_string_lossy());
            config.set("tls-verify", "yes");
        }
        Err(e) => log::error!("no certificates, so no https: {e}"),
    }
    cast::set_up(&android, certificates.as_deref().ok());
    let mut javascript = None;
    match ytdl::set_up(
        &android,
        &data,
        certificates.ok().as_deref(),
        settings.update_ytdl,
    ) {
        Some(program) => {
            let option = format!("ytdl_hook-ytdl_path={}", program.display());
            config.set("ytdl", "yes");
            config.set("script-opts", &option);
            javascript = ytdl::javascript(&program);
            // More than a phone's screen shows only costs data.
            config.set("ytdl-format", &menu::quality(settings.quality));
        }
        None => {
            config.set("ytdl", "no");
        }
    }
    let mut last_pos = -1.0;
    let player = Player::new(&config, move |event| {
        // The position comes with every frame; the seek bar needs less.
        if let PlayerEvent::Property(Property::TimePos(Some(t))) = &event {
            if (*t - last_pos).abs() < 0.2 {
                return;
            }
            last_pos = *t;
        }
        let _ = slint::invoke_from_event_loop(move || with_app(|app| app.on_event(event)));
    })?;

    let ui = AppWindow::new()?;
    let positions = Rc::new(RefCell::new(Positions::load(data.join("resume.tsv"))));
    let videos = Rc::new(Videos::new(
        android.clone(),
        positions.clone(),
        settings.order,
    ));
    ui.set_videos(ModelRc::from(videos.clone()));
    let country = settings.country.clone();
    let radio = Radio::new(android.clone(), data.join("links.tsv"), country);
    ui.set_online_rows(radio.model());
    let lists = Lists::new(data.join("playlists"), videos.clone());
    ui.set_playlist_rows(lists.model());
    let app = Rc::new(App {
        android,
        ui: ui.clone_strong(),
        player,
        video: RefCell::default(),
        taps: RefCell::default(),
        swipes: RefCell::default(),
        sliding: Cell::new(None),
        slid: Cell::new(None),
        brightness: Cell::new(None),
        brightness_sent: Cell::new(None),
        hide_level: Timer::default(),
        single_tap: Timer::default(),
        hide: Timer::default(),
        skipped: Cell::new(0.0),
        skip_message: Timer::default(),
        screen: Cell::new((false, false)),
        restart_video: Cell::new(false),
        ready: Cell::new(false),
        current: RefCell::default(),
        positions,
        videos,
        settings: RefCell::new(settings),
        radio,
        lists,
        menu: Menu::default(),
        queue: RefCell::default(),
        cast: Cast::default(),
        sponsors: RefCell::default(),
        tracks: RefCell::default(),
        decoder: RefCell::default(),
        ytdl: RefCell::default(),
        new_version: RefCell::default(),
        look_again: Timer::default(),
        javascript,
        slow: Cell::new(false),
        repeat: Cell::default(),
        speed: Cell::new(1.0),
        shape: Cell::default(),
        turned: Cell::default(),
        sleep: Cell::default(),
        sleep_at: Cell::default(),
        sleep_timer: Timer::default(),
        stream: RefCell::default(),
        try_again: Timer::default(),
        later: Cell::new(None),
        float: Cell::default(),
        playback: RefCell::default(),
        files: SubtitleFiles::new(data.join("subtitles")),
        choosing: RefCell::default(),
        subtitles: Cell::new((100, 100)),
    });
    APP.set(Some(app.clone()));
    app.connect();
    app.ui.set_country(app.country_name().into());
    app.update_sound();
    app.look_for_new();
    // The app can stay in memory for weeks.
    app.look_again
        .start(TimerMode::Repeated, Duration::from_secs(24 * 3600), || {
            with_app(|app| app.look_for_new())
        });
    list_videos();
    open_playlist();
    let result = ui.run();
    app.positions.borrow_mut().save(true);
    Ok(result?)
}

/// Play what Android handed over: from the list, its file picker or another
/// app. It often comes before the window does; then this is called again once
/// mpv can draw. When the window is gone again only the sound plays.
pub fn play_opened() {
    with_app(|app| {
        if !app.ready.get() && !app.restart_video.get() {
            return;
        }
        let Some(mut opened) = platform::take_opened() else {
            return;
        };
        if opened.fd.is_none() && opened.url.is_empty() {
            // What plays goes on.
            if app.ui.get_loaded() && !app.current.borrow().key.is_empty() {
                app.message("This file can't be opened", 2500);
            } else {
                app.fail("Android did not let the app open this file.");
            }
            return;
        }
        if opened.fd.is_none() && !is_allowed_url(&opened.url) {
            log::warn!("rejected unsupported URL scheme");
            if app.ui.get_loaded() && !app.current.borrow().key.is_empty() {
                app.message("This link can't be opened", 2500);
            } else {
                app.fail("Only web links and local files can be opened.");
            }
            return;
        }
        app.keep_queue(&opened);
        app.close_menu();
        let name = opened.name.clone();
        let station = opened.station.take().or_else(|| {
            opened.fd.is_none().then(|| {
                let known = app.radio.known(&opened.url);
                let mut station = known.unwrap_or_else(|| radio::link(opened.url.clone()));
                if !name.is_empty() {
                    station.name = name;
                }
                station
            })
        });
        if let Some(station) = &station {
            opened.name.clone_from(&station.name);
            // Nothing can be ahead of a live one.
            app.set_speed(1.0);
        }
        app.tracks.take();
        for delay in ["audio-delay", "sub-delay"] {
            let _ = app.player.set_double(delay, 0.0);
        }
        app.try_again.stop();
        app.forget_sponsors();
        app.ui.set_online(station.is_some());
        app.ui.set_live(false);
        app.ui.set_connecting(station.is_some());
        let site = station.as_ref().is_some_and(|s| tracks::needs_ytdl(&s.url));
        app.ui.set_has_picture(station.is_none() || site);
        app.ui.set_picture_ready(false);
        // For a radio station that doesn't answer yt-dlp is of no use.
        let radio = station.as_ref().is_some_and(|s| !s.uuid.is_empty());
        let exclude = format!("ytdl_hook-exclude={}", if radio { "." } else { "" });
        let _ = app
            .player
            .command(&["change-list", "script-opts", "append", &exclude]);
        app.ui.set_song("".into());
        if let Some(s) = &station {
            app.ui.set_station_saved(app.radio.saved(&s.url));
            app.radio.played(s);
        }
        app.stream.replace(station.map(|station| Stream {
            station,
            live: None,
            paused: None,
            problem: String::new(),
            tries: 0,
            slow: app.slow.get(),
            playing: false,
            refused: false,
            reopened: 0,
            pieces: None,
        }));
        app.ui.set_error("".into());
        app.ui.set_video_title(opened.name.as_str().into());
        app.ui.set_position(0.0);
        app.ui.set_duration(0.0);
        app.ui.set_loaded(true);
        let start = {
            let mut positions = app.positions.borrow_mut();
            positions.save(true);
            positions.get(&opened.key)
        };
        let before = app.current.replace(Current {
            id: opened.id.or_else(|| app.videos.find(&opened.key)),
            key: std::mem::take(&mut opened.key),
            file: cast::second_handle(opened.fd.as_ref()),
            ..Default::default()
        });
        app.videos.watched(&before.key);
        app.later.set(None);
        app.show_neighbours();
        // mpv closes the file from here on.
        let url = match opened.fd.take() {
            Some(fd) => format!("fdclose://{}", fd.into_raw_fd()),
            None => std::mem::take(&mut opened.url),
        };
        let there = app.cast_opening(start.unwrap_or(0.0));
        let _ = app.player.set_pause(there);
        let result = match start {
            Some(t) => {
                app.message(&format!("Continued at {}", clock(t)), 2500);
                app.player.load_with(&url, &[("start", &format!("{t:.1}"))])
            }
            None => app.player.load(&url, LoadMode::Replace),
        };
        if let Err(e) = result {
            app.fail(&e.to_string());
        }
        app.touched();
        app.tell_android(true);
    });
}

/// Android listed the phone's videos. Often before the app has started; then
/// this is called again.
pub fn list_videos() {
    with_app(|app| {
        let Some((access, list)) = platform::take_videos() else {
            return;
        };
        app.ui.set_access(access as i32);
        if app.videos.set(list) {
            app.show_folders();
            app.show_neighbours();
            app.lists.refresh();
            app.tell_android(false);
        }
        app.ui.set_listed(true);
    });
}

/// yt-dlp was looked after (ytdl.rs).
pub fn ytdl_looked(why: Why, outcome: Outcome) {
    with_app(|app| {
        match (why, &outcome) {
            (Why::Asked, Outcome::Updated(v)) => app.message(&format!("Updated to {v}"), 3000),
            (Why::Asked, Outcome::Using(_)) => app.message("This is the newest version", 3000),
            (Why::Asked, Outcome::Failed) => {
                app.message("The update did not work. Try again later", 4000)
            }
            (Why::Failed, Outcome::Updated(_)) if !app.ui.get_loaded() => app
                .ui
                .set_error("YouTube support was just updated. Try the video again.".into()),
            _ => {}
        }
        if let Outcome::Using(version) | Outcome::Updated(version) = outcome {
            app.ytdl.replace(version);
        }
        if app.ui.get_menu_open() {
            app.show_menu();
        }
    });
}

/// The answer to [`App::pick_subtitles`]. No name: none was chosen.
pub fn subtitles_picked(name: &str, file: Option<Vec<u8>>) {
    with_app(|app| {
        let Some((key, resume)) = app.choosing.take() else {
            return;
        };
        // Something else plays by now, or nothing.
        if app.current.borrow().key != key {
            return;
        }
        if !name.is_empty() {
            app.open_subtitles(&key, name, file);
        }
        if resume {
            app.play();
        }
    });
}

/// A playlist file was opened. Often before the app has started; then this is
/// called again.
pub fn open_playlist() {
    with_app(|app| {
        if let Some((name, text)) = platform::take_playlist() {
            app.import(&name, &text);
        }
    });
}

pub fn picture_arrived(id: i64, picture: Option<SharedPixelBuffer<Rgba8Pixel>>) {
    with_app(|app| app.videos.picture_arrived(id, picture));
}

pub fn floating(state: Floating) {
    with_app(|app| {
        log::info!("small window: {state:?}");
        app.ui.set_floating(state == Floating::Yes);
        app.close_menu();
        if state == Floating::Closed {
            app.close();
        } else {
            app.touched();
        }
    });
}

/// From the notification, the lock screen, a headset or Android itself.
pub fn command(command: Command) {
    with_app(|app| {
        if !app.ui.get_loaded() {
            return;
        }
        log::info!("asked to {command:?}");
        match command {
            Command::Play => app.play(),
            Command::Pause => app.pause(),
            Command::SeekTo(t) => app.seek_to(t),
            Command::Skip(s) => app.seek_by(s),
            Command::Volume(v) => app.set_cast_volume(v),
            Command::Stop => app.close(),
            Command::Next => app.next(),
            Command::Previous => app.previous(),
        }
    });
}

impl App {
    fn connect(self: &Rc<Self>) {
        let ui = &self.ui;
        ui.on_get_new(|| with_app(|app| app.get_new()));
        ui.on_skip_new(|| with_app(|app| app.skip_new()));
        ui.on_back(|| with_app(|app| app.back()));
        ui.on_open(|| with_app(|app| platform::pick_video(&app.android)));
        ui.on_allow_videos(|| with_app(|app| platform::allow_videos(&app.android)));
        ui.on_open_video(|row| {
            with_app(|app| {
                if let Some(id) = app.videos.id(row as usize) {
                    app.queue.take();
                    platform::open_video(&app.android, id);
                }
            })
        });
        ui.on_choose_folder(|folder| {
            with_app(|app| {
                app.videos
                    .set_folder((!folder.is_empty()).then(|| folder.into()));
                app.ui.set_error("".into());
                app.show_folders();
            })
        });
        ui.on_search(|text, unfinished, place| {
            with_app(|app| {
                let words = app
                    .ui
                    .get_searching()
                    .then(|| library::typed(&text, &unfinished, place as usize));
                app.videos.set_search(words);
            })
        });
        ui.on_show_online(|| with_app(|app| app.radio.opened()));
        ui.on_type_online(|text, unfinished, place| {
            let text = library::typed(&text, &unfinished, place as usize);
            with_app(|app| {
                app.ui.set_error("".into());
                app.radio.typed(text)
            })
        });
        ui.on_open_online(|row| {
            let mut chosen = None;
            with_app(|app| {
                chosen = app.radio.tapped(row as usize);
                if chosen.is_some() {
                    app.queue.take();
                }
            });
            if let Some(station) = chosen {
                platform::set_station(station);
                play_opened();
            }
        });
        ui.on_star_online(|row| with_app(|app| app.radio.star(row as usize)));
        ui.on_star_playing(|| {
            with_app(|app| {
                if let Some(stream) = &*app.stream.borrow() {
                    let saved = app.radio.toggle(&stream.station);
                    app.ui.set_station_saved(saved);
                }
                app.touched();
            })
        });
        ui.on_skip_sponsor(|| with_app(|app| app.skip_sponsor()));
        self.connect_menus();
        ui.on_next(|| with_app(|app| app.next()));
        ui.on_previous(|| with_app(|app| app.previous()));
        ui.on_play_pause(|| with_app(|app| app.play_pause()));
        ui.on_skip(|forward| {
            with_app(|app| {
                app.skip(if forward { SKIP } else { -SKIP });
                app.touched();
            })
        });
        ui.on_seek(|to| {
            with_app(|app| {
                app.seek_to(to as f64);
                app.touched();
            })
        });
        ui.on_tapped(|x| with_app(|app| app.tapped(x)));
        ui.on_pressed(|x, y| {
            with_app(|app| {
                app.sliding.take();
                app.swipes.borrow_mut().pressed((x, y), app.window_size());
            })
        });
        ui.on_released(|done| with_app(|app| app.slid_there(done)));
        ui.on_moved(|x, y| with_app(|app| app.swiped(x, y)));
        ui.on_touched(|| with_app(|app| app.touched()));
        ui.on_clock(|s| clock(s as f64).into());

        let result = ui.window().set_rendering_notifier(|state, _| {
            with_app(|app| app.render(state));
        });
        if let Err(e) = result {
            self.fail(&format!("No video output: {e}"));
        }
    }

    fn show_folders(&self) {
        let folders: Vec<SharedString> = self.videos.folders().iter().map(Into::into).collect();
        self.ui.set_folders(ModelRc::new(VecModel::from(folders)));
        self.ui
            .set_folder(self.videos.folder().unwrap_or_default().into());
    }

    fn change_settings(&self, change: impl FnOnce(&mut Settings)) {
        let mut settings = self.settings.borrow_mut();
        change(&mut settings);
        if let Err(e) = settings.save() {
            log::warn!("could not save the settings: {e}");
        }
    }

    /// Ask GitHub whether a newer version of the app is out. Nothing is
    /// downloaded until the user asks for it.
    fn look_for_new(&self) {
        if !self.settings.borrow().tell_new {
            return;
        }
        let android = self.android.clone();
        std::thread::spawn(move || {
            let this = env!("CARGO_PKG_VERSION");
            let found = platform::fetch(&android, release::LATEST)
                .and_then(|answer| release::newer_with_file(&answer, this, PACKAGE));
            match found {
                Ok(Some(new)) => {
                    log::info!("version {} is out", new.version);
                    let _ = slint::invoke_from_event_loop(move || {
                        with_app(|app| app.found_new(new));
                    });
                }
                Ok(None) => log::info!("this is the newest version"),
                Err(e) => log::info!("can't look for a newer version: {e}"),
            }
        });
    }

    fn found_new(&self, new: Release) {
        let settings = self.settings.borrow();
        // Turned off while it was looking.
        if !settings.tell_new {
            return;
        }
        if settings.skip_version != new.version {
            self.ui.set_new_version(new.version.as_str().into());
        }
        drop(settings);
        self.new_version.replace(Some(new));
        if self.ui.get_menu_open() {
            self.show_menu();
        }
    }

    /// The browser downloads it, and Android installs it when it is tapped.
    fn get_new(&self) {
        if let Some(new) = &*self.new_version.borrow() {
            platform::browse(&self.android, &new.file);
        }
    }

    /// Say no more about this version. It stays in the menu.
    fn skip_new(&self) {
        let version = self.ui.get_new_version().to_string();
        self.ui.set_new_version("".into());
        self.change_settings(|s| s.skip_version = version);
    }

    fn render(&self, state: RenderingState) {
        match state {
            RenderingState::BeforeRendering => {
                let mut video = self.video.borrow_mut();
                if video.is_none() && !self.ready.get() {
                    let created = Video::new(&self.player, || {
                        let _ = slint::invoke_from_event_loop(|| {
                            with_app(|app| app.ui.window().request_redraw())
                        });
                    });
                    match created {
                        Ok(v) => *video = Some(v),
                        Err(e) => log::error!("video output: {e}"),
                    }
                    self.ready.set(true);
                    // Not from in here: mpv may be waiting for this thread.
                    Timer::single_shot(Duration::ZERO, || {
                        with_app(|app| {
                            if app.restart_video.take() {
                                let _ = app.player.set_string("vid", "auto");
                            }
                        });
                        play_opened();
                        with_app(|app| {
                            if let Some(id) = app.later.take() {
                                platform::open_video(&app.android, id);
                            }
                        });
                    });
                }
                let Some(video) = video.as_mut() else { return };
                let size = self.ui.window().size();
                if size.width == 0 || size.height == 0 {
                    return;
                }
                match video.draw((size.width, size.height)) {
                    Ok(Some(image)) => {
                        self.ui.set_picture(image);
                        // The size changed. (Not from in here, as above.)
                        Timer::single_shot(Duration::ZERO, || {
                            with_app(|app| app.place_subtitles())
                        });
                    }
                    Ok(None) => {}
                    Err(e) => log::error!("drawing the video: {e}"),
                }
            }
            RenderingState::AfterRendering => {
                if let Some(video) = &*self.video.borrow() {
                    video.shown();
                }
            }
            // The window goes away with every switch to another app.
            RenderingState::RenderingTeardown => {
                self.ready.set(false);
                self.ui.set_picture(slint::Image::default());
                if self.video.borrow().is_some() {
                    // Before mpv notices by itself: it would give up on a
                    // video without sound.
                    let _ = self.player.command_async(&["set", "vid", "no"]);
                    self.video.take();
                    self.restart_video.set(true);
                }
            }
            _ => {}
        }
    }

    fn on_event(&self, event: PlayerEvent) {
        let ui = &self.ui;
        let casting = self.casting();
        match event {
            PlayerEvent::Property(p) => match p {
                // What plays on a TV says this itself.
                Property::TimePos(_) | Property::PausedForCache(_) if casting => {}
                // The finger says where.
                Property::TimePos(_) if self.sliding.get().is_some() => {}
                Property::Duration(None) if casting => {}
                Property::TimePos(t) => {
                    let t = t.unwrap_or(0.0);
                    ui.set_position(t as f32);
                    let current = self.current.borrow();
                    if current.started && t > 0.0 {
                        let mut positions = self.positions.borrow_mut();
                        let duration = ui.get_duration() as f64;
                        positions.playing(&current.key, t, duration, current.video);
                        positions.save(false);
                    }
                    drop(current);
                    self.look_for_sponsors(t);
                }
                Property::Duration(d) => {
                    // That of a live stream is only how much of it is here.
                    if !ui.get_live() {
                        ui.set_duration(d.unwrap_or(0.0) as f32);
                    }
                    self.tell_android(false);
                }
                Property::Pause(paused) => {
                    if let Some(stream) = &mut *self.stream.borrow_mut() {
                        stream.paused = paused.then(Instant::now);
                    }
                    if casting {
                        return;
                    }
                    ui.set_playing(!paused);
                    self.touched();
                    if paused {
                        self.positions.borrow_mut().save(true);
                    }
                    self.tell_android(false);
                }
                Property::Tracks(tracks) => {
                    self.look_at_tracks(tracks);
                    self.update_float();
                }
                Property::MediaTitle(Some(title)) => self.heard_title(&title),
                Property::Metadata(tags) => self.heard_from_station(&tags),
                Property::PausedForCache(waiting) => ui.set_waiting(waiting),
                Property::HwDecoder(name) => {
                    log::info!("decoder: {}", name.as_deref().unwrap_or("software"));
                    let name = match name.as_deref() {
                        Some("mediacodec") => "In the phone's video chip",
                        Some(_) => "In the phone's video chip, by way of memory",
                        None => "In software",
                    };
                    self.decoder.replace(name.into());
                }
                _ => {}
            },
            PlayerEvent::FileLoaded => {
                log::info!("file loaded");
                self.current.borrow_mut().started = true;
                ui.set_connecting(false);
                self.look_if_live();
                self.look_if_in_pieces();
                self.add_subtitles();
                self.cast_opened();
                self.ask_about_sponsors();
            }
            // Started, or a seek is done: the notification counts from here.
            PlayerEvent::PlaybackRestart => {
                ui.set_picture_ready(true);
                if casting {
                    self.cast_known();
                    return;
                }
                self.worked();
                self.tell_android(true);
                if self.current.borrow().started
                    && let Some(stream) = &mut *self.stream.borrow_mut()
                {
                    stream.playing = true;
                    if stream.refused {
                        look_for_missing();
                    }
                }
            }
            PlayerEvent::UnfinishedRecording => self.message(
                "This livestream has just ended, and the site is still preparing the \
                 recording. It may not play well yet: try again later.",
                6000,
            ),
            PlayerEvent::EndFile { reason, error } => {
                if matches!(reason, EndReason::Error | EndReason::Eof) && self.cast_lost() {
                    log::info!("cast: closed here: {}", error.unwrap_or_default());
                    return;
                }
                if reason == EndReason::Error
                    && (self.slow_way() || self.all_refused(error.as_deref()))
                {
                    return;
                }
                // Sites change: maybe a newer yt-dlp finds the video.
                let asked_ytdl = |s: &Stream| !s.problem.is_empty();
                if reason == EndReason::Error
                    && self.settings.borrow().update_ytdl
                    && self.stream.borrow().as_ref().is_some_and(asked_ytdl)
                {
                    ytdl::look(Why::Failed);
                }
                match reason {
                    EndReason::Error | EndReason::Eof if self.broke_off() => {}
                    // A file of the phone's: most likely it has no sound, and it
                    // plays when there is a window. (Online ones play their sound.)
                    EndReason::Error
                        if self.restart_video.get() && self.stream.borrow().is_none() =>
                    {
                        let id = self.current.borrow().id;
                        self.closed();
                        self.later.set(id);
                    }
                    EndReason::Error if self.skip_broken() => {}
                    EndReason::Error if self.stream.borrow().is_some() => {
                        log::warn!("{}", error.unwrap_or_default());
                        let name = self.ui.get_video_title();
                        let problem = match &*self.stream.borrow() {
                            Some(stream) => tracks::ytdl_problem(&stream.problem),
                            None => None,
                        };
                        self.fail(&if let Some(problem) = problem {
                        problem.into()
                    } else {
                        format!("“{name}” can't be played. Check the connection, or try again later.")
                    });
                    }
                    EndReason::Error => self.fail(&match error {
                        Some(e) => format!("This file can't be played: {e}."),
                        None => "This file can't be played.".into(),
                    }),
                    // It ended for want of a piece, and is on its way again.
                    EndReason::Eof
                        if self.stream.borrow().is_some() && !self.current.borrow().started => {}
                    EndReason::Eof => self.ended(),
                    _ => {}
                }
            }
            PlayerEvent::Log {
                level,
                prefix,
                text,
            } => {
                if refused::is_piece_note(&prefix, &text) {
                    return;
                }
                log::warn!("mpv {level} [{prefix}] {}", text.trim_end());
                if prefix == "ytdl_hook"
                    && let Some(stream) = &mut *self.stream.borrow_mut()
                {
                    stream.problem.push_str(&text);
                }
                if refused::is_refusal(&prefix, &text)
                    && !self.piece_refused()
                    && let Some(stream) = &mut *self.stream.borrow_mut()
                {
                    stream.refused = true;
                    // While it still opens, PlaybackRestart does this.
                    if stream.playing {
                        look_for_missing();
                    }
                }
            }
            _ => {}
        }
    }

    /// A radio station says what it plays, and its name.
    fn heard_from_station(&self, tags: &[(String, String)]) {
        let mut borrowed = self.stream.borrow_mut();
        let Some(stream) = &mut *borrowed else {
            return;
        };
        let tag = |name: &str| {
            let tag = tags.iter().find(|(n, _)| n.eq_ignore_ascii_case(name));
            tag.map(|(_, v)| v.trim()).unwrap_or_default()
        };
        let station = &mut stream.station;
        let name = tag("icy-name");
        if !name.is_empty() && station.name == online::name_from_url(&station.url) {
            name.clone_into(&mut station.name);
            self.radio.rename(&station.url, name);
            self.ui.set_video_title(name.into());
        }
        // Others look at it too.
        drop(borrowed);
        self.ui.set_song(tag("icy-title").into());
        self.tell_android(false);
    }

    /// yt-dlp found out what a video is called.
    fn heard_title(&self, title: &str) {
        {
            let mut stream = self.stream.borrow_mut();
            let Some(stream) = &mut *stream else { return };
            let station = &mut stream.station;
            let unnamed = station.name == online::name_from_url(&station.url);
            if !unnamed || !tracks::needs_ytdl(&station.url) || station.url.contains(title) {
                return;
            }
            title.clone_into(&mut station.name);
            self.radio.rename(&station.url, title);
        }
        self.ui.set_video_title(title.into());
        self.tell_android(false);
    }

    /// Live streams have no size, and only what was loaded of them can be
    /// played again. (HLS: the size is that of its list of parts.)
    fn look_if_live(&self) {
        if self.stream.borrow().is_none() {
            return;
        }
        let is = |name| self.player.get_string(name).is_some_and(|v| v == "yes");
        let parts = self.player.get_string("file-format");
        let endless = self.player.get_double("file-size").is_none()
            || parts.is_some_and(|f| f.contains("hls"));
        let live = endless && (is("partially-seekable") || !is("seekable"));
        if let Some(stream) = &mut *self.stream.borrow_mut() {
            stream.live = live.then(Instant::now);
        }
        self.ui.set_live(live);
        if live {
            self.ui.set_duration(0.0);
        }
        self.tell_android(false);
    }

    /// Whether what ended is a live stream that should still be there. Then it
    /// is tried again.
    fn broke_off(&self) -> bool {
        let mut stream = self.stream.borrow_mut();
        let Some(stream) = &mut *stream else {
            return false;
        };
        match stream.live.take() {
            Some(since) if since.elapsed() > Duration::from_secs(20) => stream.tries = 0,
            None if stream.tries == 0 => return false,
            _ => {}
        }
        let Some(&wait) = TRY_AGAIN.get(stream.tries) else {
            return false;
        };
        stream.tries += 1;
        log::info!("the stream broke off; again in {wait} s");
        self.ui.set_connecting(true);
        self.try_again
            .start(TimerMode::SingleShot, Duration::from_secs(wait), || {
                with_app(|app| app.connect_again())
            });
        true
    }

    /// The quick way to a YouTube video did not work. True when it is tried
    /// again with JavaScript. That stays in use as long as it helps.
    fn slow_way(&self) -> bool {
        let Some(option) = &self.javascript else {
            return false;
        };
        let started = self.current.borrow().started;
        let url = match &mut *self.stream.borrow_mut() {
            Some(s) if !started && online::javascript::may_help(&s.station.url, &s.problem) => {
                if s.slow {
                    // It did not help either.
                    self.use_javascript("");
                    return false;
                }
                s.slow = true;
                s.problem.clear();
                s.station.url.clone()
            }
            _ => return false,
        };
        log::info!("the quick way did not work; again with JavaScript");
        self.use_javascript(option);
        self.message("Trying another way. This can take a while…", 6000);
        let start = self.positions.borrow().get(&self.current.borrow().key);
        let result = match start {
            Some(t) => self
                .player
                .load_with(&url, &[("start", &format!("{t:.1}"))]),
            None => self.player.load(&url, LoadMode::Replace),
        };
        if let Err(e) = result {
            self.fail(&e.to_string());
        }
        true
    }

    /// Nothing of an online video could be played. True when it is opened
    /// again, because the site refused it.
    fn all_refused(&self, error: Option<&str>) -> bool {
        // Without a window a video that has no sound ends the same way.
        let refused = |s: &Stream| s.refused || !self.restart_video.get();
        if !refused::nothing_played(error) || !self.stream.borrow().as_ref().is_some_and(refused) {
            return false;
        }
        let start = self.positions.borrow().get(&self.current.borrow().key);
        self.open_again("video", start)
    }

    /// The site refused a part of the online video that plays: open it again
    /// when that is its sound or its picture.
    fn look_what_is_missing(&self) {
        match &mut *self.stream.borrow_mut() {
            Some(s) if s.refused && s.playing => s.refused = false,
            _ => return,
        }
        // The TV gets its own.
        if self.casting() {
            return;
        }
        let Some(what) = refused::missing(&self.player) else {
            return;
        };
        let at = self.player.get_double("time-pos").filter(|t| *t > 1.0);
        if !self.open_again(what, at) {
            log::warn!("the site keeps refusing the {what}");
            let text = format!("The site doesn't send the {what} of this video. Try again later");
            self.message(&text, 6000);
        }
    }

    fn look_if_in_pieces(&self) {
        if let Some(stream) = &mut *self.stream.borrow_mut() {
            stream.pieces = refused::in_pieces(&self.player).then(Instant::now);
        }
    }

    /// A video in many pieces was refused one, and so will be the others:
    /// open it again. False when it isn't such a video.
    fn piece_refused(&self) -> bool {
        // The TV gets its own.
        if self.casting() {
            return false;
        }
        match &mut *self.stream.borrow_mut() {
            Some(s) => match s.pieces.take() {
                Some(since) if since.elapsed() > refused::LASTED => s.reopened = 0,
                Some(_) => {}
                None => return false,
            },
            None => return false,
        }
        // It may have ended by now, without the pieces that follow.
        let at = self
            .player
            .get_double("time-pos")
            .unwrap_or_else(|| self.ui.get_position().into());
        if !self.open_up_to(
            refused::MAX_TRIES_PIECES,
            "rest",
            Some(at).filter(|t| *t > 1.0),
        ) {
            log::warn!("the site keeps refusing the pieces");
            // All the pieces that are left would be asked for.
            let _ = self.player.stop();
            if !self.skip_broken() {
                self.fail("The site stopped sending this video. Try again later.");
            }
        }
        true
    }

    /// Open an online video again, for new addresses. False when that was done
    /// often enough.
    fn open_again(&self, refused: &str, start: Option<f64>) -> bool {
        self.open_up_to(refused::MAX_TRIES, refused, start)
    }

    fn open_up_to(&self, most: u32, refused: &str, start: Option<f64>) -> bool {
        let url = match &mut *self.stream.borrow_mut() {
            Some(s) if s.reopened < most => {
                s.reopened += 1;
                s.refused = false;
                s.playing = false;
                s.station.url.clone()
            }
            _ => return false,
        };
        log::warn!("the site refused the {refused}: opening the link again");
        self.message(
            &format!("The site refused the {refused}. Opening it again…"),
            4000,
        );
        self.ui.set_connecting(true);
        self.current.borrow_mut().started = false;
        let result = match start {
            Some(t) => self
                .player
                .load_with(&url, &[("start", &format!("{t:.1}"))]),
            None => self.player.load(&url, LoadMode::Replace),
        };
        if let Err(e) = result {
            self.fail(&e.to_string());
        }
        true
    }

    /// `option` is empty for the quick way.
    fn use_javascript(&self, option: &str) {
        self.slow.set(!option.is_empty());
        if let Err(e) = self.player.set_string("ytdl-raw-options", option) {
            log::warn!("ytdl-raw-options: {e}");
        }
    }

    fn connect_again(&self) {
        self.try_again.stop();
        let url = match &mut *self.stream.borrow_mut() {
            Some(stream) => {
                stream.live = None;
                stream.playing = false;
                stream.refused = false;
                stream.station.url.clone()
            }
            None => return,
        };
        self.ui.set_connecting(true);
        self.current.borrow_mut().started = false;
        if let Err(e) = self.player.load(&url, LoadMode::Replace) {
            self.fail(&e.to_string());
        }
    }

    /// Go on after a pause. A live stream goes on with what is sent now.
    fn play(&self) {
        if self.cast_pause(false) {
            return;
        }
        let old = self.stream.borrow().as_ref().is_some_and(|s| {
            s.live.is_some() && s.paused.is_some_and(|t| t.elapsed() > PAUSED_LONG)
        });
        if old {
            self.connect_again();
        }
        let _ = self.player.set_pause(false);
    }

    fn pause(&self) {
        if !self.cast_pause(true) {
            let _ = self.player.set_pause(true);
        }
    }

    fn seek_to(&self, seconds: f64) {
        if !self.cast_seek(seconds) {
            let _ = self.player.seek(Seek::Absolute(seconds));
        }
    }

    fn seek_by(&self, seconds: f64) {
        if !self.cast_seek_by(seconds) {
            let _ = self.player.seek(Seek::Relative(seconds));
        }
    }

    fn fail(&self, message: &str) {
        log::error!("{message}");
        self.closed();
        self.ui.set_error(message.into());
    }

    fn close(&self) {
        let _ = self.player.stop();
        self.closed();
    }

    /// Nothing is open any more.
    fn closed(&self) {
        self.end_session();
        self.forget_sponsors();
        self.brightness.set(None);
        self.try_again.stop();
        self.stream.take();
        self.queue.take();
        self.close_menu();
        self.ui.set_message("".into());
        if self.sleep.get() == Sleep::AtEnd {
            self.sleep.set(Sleep::Off);
        }
        if self.turned.replace(0) != 0 {
            platform::turn(&self.android, 0);
        }
        self.ui.set_connecting(false);
        self.radio.opened_again();
        let closed = self.current.take();
        self.positions.borrow_mut().save(true);
        self.videos.watched(&closed.key);
        self.ui.set_loaded(false);
        self.ui.set_picture_ready(false);
        self.touched();
        self.tell_android(false);
    }

    /// As for music: the song, and who plays it.
    fn title(&self) -> (SharedString, SharedString) {
        let song = self.ui.get_song();
        let name = self.ui.get_video_title();
        if song.is_empty() {
            (name, SharedString::default())
        } else {
            (song, name)
        }
    }

    /// Tell the notification and the lock screen. The position goes along when
    /// something else changed, or with `moved`.
    fn tell_android(&self, moved: bool) {
        self.update_float();
        let ui = &self.ui;
        let online = ui.get_online();
        let (title, from) = self.title();
        let now = Playback {
            open: ui.get_loaded(),
            playing: ui.get_playing(),
            duration: ui.get_duration() as f64,
            title: title.into(),
            from: from.into(),
            online,
            live: ui.get_live(),
            next: ui.get_has_next(),
            previous: ui.get_has_previous(),
            speed: self.speed.get(),
            away: self.cast_device().filter(|_| self.casting()),
            volume: self.cast_volume().unwrap_or(0.0),
        };
        let mut last = self.playback.borrow_mut();
        let was_open = last.as_ref().is_some_and(|l| l.open);
        if !(now.open || was_open) || (!moved && last.as_ref() == Some(&now)) {
            return;
        }
        // The seek bar's is up to 0.2 s old, and older right after a seek.
        let position = self
            .cast_position()
            .or_else(|| self.player.get_double("time-pos"))
            .unwrap_or(ui.get_position() as f64);
        platform::set_playback(&self.android, &now, position);
        *last = Some(now);
    }

    /// Only a video that plays stays in a small window when the app is left.
    fn update_float(&self) {
        let allowed = self.settings.borrow().float
            && self.ui.get_loaded()
            && self.ui.get_playing()
            && !self.casting()
            && {
                // Until the file is open: most have one.
                let current = self.current.borrow();
                current.video || (!current.started && self.stream.borrow().is_none())
            };
        let side = |name| self.player.get_double(name).unwrap_or(0.0) as i32;
        let size = match (side("video-out-params/dw"), side("video-out-params/dh")) {
            (w, h) if w > 0 && h > 0 => (w, h),
            // Between two videos: as it was.
            _ => self.float.get().1,
        };
        let want = (allowed, size);
        if self.float.replace(want) != want {
            platform::set_floating(&self.android, allowed, size);
        }
    }

    fn look_at_tracks(&self, all: Vec<Track>) {
        let mut current = self.current.borrow_mut();
        current.video = all
            .iter()
            .any(|t| t.kind == TrackKind::Video && !t.albumart);
        current.audio = all.iter().any(|t| t.kind == TrackKind::Audio);
        // (There are none between two files.)
        if !all.is_empty() {
            self.ui
                .set_has_picture(all.iter().any(|t| t.kind == TrackKind::Video));
        }
        drop(current);
        self.tracks.replace(all);
        // It may list them now.
        if self.ui.get_menu_open() {
            self.show_menu();
        }
    }

    /// `id` 0: none.
    fn choose(&self, kind: TrackKind, id: i32) {
        if let Err(e) = self
            .player
            .select_track(kind, (id != 0).then_some(id.into()))
        {
            log::warn!("{e}");
        }
    }

    /// The video waits while the user looks for the file.
    fn pick_subtitles(&self) {
        let playing = self.ui.get_playing();
        let key = self.current.borrow().key.clone();
        self.choosing.replace(Some((key, playing)));
        self.pause();
        platform::pick_subtitles(&self.android);
    }

    fn open_subtitles(&self, key: &str, name: &str, file: Option<Vec<u8>>) {
        let Some(file) = file else {
            self.message("This file can't be opened", 2500);
            return;
        };
        if subtitles::is_zip(&file) {
            self.message("This is a zip file. Unpack it first", 3500);
            return;
        }
        let kept = match self.files.write(key, name, &file) {
            Ok(kept) => kept,
            Err(e) => {
                log::error!("subtitles: {e}");
                self.message("The subtitles could not be saved", 2500);
                return;
            }
        };
        // Opened again, maybe changed: mpv would go on with the old one.
        for track in self.tracks.borrow().iter() {
            if is_kept(track, &kept) {
                let _ = self.player.command(&["sub-remove", &track.id.to_string()]);
            }
        }
        match self.player.add_subtitle(&kept.to_string_lossy()) {
            Ok(()) => {
                self.files.keep(key, &kept);
                self.message("Subtitles added", 2000);
            }
            Err(e) => {
                log::warn!("subtitles: {e}");
                let _ = std::fs::remove_file(&kept);
                self.message("There are no subtitles in this file", 3000);
            }
        }
    }

    /// The file that was opened for this video before.
    fn add_subtitles(&self) {
        let Some((file, on)) = self.files.get(&self.current.borrow().key) else {
            return;
        };
        let how = if on { "select" } else { "auto" };
        if let Err(e) = self
            .player
            .command(&["sub-add", &file.to_string_lossy(), how])
        {
            log::warn!("subtitles: {e}");
        }
    }

    /// Whether the video starts with those of the file next time. `id` as in
    /// [`Self::choose`].
    fn remember_subtitles(&self, id: i32) {
        let key = &self.current.borrow().key;
        if let Some((file, _)) = self.files.get(key) {
            let tracks = self.tracks.borrow();
            let chosen = tracks
                .iter()
                .any(|t| t.id == i64::from(id) && is_kept(t, &file));
            self.files.set_on(key, chosen);
        }
    }

    /// Subtitles stay above the controls while those are there. Upright, where
    /// the window is much higher than the picture, they would be huge.
    fn place_subtitles(&self) {
        let size = self.ui.window().size();
        if size.width == 0 || size.height == 0 {
            return;
        }
        let height = size.height as f32 / self.ui.window().scale_factor();
        let pos = if self.ui.get_loaded() && self.ui.get_controls() {
            100 - (self.ui.get_controls_height() / height * 100.0).ceil() as i32
        } else {
            100
        };
        let scale = if size.width < size.height { 65 } else { 100 };
        let scale = scale * self.settings.borrow().subtitle_size / 100;
        let want = (pos.clamp(0, 100), scale);
        if self.subtitles.replace(want) != want {
            let _ = self.player.set_string("sub-pos", &want.0.to_string());
            let _ = self.player.set_double("sub-scale", want.1 as f64 / 100.0);
        }
    }

    /// A short message over the picture.
    fn message(&self, text: &str, ms: u64) {
        self.ui.set_message(text.into());
        self.skip_message
            .start(TimerMode::SingleShot, Duration::from_millis(ms), || {
                with_app(|app| {
                    app.skipped.set(0.0);
                    app.ui.set_message("".into());
                })
            });
    }

    /// Android's Back: from the video to the start screen, from there out of
    /// the app. It stays in memory, as Android's own apps do.
    fn back(&self) {
        if self.ui.get_naming() {
            self.ui.invoke_stop_naming();
        } else if self.ui.get_menu_open() {
            self.menu_back();
        } else if self.ui.get_loaded() {
            self.close();
        } else if self.ui.get_searching() {
            self.ui.invoke_stop_searching();
        } else if self.ui.get_tab() == 2 {
            if self.lists.open().is_some() {
                self.show_playlist(None);
            } else {
                self.ui.invoke_show_tab(0);
            }
        } else if self.ui.get_tab() == 1 {
            self.ui.invoke_leave_online();
        } else {
            platform::leave(&self.android);
        }
    }

    fn play_pause(&self) {
        if self.ui.get_playing() {
            self.pause();
        } else {
            self.play();
        }
    }

    fn skip(&self, seconds: f64) {
        self.seek_by(seconds);
        let total = match self.skipped.get() {
            t if t * seconds > 0.0 => t + seconds,
            _ => seconds,
        };
        self.skipped.set(total);
        self.message(&format!("{total:+.0} s"), 700);
    }

    /// In Slint's pixels.
    fn window_size(&self) -> (f32, f32) {
        let window = self.ui.window();
        let size = window.size().to_logical(window.scale_factor());
        (size.width, size.height)
    }

    /// Left or right: to another place in the video. Nothing in live ones.
    fn slide(&self, way: f32) {
        let duration = f64::from(self.ui.get_duration());
        if duration <= 0.0 || self.ui.get_live() || !self.current.borrow().started {
            return;
        }
        let from = match self.sliding.get() {
            Some((from, _)) => from,
            None => f64::from(self.ui.get_position()),
        };
        let to = from + f64::from(way) * swipe_span(duration);
        let to = to.clamp(0.0, (duration - 1.0).max(0.0));
        self.sliding.set(Some((from, to)));
        self.ui.set_position(to as f32);
        let by = to - from;
        let sign = if by < 0.0 { '−' } else { '+' };
        self.message(&format!("{}  ({sign}{})", clock(to), clock(by.abs())), 900);
        // The phone's own videos show the place while the finger moves.
        let last = self.slid.get();
        if !self.casting()
            && self.stream.borrow().is_none()
            && last.is_none_or(|t| t.elapsed() > SLIDE_STEP)
        {
            self.slid.set(Some(Instant::now()));
            let _ = self.player.seek(Seek::Near(to));
        }
    }

    /// The finger is gone. Not `done`: Android took the swipe for itself.
    fn slid_there(&self, done: bool) {
        let Some((from, to)) = self.sliding.take() else {
            return;
        };
        self.slid.take();
        self.seek_to(if done { to } else { from });
        if self.ui.get_controls() {
            self.touched();
        }
    }

    /// Up or down on the left: brightness, on the right: the phone's volume.
    fn swiped(&self, x: f32, y: f32) {
        if !self.ui.get_loaded() {
            return;
        }
        let change =
            self.swipes
                .borrow_mut()
                .moved((x, y), self.window_size(), |dial| match dial {
                    Dial::Brightness => self
                        .brightness
                        .get()
                        .unwrap_or_else(|| platform::phone_brightness(&self.android)),
                    Dial::Volume => match self.cast_volume() {
                        Some(volume) => volume as f32,
                        None => platform::volume(&self.android),
                    },
                });
        let (dial, level) = match change {
            Some(Move::Level(dial, level)) => (dial, level),
            Some(Move::Along(way)) => return self.slide(way),
            None => return,
        };
        let level = match dial {
            Dial::Brightness => {
                self.brightness.set(Some(level));
                self.update_brightness();
                level
            }
            Dial::Volume if self.casting() => {
                self.set_cast_volume(level.into());
                level
            }
            Dial::Volume => platform::set_volume(&self.android, level),
        };
        self.ui.set_level_brightness(dial == Dial::Brightness);
        self.ui.set_level(level);
        self.ui.set_level_shown(true);
        self.hide_level
            .start(TimerMode::SingleShot, Duration::from_millis(900), || {
                with_app(|app| app.ui.set_level_shown(false))
            });
    }

    /// The list and the other apps keep the phone's own brightness.
    fn update_brightness(&self) {
        let video = self.ui.get_loaded() && !self.ui.get_floating();
        let want = self.brightness.get().filter(|_| video);
        if self.brightness_sent.replace(want) != want {
            platform::set_brightness(&self.android, want);
        }
    }

    fn tapped(&self, x: f32) {
        if !self.ui.get_loaded() || self.swipes.borrow().swiping() {
            return;
        }
        match self.taps.borrow_mut().tap(x, Instant::now()) {
            Tap::First => self
                .single_tap
                .start(TimerMode::SingleShot, DOUBLE_TAP, || {
                    with_app(|app| {
                        if app.ui.get_controls() {
                            app.hide_controls();
                        } else {
                            app.touched();
                        }
                    })
                }),
            Tap::Skip(seconds) => {
                self.single_tap.stop();
                self.skip(seconds);
            }
            Tap::PlayPause => {
                self.single_tap.stop();
                self.play_pause();
            }
        }
    }

    /// Show the controls, and hide them again later while a video plays.
    fn touched(&self) {
        // A small window has no room for them; Android shows its own.
        self.ui.set_controls(!self.ui.get_floating());
        self.hide.start(TimerMode::SingleShot, HIDE_AFTER, || {
            with_app(|app| {
                if app.ui.get_playing() && !app.ui.get_seeking() && !app.ui.get_menu_open() {
                    app.hide_controls();
                }
            })
        });
        self.update_screen();
    }

    fn hide_controls(&self) {
        // Without a picture there is nothing to uncover.
        if self.ui.get_loaded() && self.ui.get_has_picture() && !self.casting() {
            self.ui.set_controls(false);
            self.update_screen();
        }
    }

    fn update_screen(&self) {
        self.place_subtitles();
        self.update_brightness();
        let loaded = self.ui.get_loaded();
        let want = (
            loaded && self.ui.get_playing() && self.ui.get_has_picture() && !self.casting(),
            loaded && !self.ui.get_controls(),
        );
        if self.screen.replace(want) != want {
            platform::set_screen(&self.android, want.0, want.1);
        }
    }
}
