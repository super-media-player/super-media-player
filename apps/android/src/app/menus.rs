//! The menus at the bottom of the screen: what is in them, and what a tap on a
//! line does.

use casting::discovery::Device;
use online::playlist::Entry;

use super::*;
use crate::menu::{
    self, CAST_QUALITIES, QUALITIES, SHAPES, SOUNDS, SPEEDS, SPONSOR_KINDS, SPONSOR_SKIPS,
};

const PAGE: &str = "https://github.com/super-media-player/super-media-player";

#[derive(Clone)]
pub(super) enum Page {
    /// Of the start screens.
    Main,
    /// Of what plays.
    Player,
    Sort,
    Settings,
    Sponsors,
    /// TVs and speakers.
    Cast,
    CastQuality,
    About,
    Country,
    Speed,
    Shape,
    Sound,
    Sleep,
    Repeat,
    Turn,
    Tracks,
    Information,
    Station(Station),
    /// The video with this number.
    Video(i64),
    /// Into which playlist?
    AddTo(Entry),
    /// The playlist with this name.
    Playlist(String),
    Delete(String),
    /// This line of the open playlist.
    Line(usize),
}

#[derive(Clone)]
enum Do {
    Nothing,
    Show(Page),
    OpenFile,
    OpenPlaylist,
    NewPlaylist(Option<Entry>),
    Rename(String),
    Delete(String),
    AddTo(String, Entry),
    SharePlaylist(String),
    ShareStation(Station),
    ShareVideo(i64),
    FromStart(i64),
    Star(Station),
    Move(usize, isize),
    TakeOut(usize),
    Sort(Sort),
    PlayNext(bool),
    Float(bool),
    Sponsors(&'static str),
    SponsorKinds(&'static str),
    CastTo(Device),
    CastSearch,
    CastAddress,
    CastStop,
    CastQuality(&'static str),
    Quality(u32),
    UpdateYtdl(bool),
    LookForYtdl,
    TellNew(bool),
    GetNew,
    Country(Option<String>),
    Speed(f64),
    Shape(usize),
    Sound(usize),
    Sleep(Sleep),
    Repeat(Repeat),
    Turn(usize),
    Audio(i32),
    Subtitles(i32),
    OpenSubtitles,
    Browse,
    // With - and +.
    AudioDelay,
    SubtitleDelay,
    SubtitleSize,
}

#[derive(Default)]
pub(super) struct Menu {
    /// The last one is shown; Back goes to the one before.
    pages: RefCell<Vec<Page>>,
    lines: RefCell<Vec<Do>>,
    /// Typed to find a line.
    find: RefCell<String>,
    model: Rc<VecModel<MenuItem>>,
    /// The playlist to rename, or what to put into a new one.
    naming: RefCell<Naming>,
    name: RefCell<String>,
}

#[derive(Default)]
struct Naming {
    rename: Option<String>,
    add: Option<Entry>,
    /// No playlist: the address of a TV.
    address: bool,
}

/// The lines of a page while they are put together.
#[derive(Default)]
struct Lines(Vec<(MenuItem, Do)>);

impl Lines {
    fn line(&mut self, kind: i32, label: &str, value: &str, act: Do) -> &mut MenuItem {
        let item = MenuItem {
            kind,
            label: label.into(),
            value: value.into(),
            selected: false,
        };
        self.0.push((item, act));
        &mut self.0.last_mut().unwrap().0
    }

    fn heading(&mut self, label: &str) {
        self.line(0, label, "", Do::Nothing);
    }

    fn act(&mut self, label: &str, act: Do) {
        self.line(1, label, "", act);
    }

    /// Leads to a page; `value` is what is chosen there now.
    fn page(&mut self, label: &str, value: &str, page: Page) {
        self.line(1, label, value, Do::Show(page));
    }

    fn choice(&mut self, label: &str, selected: bool, act: Do) {
        self.line(2, label, "", act).selected = selected;
    }

    fn step(&mut self, label: &str, value: &str, act: Do) {
        self.line(3, label, value, act);
    }

    fn text(&mut self, label: &str, value: &str) {
        self.line(4, label, value, Do::Nothing);
    }
}

impl App {
    pub(super) fn connect_menus(&self) {
        let ui = &self.ui;
        ui.set_menu_items(self.menu.model.clone().into());
        ui.on_open_menu(|| {
            with_app(|app| {
                app.open_menu(if app.ui.get_loaded() {
                    Page::Player
                } else {
                    match app.lists.open() {
                        Some(name) if app.ui.get_tab() == 2 => Page::Playlist(name),
                        _ => Page::Main,
                    }
                })
            })
        });
        ui.on_open_cast(|| with_app(|app| app.open_menu(Page::Cast)));
        ui.on_open_tracks(|| with_app(|app| app.open_menu(Page::Tracks)));
        ui.on_choose_country(|| with_app(|app| app.open_menu(Page::Country)));
        ui.on_menu_for_video(|row| {
            with_app(|app| {
                if let Some(id) = app.videos.id(row as usize) {
                    app.open_menu(Page::Video(id));
                }
            })
        });
        ui.on_menu_for_online(|row| {
            with_app(|app| {
                if let Some(station) = app.radio.station(row as usize) {
                    app.open_menu(Page::Station(station));
                }
            })
        });
        ui.on_menu_for_playlist_row(|row| {
            with_app(|app| {
                let row = row as usize;
                match app.lists.open() {
                    Some(_) => app.open_menu(Page::Line(row)),
                    None => {
                        if let Some(name) = app.lists.name(row) {
                            app.open_menu(Page::Playlist(name));
                        }
                    }
                }
            })
        });
        ui.on_close_menu(|| with_app(|app| app.close_menu()));
        ui.on_menu_chosen(|line| with_app(|app| app.menu_chosen(line as usize)));
        ui.on_menu_step(|line, more| with_app(|app| app.menu_step(line as usize, more)));
        ui.on_menu_find(|text, unfinished, place| {
            with_app(|app| {
                let text = library::typed(&text, &unfinished, place as usize);
                app.menu.find.replace(text);
                app.show_menu();
            })
        });

        ui.on_show_playlists(|| with_app(|app| app.lists.refresh()));
        ui.on_open_playlist_row(|row| {
            with_app(|app| {
                let row = row as usize;
                if app.lists.open().is_some() {
                    app.play_list(Some(row), false);
                } else if let Some(name) = app.lists.name(row) {
                    app.show_playlist(Some(name));
                }
            })
        });
        ui.on_new_playlist(|| with_app(|app| app.new_playlist(None)));
        ui.on_play_playlist(|shuffled| with_app(|app| app.play_list(None, shuffled)));
        ui.on_share_playlist(|| {
            with_app(|app| {
                if let Some(name) = app.lists.open() {
                    app.share_playlist(&name);
                }
            })
        });
        ui.on_type_name(|text, unfinished, place| {
            let name = library::typed(&text, &unfinished, place as usize);
            with_app(|app| {
                app.menu.name.replace(name);
            })
        });
        ui.on_name_done(|| with_app(|app| app.named()));
    }

    // ---- playlists ----

    /// `None`: all of them.
    pub(super) fn show_playlist(&self, name: Option<String>) {
        self.ui.set_error("".into());
        self.ui
            .set_playlist(name.as_deref().unwrap_or_default().into());
        self.lists.show(name);
    }

    fn new_playlist(&self, add: Option<Entry>) {
        self.menu.naming.replace(Naming {
            add,
            ..Default::default()
        });
        let names = self.lists.store.names();
        let name = (1..)
            .map(|n| format!("My playlist {n}"))
            .find(|n| !names.contains(n));
        let name = name.unwrap_or_default();
        self.menu.name.replace(name.clone());
        self.ask_for("New playlist", &name);
    }

    fn ask_for(&self, what: &str, now: &str) {
        let address = self.menu.naming.borrow().address;
        self.ui.set_naming_address(address);
        self.ui.invoke_ask_name(what.into(), now.into());
    }

    /// The name was typed.
    fn named(&self) {
        let name = self.menu.name.borrow().trim().to_owned();
        if name.is_empty() {
            return;
        }
        self.ui.invoke_stop_naming();
        let Naming {
            rename,
            add,
            address,
        } = self.menu.naming.take();
        if address {
            self.cast_by_address(&name);
            return;
        }
        let store = &self.lists.store;
        let result = match &rename {
            Some(old) => store.rename(old, &name),
            None => store.create(&name, add.as_slice()),
        };
        match result {
            Ok(name) => {
                if add.is_some() {
                    self.message(&format!("Added to “{name}”"), 2500);
                    self.lists.refresh();
                } else if rename.is_none() || self.lists.open().is_some() {
                    self.show_playlist(Some(name));
                } else {
                    self.lists.refresh();
                }
            }
            Err(e) => {
                log::warn!("playlist: {e}");
                self.message("The playlist could not be saved", 3000);
            }
        }
    }

    fn share_playlist(&self, name: &str) {
        let entries = self.lists.store.load(name);
        if entries.is_empty() {
            self.message("Nothing is in this playlist yet", 2500);
            return;
        }
        if !platform::share_file(&self.android, &self.lists.store.file(name), name) {
            self.message("The playlist can't be shared", 3000);
        } else if entries.iter().any(|e| !e.is_link()) {
            self.message("Videos are shared by name only", 5000);
        }
    }

    /// A playlist file was opened with the app: keep it, and show it.
    pub(super) fn import(&self, name: &str, text: &str) {
        let entries = online::playlist::parse(text.as_bytes(), std::path::Path::new(""));
        if self.ui.get_loaded() {
            self.close();
        }
        self.close_menu();
        self.ui.invoke_show_tab(2);
        if entries.is_empty() {
            self.show_playlist(None);
            self.ui
                .set_error("There is nothing to play in this playlist file.".into());
            return;
        }
        match self.lists.store.import(name, &entries) {
            Ok(name) => self.show_playlist(Some(name)),
            Err(e) => {
                log::warn!("playlist: {e}");
                self.show_playlist(None);
                self.ui
                    .set_error("The playlist could not be saved on this phone.".into());
            }
        }
    }

    /// What plays now, for a playlist.
    fn playing_entry(&self) -> Option<Entry> {
        if let Some(stream) = &*self.stream.borrow() {
            return Some(entry_of(&stream.station));
        }
        self.videos.entry(self.current.borrow().id?)
    }

    // ---- menus ----

    pub(super) fn open_menu(&self, page: Page) {
        self.menu.pages.take();
        self.go_to(page);
    }

    fn go_to(&self, page: Page) {
        if matches!(page, Page::Cast) {
            self.cast_search();
        }
        self.menu.pages.borrow_mut().push(page);
        self.new_page();
    }

    fn new_page(&self) {
        self.menu.find.take();
        self.ui.set_menu_page(self.ui.get_menu_page() + 1);
        self.show_menu();
        if self.ui.get_loaded() {
            self.touched();
        }
    }

    pub(super) fn close_menu(&self) {
        self.menu.pages.take();
        if self.ui.get_menu_open() {
            self.ui.invoke_leave_keyboard();
            self.ui.set_menu_open(false);
            self.touched();
        }
    }

    /// To the page before.
    pub(super) fn menu_back(&self) {
        let more = {
            let mut pages = self.menu.pages.borrow_mut();
            pages.pop();
            !pages.is_empty()
        };
        if more {
            self.ui.invoke_leave_keyboard();
            self.new_page();
        } else {
            self.close_menu();
        }
    }

    /// Put the lines on the screen; also when something in them changed.
    pub(super) fn show_menu(&self) {
        let Some(page) = self.menu.pages.borrow().last().cloned() else {
            return;
        };
        let mut lines = Lines::default();
        let title = self.fill(&page, &mut lines);
        let (items, acts): (Vec<MenuItem>, Vec<Do>) = lines.0.into_iter().unzip();
        self.menu.lines.replace(acts);
        // Only what changed: the list keeps its place.
        let model = &self.menu.model;
        if model.row_count() == items.len() {
            for (i, item) in items.into_iter().enumerate() {
                if model.row_data(i).as_ref() != Some(&item) {
                    model.set_row_data(i, item);
                }
            }
        } else {
            model.set_vec(items);
        }
        self.ui.set_menu_title(title.into());
        self.ui.set_menu_search(matches!(page, Page::Country));
        self.ui.set_menu_open(true);
    }

    /// Gives the title.
    fn fill(&self, page: &Page, to: &mut Lines) -> String {
        match page {
            Page::Main => self.fill_main(to),
            Page::Player => self.fill_player(to),
            Page::Tracks => self.fill_tracks(to),
            Page::Settings => self.fill_settings(to),
            Page::Country => self.fill_countries(to),
            Page::Information => self.fill_information(to),
            Page::Sponsors => self.fill_sponsors(to),
            Page::Cast => self.fill_cast(to),
            Page::CastQuality => {
                for (word, name) in CAST_QUALITIES {
                    let now = self.settings.borrow().cast_quality == word;
                    to.choice(name, now, Do::CastQuality(word));
                }
                to.text("What the TV can't play is converted on this phone.", "");
                "How videos go to the TV".into()
            }
            Page::Sort => {
                for sort in Sort::ALL {
                    let now = self.settings.borrow().order == sort;
                    to.choice(sort.name(), now, Do::Sort(sort));
                }
                "Sort by".into()
            }
            Page::Speed => {
                for speed in SPEEDS {
                    to.choice(
                        &menu::speed(speed),
                        self.speed.get() == speed,
                        Do::Speed(speed),
                    );
                }
                "Speed".into()
            }
            Page::Shape => {
                for (i, (name, _)) in SHAPES.iter().enumerate() {
                    to.choice(name, self.shape.get() == i, Do::Shape(i));
                }
                "Picture size".into()
            }
            Page::Sound => {
                let now = self.settings.borrow().sound;
                for (i, (name, _)) in SOUNDS.iter().enumerate() {
                    to.choice(name, now == i, Do::Sound(i));
                }
                "Equalizer".into()
            }
            Page::Sleep => {
                for sleep in Sleep::ALL {
                    to.choice(&sleep.name(), self.sleep.get() == sleep, Do::Sleep(sleep));
                }
                "Sleep timer".into()
            }
            Page::Repeat => {
                for (repeat, name) in Repeat::ALL {
                    to.choice(name, self.repeat.get() == repeat, Do::Repeat(repeat));
                }
                "Repeat".into()
            }
            Page::Turn => {
                for (i, name) in TURNS.iter().enumerate() {
                    to.choice(name, self.turned.get() == i, Do::Turn(i));
                }
                "Turn the screen".into()
            }
            Page::About => {
                let version = |name| self.player.get_string(name).unwrap_or_default();
                to.text("Version", env!("CARGO_PKG_VERSION"));
                to.text("mpv", version("mpv-version").trim_start_matches("mpv "));
                to.text("FFmpeg", &version("ffmpeg-version"));
                let ytdl = self.ytdl.borrow();
                if !ytdl.is_empty() {
                    to.text("yt-dlp", &ytdl);
                }
                to.text("Stations", "radio-browser.info");
                to.text("Sponsors", "sponsor.ajay.app (SponsorBlock)");
                to.text("Free software", "GPL 3 or later");
                to.act("Open the project's web page", Do::Browse);
                "Super Media Player".into()
            }
            Page::Station(station) => {
                let saved = self.radio.saved(&station.url);
                to.page("Add to a playlist…", "", Page::AddTo(entry_of(station)));
                to.act("Share…", Do::ShareStation(station.clone()));
                to.act(
                    if saved {
                        "Take away from the saved ones"
                    } else {
                        "Save"
                    },
                    Do::Star(station.clone()),
                );
                station.name.clone()
            }
            Page::Video(id) => {
                if let Some(entry) = self.videos.entry(*id) {
                    to.page("Add to a playlist…", "", Page::AddTo(entry));
                }
                if self.videos.begun(*id) {
                    to.act("Play from the start", Do::FromStart(*id));
                }
                to.act("Share…", Do::ShareVideo(*id));
                self.videos.name(*id).unwrap_or_default()
            }
            Page::AddTo(entry) => {
                to.act("New playlist…", Do::NewPlaylist(Some(entry.clone())));
                for name in self.lists.store.names() {
                    to.act(&name, Do::AddTo(name.clone(), entry.clone()));
                }
                "Add to a playlist".into()
            }
            Page::Playlist(name) => {
                to.act("Share…", Do::SharePlaylist(name.clone()));
                to.act("Rename…", Do::Rename(name.clone()));
                to.page("Delete…", "", Page::Delete(name.clone()));
                name.clone()
            }
            Page::Delete(name) => {
                to.act("Delete it", Do::Delete(name.clone()));
                to.text("The videos and stations in it stay.", "");
                format!("Delete “{name}”?")
            }
            Page::Line(row) => {
                let entries = self.lists.entries();
                let Some(entry) = entries.get(*row) else {
                    return String::new();
                };
                if *row > 0 {
                    to.act("Move up", Do::Move(*row, -1));
                }
                if *row + 1 < entries.len() {
                    to.act("Move down", Do::Move(*row, 1));
                }
                if entry.is_link() {
                    to.act("Share…", Do::ShareStation(station_of(entry)));
                }
                to.act("Take out of the playlist", Do::TakeOut(*row));
                online::playlist::display_name(entry)
            }
        }
    }

    fn fill_main(&self, to: &mut Lines) -> String {
        match self.ui.get_tab() {
            0 => {
                let sort = self.settings.borrow().order;
                to.page("Sort by", sort.name(), Page::Sort);
                to.act("Open a file…", Do::OpenFile);
            }
            1 => {
                to.page(
                    "Country of the stations",
                    &self.country_name(),
                    Page::Country,
                );
            }
            _ => {
                to.act("New playlist…", Do::NewPlaylist(None));
            }
        }
        to.act("Open a playlist file…", Do::OpenPlaylist);
        let device = self.cast_device().unwrap_or_default();
        to.page("Play on a TV or speaker", &device, Page::Cast);
        let sound = self.settings.borrow().sound;
        to.page("Equalizer", short(SOUNDS[sound].0), Page::Sound);
        to.page("Settings", "", Page::Settings);
        if let Some(new) = &*self.new_version.borrow() {
            to.act(&format!("Download version {}", new.version), Do::GetNew);
        }
        to.page("About", "", Page::About);
        "Menu".into()
    }

    fn fill_player(&self, to: &mut Lines) -> String {
        let ui = &self.ui;
        let (picture, live) = (ui.get_has_picture(), ui.get_live());
        let here = !self.casting();
        if let Some(entry) = self.playing_entry() {
            to.page("Add to a playlist…", "", Page::AddTo(entry));
        }
        if let Some(stream) = &*self.stream.borrow() {
            to.act("Share…", Do::ShareStation(stream.station.clone()));
        }
        let sleep = match (self.sleep.get(), self.sleep_at.get()) {
            (Sleep::In(_), Some(at)) => {
                menu::left(at.saturating_duration_since(Instant::now()).as_secs())
            }
            (sleep, _) => sleep.name(),
        };
        to.page("Sleep timer", &sleep, Page::Sleep);
        if here {
            let sound = self.settings.borrow().sound;
            to.page("Equalizer", short(SOUNDS[sound].0), Page::Sound);
        }
        if here && !live {
            to.page("Speed", &menu::speed(self.speed.get()), Page::Speed);
        }
        if !live {
            let repeat = match self.repeat.get() {
                Repeat::Off => "Off",
                Repeat::One => "This one",
                Repeat::All => "All",
            };
            to.page("Repeat", repeat, Page::Repeat);
        }
        if here && picture {
            let shape = SHAPES[self.shape.get()].0;
            to.page("Picture size", short(shape), Page::Shape);
            to.page(
                "Turn the screen",
                short(TURNS[self.turned.get()]),
                Page::Turn,
            );
        }
        to.page("Sound and subtitles", "", Page::Tracks);
        to.page("Information", "", Page::Information);
        to.page("Settings", "", Page::Settings);
        "Menu".into()
    }

    fn fill_tracks(&self, to: &mut Lines) -> String {
        let tracks = self.tracks.borrow();
        let of_kind = |kind| tracks.iter().filter(move |t| t.kind == kind).enumerate();
        let label = |i: usize, t: &Track| {
            tracks::label(
                i + 1,
                t.lang.as_deref(),
                t.title.as_deref(),
                t.channels.as_deref(),
            )
        };
        // A TV does the rest its own way.
        let here = !self.casting();
        to.heading("Sound");
        for (i, t) in of_kind(TrackKind::Audio) {
            to.choice(&label(i, t), t.selected, Do::Audio(t.id as i32));
        }
        if of_kind(TrackKind::Audio).next().is_none() {
            to.text("There is no sound.", "");
        } else if here && !self.ui.get_live() {
            let delay = self.player.get_double("audio-delay").unwrap_or(0.0);
            to.step("Sound later", &menu::delay(delay), Do::AudioDelay);
        }
        if self.ui.get_has_picture() {
            to.heading("Subtitles");
            let mut any = false;
            for (i, t) in of_kind(TrackKind::Subtitle) {
                if !any {
                    let off = !of_kind(TrackKind::Subtitle).any(|(_, t)| t.selected);
                    to.choice("Off", off, Do::Subtitles(0));
                }
                any = true;
                to.choice(&label(i, t), t.selected, Do::Subtitles(t.id as i32));
            }
            if any && here {
                let delay = self.player.get_double("sub-delay").unwrap_or(0.0);
                to.step("Subtitles later", &menu::delay(delay), Do::SubtitleDelay);
                let size = self.settings.borrow().subtitle_size;
                to.step("Subtitle size", &format!("{size} %"), Do::SubtitleSize);
            } else if !any {
                to.text("There are no subtitles.", "");
            }
            // (A cover has none, and a live stream no beginning to count from.)
            if self.current.borrow().video && !self.ui.get_live() {
                to.act("Open a subtitle file…", Do::OpenSubtitles);
            }
        }
        "Sound and subtitles".into()
    }

    fn fill_settings(&self, to: &mut Lines) -> String {
        let settings = self.settings.borrow();
        to.heading("When a video ends");
        to.choice(
            "Play the next one in the folder",
            settings.play_next,
            Do::PlayNext(true),
        );
        to.choice("Stop", !settings.play_next, Do::PlayNext(false));
        to.heading("When you leave the app");
        to.choice(
            "Keep the video in a small window",
            settings.float,
            Do::Float(true),
        );
        to.choice("Keep only the sound", !settings.float, Do::Float(false));
        to.heading("Sponsors in YouTube videos");
        let skips = SPONSOR_SKIPS.iter().find(|s| s.0 == settings.sponsors);
        to.page("When one comes", skips.map_or("", |s| s.1), Page::Sponsors);
        to.heading("Videos from the internet (from the next one on)");
        for (lines, name) in QUALITIES {
            to.choice(name, settings.quality == lines, Do::Quality(lines));
        }
        let version = self.ytdl.borrow();
        if !version.is_empty() {
            to.heading("YouTube support (yt-dlp)");
            to.choice(
                "Update it by itself",
                settings.update_ytdl,
                Do::UpdateYtdl(true),
            );
            to.choice(
                "Only when I ask",
                !settings.update_ytdl,
                Do::UpdateYtdl(false),
            );
            to.line(1, "Update now", &version, Do::LookForYtdl);
        }
        to.heading("When a new version of the app is out");
        to.choice("Tell me", settings.tell_new, Do::TellNew(true));
        to.choice("Don't look for it", !settings.tell_new, Do::TellNew(false));
        "Settings".into()
    }

    fn fill_sponsors(&self, to: &mut Lines) -> String {
        let settings = self.settings.borrow();
        to.heading("When one comes");
        for (word, name) in SPONSOR_SKIPS {
            to.choice(name, settings.sponsors == word, Do::Sponsors(word));
        }
        if settings.sponsors != "off" {
            to.heading("What counts as one");
            for (word, name) in SPONSOR_KINDS {
                to.choice(name, settings.sponsor_kinds == word, Do::SponsorKinds(word));
            }
        }
        to.text("Marked by viewers", "sponsor.ajay.app");
        "Sponsors in YouTube videos".into()
    }

    fn fill_cast(&self, to: &mut Lines) -> String {
        let (devices, searching) = self.cast_found();
        for device in devices {
            let on = self.cast_is_on(&device);
            let detail = device.detail();
            let item = to.line(2, &device.name, &detail, Do::CastTo(device.clone()));
            item.selected = on;
        }
        if searching {
            to.text("Looking for TVs and speakers…", "");
        } else {
            if to.0.is_empty() {
                to.text("None found. Is this phone on the same Wi-Fi?", "");
            }
            to.act("Look again", Do::CastSearch);
        }
        to.act("Type its address…", Do::CastAddress);
        let quality = self.settings.borrow().cast_quality;
        let quality = CAST_QUALITIES.iter().find(|q| q.0 == quality);
        to.page(
            "How videos go there",
            quality.map_or("", |q| q.1),
            Page::CastQuality,
        );
        if let Some(name) = self.cast_device() {
            to.act(&format!("Stop playing on “{name}”"), Do::CastStop);
        }
        "Play on a TV or speaker".into()
    }

    fn fill_countries(&self, to: &mut Lines) -> String {
        let chosen = self.settings.borrow().country.clone();
        let find = self.menu.find.borrow();
        let phone = self.radio.phone_country();
        if find.trim().is_empty() {
            if !phone.is_empty() {
                let label = format!("Where the phone is ({phone})");
                to.choice(&label, chosen.is_none(), Do::Country(None));
            }
            let all = chosen.as_deref() == Some("all") || (chosen.is_none() && phone.is_empty());
            to.choice("All countries", all, Do::Country(Some("all".into())));
        }
        for (code, name) in self.radio.countries() {
            if menu::has_words(name, &find) {
                let now = chosen.as_ref() == Some(code);
                to.choice(name, now, Do::Country(Some(code.clone())));
            }
        }
        if to.0.is_empty() {
            to.text("No country has this in its name.", "");
        }
        "Stations of which country?".into()
    }

    fn fill_information(&self, to: &mut Lines) -> String {
        let get = |name| self.player.get_string(name).filter(|v| !v.is_empty());
        let number = |name| self.player.get_double(name).filter(|v| *v > 0.0);
        if let Some(stream) = &*self.stream.borrow() {
            to.text("From", online::host(&stream.station.url));
            if !stream.station.detail.is_empty() && !stream.station.uuid.is_empty() {
                to.text("Station", &stream.station.detail);
            }
        }
        if self.ui.get_has_picture() {
            if let (Some(w), Some(h)) = (number("video-params/w"), number("video-params/h")) {
                to.text("Picture", &format!("{w} × {h}"));
            }
            if let Some(codec) = get("video-format") {
                to.text("Video format", &codec.to_uppercase());
            }
            if let Some(fps) = number("container-fps") {
                to.text(
                    "Pictures a second",
                    format!("{fps:.4}")
                        .trim_end_matches('0')
                        .trim_end_matches('.'),
                );
            }
            to.text("Decoding", &self.decoder.borrow());
        }
        if let Some(codec) = get("audio-codec-name") {
            to.text("Sound format", &codec.to_uppercase());
        }
        if let Some(rate) = number("audio-params/samplerate") {
            let channels = number("audio-params/channel-count").unwrap_or(0.0);
            let channels = match channels as i32 {
                1 => "mono".to_owned(),
                2 => "stereo".to_owned(),
                n => format!("{n} channels"),
            };
            to.text("Sound", &format!("{} kHz, {channels}", rate / 1000.0));
        }
        if let Some(rate) = number("audio-bitrate") {
            to.text("Sound data", &format!("{:.0} kbit/s", rate / 1000.0));
        }
        if let Some(rate) = number("video-bitrate") {
            to.text("Video data", &format!("{:.1} Mbit/s", rate / 1e6));
        }
        self.ui.get_video_title().into()
    }

    pub(super) fn country_name(&self) -> String {
        match self.radio.country().1 {
            name if name.is_empty() => "all".into(),
            name => name,
        }
    }

    fn menu_chosen(&self, line: usize) {
        let Some(act) = self.menu.lines.borrow().get(line).cloned() else {
            return;
        };
        match act {
            Do::Nothing | Do::AudioDelay | Do::SubtitleDelay | Do::SubtitleSize => {}
            Do::Show(page) => self.go_to(page),

            // Pages with more than one choice stay.
            Do::PlayNext(yes) => {
                self.change_settings(|s| s.play_next = yes);
                self.show_menu();
            }
            Do::Float(yes) => {
                self.change_settings(|s| s.float = yes);
                self.update_float();
                self.show_menu();
            }
            Do::UpdateYtdl(yes) => {
                self.change_settings(|s| s.update_ytdl = yes);
                self.show_menu();
            }
            Do::Quality(lines) => {
                self.change_settings(|s| s.quality = lines);
                self.quality_changed();
                self.show_menu();
            }
            Do::Sponsors(word) => {
                self.change_settings(|s| s.sponsors = word);
                self.sponsors_changed();
                self.show_menu();
            }
            Do::SponsorKinds(word) => {
                self.change_settings(|s| s.sponsor_kinds = word);
                self.sponsors_changed();
                self.show_menu();
            }
            Do::CastSearch => {
                self.cast_search();
                self.show_menu();
            }
            // (mpv tells when it is done, and then the menu is shown again.)
            Do::Audio(id) => self.choose(TrackKind::Audio, id),
            Do::Subtitles(id) => {
                self.choose(TrackKind::Subtitle, id);
                self.remember_subtitles(id);
            }

            // Back to where the choice was asked for.
            Do::CastQuality(word) => {
                self.change_settings(|s| s.cast_quality = word);
                self.cast_again();
                self.menu_back();
            }
            Do::Sort(sort) => {
                self.videos.set_sort(sort);
                self.change_settings(|s| s.order = sort);
                self.menu_back();
            }
            Do::Country(country) => {
                self.change_settings(|s| s.country = country.clone());
                self.radio.set_country(country);
                self.ui.set_country(self.country_name().into());
                self.menu_back();
            }
            Do::Speed(speed) => {
                self.set_speed(speed);
                self.menu_back();
            }
            Do::Shape(shape) => {
                self.shape.set(shape);
                for (name, value) in ["panscan", "keepaspect", "video-aspect-override"]
                    .iter()
                    .zip(SHAPES[shape].1)
                {
                    if let Err(e) = self.player.set_string(name, value) {
                        log::warn!("{name}: {e}");
                    }
                }
                self.menu_back();
            }
            Do::Sound(sound) => {
                self.change_settings(|s| s.sound = sound);
                self.update_sound();
                self.menu_back();
            }
            Do::Sleep(sleep) => {
                self.set_sleep(sleep);
                self.menu_back();
            }
            Do::Repeat(repeat) => {
                self.repeat.set(repeat);
                let _ = self.player.set_loop_file(repeat == Repeat::One);
                self.show_neighbours();
                self.tell_android(false);
                self.menu_back();
            }
            Do::Turn(how) => {
                self.turned.set(how);
                platform::turn(&self.android, how);
                self.menu_back();
            }

            // Done with the menu.
            act => {
                self.close_menu();
                self.menu_done(act);
            }
        }
    }

    fn menu_done(&self, act: Do) {
        match act {
            Do::LookForYtdl => {
                if ytdl::look(Why::Asked) {
                    self.message("Looking for a newer version…", 60_000);
                } else {
                    self.message("It is looking already. Try again soon", 3000);
                }
            }
            Do::TellNew(yes) => {
                self.change_settings(|s| s.tell_new = yes);
                if yes {
                    self.look_for_new();
                } else {
                    self.new_version.take();
                    self.ui.set_new_version("".into());
                }
                self.show_menu();
            }
            Do::GetNew => self.get_new(),
            Do::CastTo(device) => {
                if !self.cast_is_on(&device) {
                    self.cast_to(device);
                }
            }
            Do::CastStop => self.cast_stop("Press play to go on here"),
            Do::CastAddress => {
                let now = self.settings.borrow().cast_address.clone();
                self.menu.naming.replace(Naming {
                    address: true,
                    ..Default::default()
                });
                self.menu.name.replace(now.clone());
                self.ask_for("Address of the TV or speaker", &now);
            }
            Do::OpenFile => platform::pick_video(&self.android),
            Do::OpenSubtitles => self.pick_subtitles(),
            Do::OpenPlaylist => platform::pick_playlist(&self.android),
            Do::Browse => platform::browse(&self.android, PAGE),
            Do::NewPlaylist(entry) => self.new_playlist(entry),
            Do::Rename(name) => {
                let naming = Naming {
                    rename: Some(name.clone()),
                    ..Default::default()
                };
                self.menu.naming.replace(naming);
                self.menu.name.replace(name.clone());
                self.ask_for("Rename the playlist", &name);
            }
            Do::Delete(name) => {
                if let Err(e) = self.lists.store.delete(&name) {
                    log::warn!("playlist: {e}");
                }
                self.show_playlist(None);
            }
            Do::AddTo(name, entry) => {
                let text = match self.lists.store.add(&name, &entry) {
                    Ok(true) => format!("Added to “{name}”"),
                    Ok(false) => format!("It is in “{name}” already"),
                    Err(e) => {
                        log::warn!("playlist: {e}");
                        "The playlist could not be saved".into()
                    }
                };
                self.message(&text, 2500);
                self.lists.refresh();
            }
            Do::SharePlaylist(name) => self.share_playlist(&name),
            Do::ShareStation(s) => {
                let text = format!("{}\n{}", s.name, s.url);
                platform::share_text(&self.android, &s.name, &text);
            }
            Do::ShareVideo(id) => {
                let name = self.videos.name(id).unwrap_or_default();
                platform::share_video(&self.android, id, &name);
            }
            Do::FromStart(id) => {
                self.videos.forget(id);
                self.queue.take();
                platform::open_video(&self.android, id);
            }
            Do::Star(station) => {
                let saved = self.radio.toggle(&station);
                self.message(if saved { "Saved" } else { "Taken away" }, 2000);
            }
            Do::Move(row, step) => self.lists.change(|entries| {
                if let Some(to) = row.checked_add_signed(step)
                    && row.max(to) < entries.len()
                {
                    entries.swap(row, to);
                }
            }),
            Do::TakeOut(row) => self.lists.change(|entries| {
                if row < entries.len() {
                    entries.remove(row);
                }
            }),
            _ => {}
        }
    }

    fn menu_step(&self, line: usize, more: bool) {
        let act = self.menu.lines.borrow().get(line).cloned();
        let by = if more { 1.0 } else { -1.0 };
        let delay = |name| {
            let now = self.player.get_double(name).unwrap_or(0.0);
            // Without the crumbs that adding tenths leaves.
            let next = ((now + by * 0.1) * 10.0).round() / 10.0;
            let _ = self.player.set_double(name, next);
        };
        match act {
            Some(Do::AudioDelay) => delay("audio-delay"),
            Some(Do::SubtitleDelay) => delay("sub-delay"),
            Some(Do::SubtitleSize) => {
                let by = if more { 10 } else { -10 };
                self.change_settings(|s| s.subtitle_size = (s.subtitle_size + by).clamp(50, 200));
                self.place_subtitles();
            }
            _ => return,
        }
        self.show_menu();
        self.touched();
    }

    // ---- what the choices do ----

    pub(super) fn set_speed(&self, speed: f64) {
        self.speed.set(speed);
        let _ = self.player.set_speed(speed);
        self.tell_android(true);
    }

    pub(super) fn update_sound(&self) {
        let filter = SOUNDS[self.settings.borrow().sound].1;
        if let Err(e) = self.player.set_string("af", filter) {
            log::warn!("equalizer: {e}");
        }
    }

    pub(super) fn set_sleep(&self, sleep: Sleep) {
        self.sleep.set(sleep);
        self.sleep_timer.stop();
        self.sleep_at.set(None);
        if let Sleep::In(minutes) = sleep {
            let time = Duration::from_secs(minutes * 60);
            self.sleep_at.set(Some(Instant::now() + time));
            self.sleep_timer.start(TimerMode::SingleShot, time, || {
                with_app(|app| {
                    log::info!("sleep timer");
                    app.set_sleep(Sleep::Off);
                    // A station would only fill the memory while it waits.
                    if app.ui.get_live() {
                        app.close();
                    } else {
                        app.pause();
                    }
                })
            });
        }
    }
}

const TURNS: [&str; 3] = ["With the phone", "Always wide", "Always upright"];

/// What fits beside its name.
fn short(name: &str) -> &str {
    let name = name.split(", ").next().unwrap_or(name);
    name.split(": ").next().unwrap_or(name)
}

fn entry_of(station: &Station) -> Entry {
    Entry {
        file: station.url.clone(),
        title: Some(station.name.clone()).filter(|n| !n.is_empty()),
    }
}

fn station_of(entry: &Entry) -> Station {
    Station {
        name: online::playlist::display_name(entry),
        ..radio::link(entry.file.clone())
    }
}
