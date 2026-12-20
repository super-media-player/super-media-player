//! The list of videos on the start screen. Slint asks only for the rows it
//! shows, so that is when their pictures get loaded.

use std::any::Any;
use std::cell::RefCell;
use std::rc::Rc;

use online::playlist;
use slint::android::AndroidApp;
use slint::{Image, Model, ModelNotify, ModelTracker, Rgba8Pixel, SharedPixelBuffer};

use crate::app::VideoItem;
use crate::gestures::clock;
use crate::library::{self, Entry, Sort, Thumbs};
use crate::platform;
use crate::resume::Positions;

pub struct Videos {
    android: AndroidApp,
    positions: Rc<RefCell<Positions>>,
    /// As it came from Android, to tell whether something changed.
    text: RefCell<String>,
    all: RefCell<Vec<Entry>>,
    /// Places in `all`.
    shown: RefCell<Vec<usize>>,
    folder: RefCell<Option<String>>,
    /// What is searched for, in all folders. `None`: no search.
    search: RefCell<Option<String>>,
    sort: RefCell<Sort>,
    thumbs: RefCell<Thumbs<Image>>,
    notify: ModelNotify,
}

impl Videos {
    pub fn new(android: AndroidApp, positions: Rc<RefCell<Positions>>, sort: Sort) -> Self {
        Self {
            android,
            positions,
            text: RefCell::default(),
            all: RefCell::default(),
            shown: RefCell::default(),
            folder: RefCell::default(),
            search: RefCell::default(),
            sort: RefCell::new(sort),
            thumbs: RefCell::default(),
            notify: ModelNotify::default(),
        }
    }

    /// The list from Android. False when nothing changed.
    pub fn set(&self, text: String) -> bool {
        if *self.text.borrow() == text {
            return false;
        }
        self.all.replace(library::parse(&text));
        self.text.replace(text);
        self.thumbs.borrow_mut().retry_missing();
        // The chosen folder's last video may be gone.
        let gone = self
            .folder
            .borrow()
            .as_ref()
            .is_some_and(|f| !self.all.borrow().iter().any(|e| e.folder == *f));
        if gone {
            self.folder.take();
        }
        self.arrange();
        true
    }

    pub fn folders(&self) -> Vec<String> {
        library::folders(&self.all.borrow())
    }

    pub fn folder(&self) -> Option<String> {
        self.folder.borrow().clone()
    }

    /// `None`: all.
    pub fn set_folder(&self, folder: Option<String>) {
        self.folder.replace(folder);
        self.arrange();
    }

    /// `None`: back to the folder that was shown.
    pub fn set_search(&self, words: Option<String>) {
        if *self.search.borrow() != words {
            self.search.replace(words);
            self.arrange();
        }
    }

    pub fn set_sort(&self, sort: Sort) {
        if self.sort.replace(sort) != sort {
            self.arrange();
        }
    }

    fn arrange(&self) {
        let (all, sort) = (self.all.borrow(), *self.sort.borrow());
        let shown = match &*self.search.borrow() {
            Some(words) => library::search(&all, words, sort),
            None => library::arrange(&all, self.folder.borrow().as_deref(), sort),
        };
        drop(all);
        self.shown.replace(shown);
        self.notify.reset();
    }

    pub fn id(&self, row: usize) -> Option<i64> {
        let place = *self.shown.borrow().get(row)?;
        Some(self.all.borrow()[place].id)
    }

    /// For files that came some other way than by the list.
    pub fn find(&self, key: &str) -> Option<i64> {
        let all = self.all.borrow();
        all.iter().find(|e| e.key() == key).map(|e| e.id)
    }

    /// The one before (-1) or after (1) in the folder.
    pub fn neighbour(&self, id: i64, step: isize, around: bool) -> Option<i64> {
        library::neighbour(&self.all.borrow(), id, step, around)
    }

    /// The one a playlist means.
    pub fn find_file(&self, path: &str) -> Option<i64> {
        library::find_file(&self.all.borrow(), path)
    }

    /// For a playlist.
    pub fn entry(&self, id: i64) -> Option<playlist::Entry> {
        let all = self.all.borrow();
        let entry = all.iter().find(|e| e.id == id)?;
        Some(playlist::Entry {
            file: library::file_for(&all, entry),
            title: Some(library::title(&entry.name).into()),
        })
    }

    pub fn name(&self, id: i64) -> Option<String> {
        let all = self.all.borrow();
        Some(all.iter().find(|e| e.id == id)?.name.clone())
    }

    /// Whether it was begun, and where to go on is known.
    pub fn begun(&self, id: i64) -> bool {
        let all = self.all.borrow();
        let entry = all.iter().find(|e| e.id == id);
        entry.is_some_and(|e| self.positions.borrow().get(&e.key()).is_some())
    }

    /// Play it from its start the next time.
    pub fn forget(&self, id: i64) {
        let key = self
            .all
            .borrow()
            .iter()
            .find(|e| e.id == id)
            .map(Entry::key);
        if let Some(key) = key {
            self.positions.borrow_mut().forget(&key);
            self.watched(&key);
        }
    }

    /// How far the video with this key was watched has changed.
    pub fn watched(&self, key: &str) {
        self.changed(|e| e.key() == key);
    }

    /// `None`: Android has no picture of it.
    pub fn picture_arrived(&self, id: i64, picture: Option<SharedPixelBuffer<Rgba8Pixel>>) {
        let picture = picture.map(Image::from_rgba8_premultiplied);
        self.thumbs.borrow_mut().arrived(id, picture);
        self.changed(|e| e.id == id);
        self.load_pictures();
    }

    fn changed(&self, which: impl Fn(&Entry) -> bool) {
        let row = {
            let all = self.all.borrow();
            self.shown.borrow().iter().position(|&i| which(&all[i]))
        };
        if let Some(row) = row {
            self.notify.row_changed(row);
        }
    }

    fn load_pictures(&self) {
        loop {
            let next = self.thumbs.borrow_mut().next();
            let Some(id) = next else { return };
            platform::load_thumbnail(&self.android, id);
        }
    }
}

impl Model for Videos {
    type Data = VideoItem;

    fn row_count(&self) -> usize {
        self.shown.borrow().len()
    }

    fn row_data(&self, row: usize) -> Option<VideoItem> {
        let place = *self.shown.borrow().get(row)?;
        let all = self.all.borrow();
        let entry = &all[place];
        let picture = self.thumbs.borrow_mut().look(entry.id);
        if picture.is_none() {
            self.load_pictures();
        }
        let watched = self.positions.borrow().get(&entry.key()).unwrap_or(0.0);
        Some(VideoItem {
            name: entry.name.as_str().into(),
            details: entry.details().into(),
            length: if entry.duration > 0.0 {
                clock(entry.duration).into()
            } else {
                Default::default()
            },
            watched: if entry.duration > 0.0 {
                (watched / entry.duration).min(1.0) as f32
            } else {
                0.0
            },
            picture: picture.unwrap_or_default(),
        })
    }

    fn model_tracker(&self) -> &dyn ModelTracker {
        &self.notify
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}
