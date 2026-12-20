//! The "Online" screen: saved links, radio stations to find, and web addresses
//! typed or pasted into the same field.

use std::cell::{Cell, OnceCell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use online::Station;
use slint::android::AndroidApp;
use slint::{Model, ModelRc, Timer, TimerMode, VecModel};

use crate::app::OnlineItem;
use crate::links::Links;
use crate::platform;

/// Ask the directory when nothing was typed for this long.
const TYPING: Duration = Duration::from_millis(500);

/// What a tap on a line is for.
#[derive(Clone)]
enum Behind {
    Heading,
    Station(Station),
    /// Search in all countries.
    Everywhere,
}

/// What the directory answered.
#[derive(Clone, Copy, PartialEq, Default)]
enum Answer {
    #[default]
    None,
    Waiting,
    Here,
    Failed,
}

#[derive(Default)]
struct Asked {
    answer: Answer,
    stations: Vec<Station>,
}

pub struct Radio {
    android: AndroidApp,
    links: RefCell<Links>,
    /// Typed into the field.
    text: RefCell<String>,
    popular: RefCell<Asked>,
    /// By what was typed.
    found: RefCell<Asked>,
    /// Counts the searches: older ones may answer later.
    search: Cell<i32>,
    asked_popular: Cell<i32>,
    typing: Timer,
    /// The code and the name of the country the phone is in.
    phone: (String, String),
    /// As in settings.rs.
    chosen: RefCell<Option<String>>,
    /// Codes and names, once they were asked for.
    countries: OnceCell<Vec<(String, String)>>,
    /// What was typed is searched for in all countries.
    everywhere: Cell<bool>,
    /// For each line of `model`.
    rows: RefCell<Vec<Behind>>,
    model: Rc<VecModel<OnlineItem>>,
}

impl Radio {
    pub fn new(android: AndroidApp, file: PathBuf, country: Option<String>) -> Self {
        Self {
            phone: platform::country(&android),
            chosen: RefCell::new(country),
            countries: OnceCell::new(),
            everywhere: Cell::new(false),
            android,
            links: RefCell::new(Links::load(file)),
            text: RefCell::default(),
            popular: RefCell::default(),
            found: RefCell::default(),
            search: Cell::new(0),
            asked_popular: Cell::new(0),
            typing: Timer::default(),
            rows: RefCell::default(),
            model: Rc::default(),
        }
    }

    pub fn model(&self) -> ModelRc<OnlineItem> {
        self.model.clone().into()
    }

    pub fn countries(&self) -> &[(String, String)] {
        self.countries.get_or_init(|| {
            let mut all = platform::countries(&self.android);
            all.sort_by(|a, b| a.1.cmp(&b.1));
            all
        })
    }

    pub fn phone_country(&self) -> &str {
        &self.phone.1
    }

    /// The code and the name of the one that stations are shown of; both empty
    /// for all.
    pub fn country(&self) -> (String, String) {
        match self.chosen.borrow().as_deref() {
            None => self.phone.clone(),
            Some("all") => Default::default(),
            Some(code) => {
                let known = self.countries().iter().find(|c| c.0 == code);
                known.cloned().unwrap_or((code.into(), code.into()))
            }
        }
    }

    pub fn set_country(&self, chosen: Option<String>) {
        if self.chosen.replace(chosen.clone()) == chosen {
            return;
        }
        self.popular.take();
        self.everywhere.set(false);
        self.ask_popular();
        if self.found.borrow().answer != Answer::None {
            self.search.set(self.search.get() + 1);
            self.found.take();
            self.ask_found();
        }
        self.arrange();
    }

    /// The screen is shown.
    pub fn opened(&self) {
        let answer = self.popular.borrow().answer;
        if matches!(answer, Answer::None | Answer::Failed) {
            self.ask_popular();
        }
        self.arrange();
    }

    /// Back from the player: stars may have changed there.
    pub fn opened_again(&self) {
        if !self.rows.borrow().is_empty() {
            self.arrange();
        }
    }

    /// Something else stands in the field.
    pub fn typed(&self, text: String) {
        let text = text.trim().to_owned();
        if *self.text.borrow() == text {
            return;
        }
        self.search.set(self.search.get() + 1);
        self.typing.stop();
        self.found.take();
        self.everywhere.set(false);
        if !text.is_empty() && online::link(&text).is_none() {
            self.found.borrow_mut().answer = Answer::Waiting;
            self.typing.start(TimerMode::SingleShot, TYPING, || {
                crate::app::with_radio(|r| r.ask_found())
            });
        }
        self.text.replace(text);
        self.arrange();
    }

    fn ask_popular(&self) {
        self.popular.borrow_mut().answer = Answer::Waiting;
        // Other numbers than those of searches: an older country may answer
        // later.
        self.asked_popular.set(self.asked_popular.get() - 1);
        self.ask(self.asked_popular.get(), String::new(), self.country().0);
    }

    fn ask_found(&self) {
        self.found.borrow_mut().answer = Answer::Waiting;
        let country = if self.everywhere.get() {
            String::new()
        } else {
            self.country().0
        };
        self.ask(self.search.get(), self.text.borrow().clone(), country);
    }

    /// `search` below 0: the popular ones.
    fn ask(&self, search: i32, text: String, country: String) {
        let android = self.android.clone();
        std::thread::spawn(move || {
            let get = |url: &str| platform::fetch(&android, url);
            let result = online::search_stations(&text, &country, get);
            let _ = slint::invoke_from_event_loop(move || {
                crate::app::with_radio(|r| r.answered(search, result));
            });
        });
    }

    fn answered(&self, search: i32, result: Result<Vec<Station>, String>) {
        let asked = match search {
            s if s == self.asked_popular.get() => &self.popular,
            s if s == self.search.get() => &self.found,
            _ => return,
        };
        let now = match result {
            // Better one from elsewhere than none.
            Ok(stations)
                if stations.is_empty()
                    && search >= 0
                    && !self.everywhere.get()
                    && !self.country().0.is_empty() =>
            {
                self.everywhere.set(true);
                self.ask_found();
                return;
            }
            Ok(stations) => Asked {
                answer: Answer::Here,
                stations,
            },
            Err(e) => {
                log::warn!("radio: {e}");
                Asked {
                    answer: Answer::Failed,
                    ..Default::default()
                }
            }
        };
        asked.replace(now);
        self.arrange();
    }

    fn arrange(&self) {
        let mut items = Vec::new();
        let mut rows = Vec::new();
        let links = self.links.borrow();
        let (country, name) = self.country();
        // Not the same country on every line.
        let one = !country.is_empty() && !self.everywhere.get();
        let mut heading = |name: &str, details: &str, stations: &[Station], same: bool| {
            items.push(OnlineItem {
                name: name.into(),
                details: details.into(),
                ..Default::default()
            });
            rows.push(Behind::Heading);
            for s in stations {
                items.push(OnlineItem {
                    kind: 1,
                    name: s.name.as_str().into(),
                    details: match s.detail.split_once(" · ") {
                        Some((_, rest)) if same => rest.into(),
                        _ => s.detail.as_str().into(),
                    },
                    saved: links.has(&s.url),
                    missing: false,
                });
                rows.push(Behind::Station(s.clone()));
            }
        };
        let status = |asked: &Asked, nothing: &'static str| match asked.answer {
            Answer::None | Answer::Waiting => "Searching…",
            Answer::Failed => "The radio directory can't be reached. Tap to try again.",
            Answer::Here if asked.stations.is_empty() => nothing,
            Answer::Here => "",
        };
        let text = self.text.borrow();
        let mut more = false;
        if text.is_empty() {
            if !links.list().is_empty() {
                heading("Saved", "", links.list(), false);
            }
            let popular = self.popular.borrow();
            let title = match name.as_str() {
                "" => "Popular stations".to_owned(),
                country => format!("Popular stations · {country}"),
            };
            let status = status(&popular, "None are known. Search for one above.");
            heading(&title, status, &popular.stations, one);
        } else if let Some(url) = online::link(&text) {
            let saved = links.list().iter().find(|l| l.url == url).cloned();
            let station = saved.unwrap_or_else(|| link(url));
            heading(
                "Link",
                "Tap it to play. The star saves it.",
                &[station],
                false,
            );
        } else {
            let found = self.found.borrow();
            let status = status(
                &found,
                "None found. Try another name, or a genre like jazz.",
            );
            let title = match name.as_str() {
                "" => "Stations".to_owned(),
                name if self.everywhere.get() => format!("Stations, not only in {name}"),
                name => format!("Stations · {name}"),
            };
            heading(&title, status, &found.stations, one);
            more = found.answer == Answer::Here && one;
        }
        if more {
            items.push(OnlineItem {
                kind: 4,
                name: "Search in all countries".into(),
                ..Default::default()
            });
            rows.push(Behind::Everywhere);
        }
        drop(links);
        self.rows.replace(rows);
        self.model.set_vec(items);
    }

    /// A tap on a line. Gives the station to play.
    pub fn tapped(&self, row: usize) -> Option<Station> {
        let behind = self.rows.borrow().get(row)?.clone();
        match behind {
            Behind::Station(station) => return Some(station),
            Behind::Everywhere => {
                self.everywhere.set(true);
                self.search.set(self.search.get() + 1);
                self.found.take();
                self.ask_found();
            }
            Behind::Heading => {
                let again = |asked: &RefCell<Asked>| asked.borrow().answer == Answer::Failed;
                if self.text.borrow().is_empty() {
                    if again(&self.popular) {
                        self.ask_popular();
                    }
                } else if again(&self.found) {
                    self.ask_found();
                }
            }
        }
        self.arrange();
        None
    }

    pub fn station(&self, row: usize) -> Option<Station> {
        match self.rows.borrow().get(row)? {
            Behind::Station(station) => Some(station.clone()),
            _ => None,
        }
    }

    /// For an address that came without more than a name: what is known of it.
    pub fn known(&self, url: &str) -> Option<Station> {
        let links = self.links.borrow();
        links.list().iter().find(|l| l.url == url).cloned()
    }

    /// The star of a line. The line stays where it is until the list is shown
    /// again: nothing moves under the finger.
    pub fn star(&self, row: usize) {
        if let Some(station) = self.station(row) {
            self.toggle(&station);
        }
    }

    /// True: it is saved now.
    pub fn toggle(&self, station: &Station) -> bool {
        let saved = self.links.borrow_mut().toggle(station);
        let rows = self.rows.borrow();
        let same = |r: &Behind| matches!(r, Behind::Station(s) if s.url == station.url);
        for (i, _) in rows.iter().enumerate().filter(|(_, r)| same(r)) {
            if let Some(mut item) = self.model.row_data(i) {
                item.saved = saved;
                self.model.set_row_data(i, item);
            }
        }
        saved
    }

    pub fn saved(&self, url: &str) -> bool {
        self.links.borrow().has(url)
    }

    /// The station told its name.
    pub fn rename(&self, url: &str, name: &str) {
        self.links.borrow_mut().rename(url, name);
    }

    /// Tell the directory: it ranks the stations by this.
    pub fn played(&self, station: &Station) {
        if station.uuid.is_empty() {
            return;
        }
        let (android, url) = (self.android.clone(), online::played_url(&station.uuid));
        std::thread::spawn(move || platform::fetch(&android, &url));
    }
}

/// For an address that came without a name.
pub fn link(url: String) -> Station {
    Station {
        uuid: String::new(),
        name: online::name_from_url(&url),
        detail: online::host(&url).into(),
        url,
    }
}
