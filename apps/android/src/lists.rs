//! The "Playlists" screen: all of them, or what is in one.

use std::cell::{Ref, RefCell};
use std::path::PathBuf;
use std::rc::Rc;

use online::playlist::{Entry, display_name};
use slint::{ModelRc, VecModel};

use crate::app::OnlineItem;
use crate::playlists::Playlists;
use crate::videos::Videos;

pub struct Lists {
    pub store: Playlists,
    videos: Rc<Videos>,
    open: RefCell<Option<String>>,
    names: RefCell<Vec<String>>,
    /// Of the open one.
    entries: RefCell<Vec<Entry>>,
    model: Rc<VecModel<OnlineItem>>,
}

impl Lists {
    pub fn new(folder: PathBuf, videos: Rc<Videos>) -> Self {
        Self {
            store: Playlists::new(folder),
            videos,
            open: RefCell::default(),
            names: RefCell::default(),
            entries: RefCell::default(),
            model: Rc::default(),
        }
    }

    pub fn model(&self) -> ModelRc<OnlineItem> {
        self.model.clone().into()
    }

    pub fn open(&self) -> Option<String> {
        self.open.borrow().clone()
    }

    pub fn entries(&self) -> Ref<'_, Vec<Entry>> {
        self.entries.borrow()
    }

    pub fn name(&self, row: usize) -> Option<String> {
        self.names.borrow().get(row).cloned()
    }

    /// Show this one, or all of them.
    pub fn show(&self, name: Option<String>) {
        self.open.replace(name);
        self.refresh();
    }

    /// Change the order of the open one, or what is in it.
    pub fn change(&self, change: impl FnOnce(&mut Vec<Entry>)) {
        let Some(name) = self.open() else { return };
        {
            let mut entries = self.entries.borrow_mut();
            change(&mut entries);
            if let Err(e) = self.store.save(&name, &entries) {
                log::warn!("could not save the playlist: {e}");
            }
        }
        self.refresh();
    }

    /// Read them again.
    pub fn refresh(&self) {
        let items: Vec<OnlineItem> = match self.open() {
            None => {
                let names = self.store.names();
                let items = names.iter().map(|name| OnlineItem {
                    kind: 3,
                    name: name.into(),
                    details: match self.store.load(name).len() {
                        0 => "Empty".into(),
                        1 => "1 item".into(),
                        n => format!("{n} items").into(),
                    },
                    ..Default::default()
                });
                let items = items.collect();
                self.names.replace(names);
                items
            }
            Some(name) => {
                let entries = self.store.load(&name);
                let items = entries.iter().map(|e| self.item(e)).collect();
                self.entries.replace(entries);
                items
            }
        };
        self.model.set_vec(items);
    }

    fn item(&self, entry: &Entry) -> OnlineItem {
        let link = entry.is_link();
        let missing = !link && self.videos.find_file(&entry.file).is_none();
        OnlineItem {
            kind: if link { 1 } else { 2 },
            name: display_name(entry).into(),
            details: match (link, missing) {
                (true, _) => online::host(&entry.file).into(),
                (_, true) => "Not on this phone".into(),
                _ => "On this phone".into(),
            },
            saved: false,
            missing,
        }
    }
}
