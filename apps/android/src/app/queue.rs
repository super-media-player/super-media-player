//! What plays next and before: the rest of a playlist, or the video's folder.

use online::playlist::{Entry, display_name};

use super::*;
use crate::library::next_place;

/// The playlist that plays.
pub(super) struct Queue {
    entries: Vec<Entry>,
    place: usize,
    /// The user chose this one, and not only the playlist: when it can't be
    /// played they want to know, not to hear another.
    chosen: bool,
    /// So many could not be played in a row.
    failed: usize,
}

pub(super) enum Other {
    /// A video of the same folder.
    Video(i64),
    /// A place in the playlist.
    Place(usize),
}

impl App {
    /// Play the open playlist, from this line on.
    pub(super) fn play_list(&self, row: Option<usize>, shuffled: bool) {
        let mut entries = self.lists.entries().clone();
        if shuffled {
            shuffle(&mut entries);
        }
        let first = (0..entries.len()).find(|&i| self.can_play(&entries[i]));
        let Some(place) = row.or(first) else {
            self.message("Nothing in it is on this phone", 2500);
            return;
        };
        if !entries.get(place).is_some_and(|e| self.can_play(e)) {
            self.message("This video is not on this phone", 2500);
            return;
        }
        self.ui.set_error("".into());
        self.queue.replace(Some(Queue {
            entries,
            place,
            chosen: row.is_some(),
            failed: 0,
        }));
        self.open_place(place);
    }

    fn can_play(&self, entry: &Entry) -> bool {
        entry.is_link() || self.videos.find_file(&entry.file).is_some()
    }

    fn open_place(&self, place: usize) {
        let entry = match &mut *self.queue.borrow_mut() {
            Some(queue) if place < queue.entries.len() => {
                queue.place = place;
                queue.entries[place].clone()
            }
            _ => return,
        };
        if entry.is_link() {
            let mut station = self.radio.known(&entry.file).unwrap_or_else(|| Station {
                name: display_name(&entry),
                ..radio::link(entry.file.clone())
            });
            if let Some(title) = entry.title {
                station.name = title;
            }
            platform::set_station(station);
            // Not from in here: the caller may be looking at what plays.
            Timer::single_shot(Duration::ZERO, play_opened);
        } else if let Some(id) = self.videos.find_file(&entry.file) {
            platform::open_video(&self.android, id);
        }
    }

    /// Something was opened. Was it the playlist's turn, or is that over?
    pub(super) fn keep_queue(&self, opened: &platform::Opened) {
        let mut queue = self.queue.borrow_mut();
        let expected = queue.as_ref().is_some_and(|q| {
            let entry = &q.entries[q.place];
            if entry.is_link() {
                opened.fd.is_none() && entry.file == opened.url
            } else {
                opened.id.is_some() && self.videos.find_file(&entry.file) == opened.id
            }
        });
        if !expected {
            queue.take();
        }
    }

    /// The one before (-1) or after (1) this one.
    pub(super) fn neighbour(&self, step: isize) -> Option<Other> {
        let around = self.repeat.get() == Repeat::All;
        if let Some(queue) = &*self.queue.borrow() {
            let count = queue.entries.len();
            let mut place = queue.place;
            // (Not all need be on this phone.)
            for _ in 0..count {
                place = next_place(place, step, count, around)?;
                if self.can_play(&queue.entries[place]) {
                    return Some(Other::Place(place));
                }
            }
            return None;
        }
        let id = self.current.borrow().id?;
        self.videos.neighbour(id, step, around).map(Other::Video)
    }

    pub(super) fn go(&self, other: Other) {
        match other {
            Other::Video(id) => platform::open_video(&self.android, id),
            Other::Place(place) => {
                if let Some(queue) = &mut *self.queue.borrow_mut() {
                    queue.chosen = false;
                }
                self.open_place(place);
            }
        }
    }

    pub(super) fn show_neighbours(&self) {
        self.ui.set_has_next(self.neighbour(1).is_some());
        self.ui.set_has_previous(self.neighbour(-1).is_some());
    }

    pub(super) fn next(&self) {
        if let Some(other) = self.neighbour(1) {
            self.go(other);
        }
        self.touched();
    }

    /// Back to the start first, unless it has only just begun.
    pub(super) fn previous(&self) {
        let before = self.neighbour(-1);
        match before {
            Some(other) if self.ui.get_live() || self.ui.get_position() < 5.0 => self.go(other),
            _ => {
                self.seek_to(0.0);
            }
        }
        self.touched();
    }

    /// Played to its end.
    pub(super) fn ended(&self) {
        self.positions
            .borrow_mut()
            .forget(&self.current.borrow().key);
        let asleep = self.sleep.get() == Sleep::AtEnd;
        if asleep {
            self.sleep.set(Sleep::Off);
        }
        let on = self.queue.borrow().is_some()
            || self.settings.borrow().play_next
            || self.repeat.get() == Repeat::All;
        match self.neighbour(1) {
            Some(other) if on && !asleep => self.move_on(other),
            _ => self.closed(),
        }
    }

    /// Still open for Android, so that the sound may go on when the app is not
    /// in front.
    fn move_on(&self, other: Other) {
        let ended = self.current.take();
        self.videos.watched(&ended.key);
        self.go(other);
    }

    /// It can't be played. True when the playlist goes on with the next one.
    pub(super) fn skip_broken(&self) -> bool {
        let more = match &mut *self.queue.borrow_mut() {
            Some(queue) => {
                queue.failed += 1;
                !queue.chosen && queue.failed < queue.entries.len()
            }
            None => false,
        };
        let Some(other) = more.then(|| self.neighbour(1)).flatten() else {
            return false;
        };
        let name = self.ui.get_video_title();
        self.message(&format!("Can't be played: {name}"), 3000);
        self.move_on(other);
        true
    }

    /// It plays.
    pub(super) fn worked(&self) {
        if let Some(queue) = &mut *self.queue.borrow_mut() {
            queue.failed = 0;
            queue.chosen = false;
        }
    }
}

/// Into any order.
fn shuffle<T>(list: &mut [T]) {
    use std::hash::{BuildHasher, Hasher};
    // Rust's hash maps start from a random number each time.
    let random = || std::hash::RandomState::new().build_hasher().finish() as usize;
    for i in (1..list.len()).rev() {
        list.swap(i, random() % (i + 1));
    }
}
