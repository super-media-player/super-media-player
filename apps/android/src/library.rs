//! The videos on the phone, as Android's media store lists them, and which of
//! their pictures to load next.

use std::cmp::Ordering;
use std::collections::{HashMap, VecDeque};

#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    /// Android's number for it.
    pub id: i64,
    pub size: u64,
    /// In seconds, 0 when Android doesn't know.
    pub duration: f64,
    /// When it came to the phone, in seconds since 1970.
    pub added: i64,
    pub folder: String,
    pub name: String,
}

impl Entry {
    /// As in `MainActivity.open`, for resume.rs.
    pub fn key(&self) -> String {
        format!("{} {}", self.name, self.size)
    }

    /// The line under the name.
    pub fn details(&self) -> String {
        match (self.folder.as_str(), self.size) {
            ("", 0) => String::new(),
            ("", size) => format_size(size),
            (folder, 0) => folder.into(),
            (folder, size) => format!("{folder} · {}", format_size(size)),
        }
    }
}

/// One video per line, as `MainActivity.listVideos` writes them:
/// `id<TAB>size<TAB>milliseconds<TAB>added<TAB>folder<TAB>name`.
pub fn parse(text: &str) -> Vec<Entry> {
    text.lines()
        .filter_map(|line| {
            let mut parts = line.splitn(6, '\t');
            let mut number = || parts.next()?.parse::<i64>().ok();
            let (id, size, ms, added) = (number()?, number()?, number()?, number()?);
            Some(Entry {
                id,
                size: size.max(0) as u64,
                duration: ms.max(0) as f64 / 1000.0,
                added,
                folder: parts.next()?.to_owned(),
                name: parts.next()?.to_owned(),
            })
        })
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Sort {
    #[default]
    Newest,
    Name,
    Longest,
}

impl Sort {
    /// In the order of the menu.
    pub const ALL: [Self; 3] = [Self::Newest, Self::Name, Self::Longest];

    pub fn name(self) -> &'static str {
        match self {
            Self::Newest => "Newest first",
            Self::Name => "Name",
            Self::Longest => "Longest first",
        }
    }

    /// How it is saved.
    pub fn word(self) -> &'static str {
        match self {
            Self::Newest => "newest",
            Self::Name => "name",
            Self::Longest => "longest",
        }
    }

    pub fn from_word(word: &str) -> Self {
        Self::ALL
            .into_iter()
            .find(|s| s.word() == word.trim())
            .unwrap_or_default()
    }
}

/// Which entries to show, in order. No folder: all.
pub fn arrange(all: &[Entry], folder: Option<&str>, sort: Sort) -> Vec<usize> {
    sorted(all, sort, |e| folder.is_none_or(|f| e.folder == f))
}

/// The entries of all folders with every one of these words in their name,
/// in any order, capitals or not.
pub fn search(all: &[Entry], words: &str, sort: Sort) -> Vec<usize> {
    let words = words.to_lowercase();
    let words: Vec<&str> = words.split_whitespace().collect();
    sorted(all, sort, |e| {
        let name = e.name.to_lowercase();
        words.iter().all(|w| name.contains(w))
    })
}

/// What stands in the search field: the keyboard's unfinished word goes into
/// the text at this byte.
pub fn typed(text: &str, unfinished: &str, place: usize) -> String {
    let (before, after) = text.split_at_checked(place).unwrap_or((text, ""));
    format!("{before}{unfinished}{after}")
}

fn sorted(all: &[Entry], sort: Sort, show: impl Fn(&Entry) -> bool) -> Vec<usize> {
    let mut shown: Vec<usize> = (0..all.len()).filter(|&i| show(&all[i])).collect();
    shown.sort_by(|&a, &b| {
        let (a, b) = (&all[a], &all[b]);
        let by_name = || natural_cmp(&a.name, &b.name).then(a.id.cmp(&b.id));
        match sort {
            Sort::Newest => b.added.cmp(&a.added).then_with(by_name),
            Sort::Name => by_name(),
            Sort::Longest => b.duration.total_cmp(&a.duration).then_with(by_name),
        }
    });
    shown
}

/// The video before (-1) or after (1) this one in its folder, by name whatever
/// the list is sorted by: the episodes of a series in their order. With
/// `around` the first one follows the last.
pub fn neighbour(all: &[Entry], id: i64, step: isize, around: bool) -> Option<i64> {
    let folder = &all.iter().find(|e| e.id == id)?.folder;
    let order = arrange(all, Some(folder), Sort::Name);
    let place = order.iter().position(|&i| all[i].id == id)?;
    let place = next_place(place, step, order.len(), around)?;
    Some(all[order[place]].id)
}

/// The place before (-1) or after (1) this one of so many.
pub fn next_place(place: usize, step: isize, count: usize, around: bool) -> Option<usize> {
    match place.checked_add_signed(step) {
        Some(next) if next < count => Some(next),
        _ if !around || count == 0 => None,
        Some(_) => Some(0),
        None => Some(count - 1),
    }
}

/// The video a playlist means with this path: the one with that name, rather
/// one in a folder of the same name too.
pub fn find_file(all: &[Entry], path: &str) -> Option<i64> {
    let mut parts = path.rsplit(['/', '\\']);
    let name = parts.next()?.to_lowercase();
    let folder = parts.next().unwrap_or_default();
    let mut same = all.iter().filter(|e| e.name.to_lowercase() == name);
    let first = same.clone().next()?;
    Some(same.find(|e| e.folder == folder).unwrap_or(first).id)
}

/// How a playlist names this video: see [`find_file`].
pub fn file_for(all: &[Entry], entry: &Entry) -> String {
    if find_file(all, &entry.name) == Some(entry.id) {
        entry.name.clone()
    } else {
        format!("{}/{}", entry.folder, entry.name)
    }
}

/// "Film" of "Film.mkv".
pub fn title(name: &str) -> &str {
    match name.rsplit_once('.') {
        Some((title, end)) if !title.is_empty() && end.len() <= 4 => title,
        _ => name,
    }
}

/// The folders that have videos, by name.
pub fn folders(all: &[Entry]) -> Vec<String> {
    let mut folders: Vec<String> = all
        .iter()
        .map(|e| e.folder.clone())
        .filter(|f| !f.is_empty())
        .collect();
    folders.sort_by(|a, b| natural_cmp(a, b).then_with(|| a.cmp(b)));
    folders.dedup();
    folders
}

/// "Episode 2" before "Episode 10", capitals or not.
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let (a, b) = (a.to_lowercase(), b.to_lowercase());
    let (mut a, mut b) = (a.as_str(), b.as_str());
    loop {
        let (Some(x), Some(y)) = (a.chars().next(), b.chars().next()) else {
            return a.len().cmp(&b.len());
        };
        let order = if x.is_ascii_digit() && y.is_ascii_digit() {
            let (n, m) = (take_number(&mut a), take_number(&mut b));
            n.len().cmp(&m.len()).then(n.cmp(m))
        } else {
            a = &a[x.len_utf8()..];
            b = &b[y.len_utf8()..];
            x.cmp(&y)
        };
        if order != Ordering::Equal {
            return order;
        }
    }
}

/// The digits at the start, without leading zeros.
fn take_number<'a>(s: &mut &'a str) -> &'a str {
    let end = s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
    let (number, rest) = s.split_at(end);
    *s = rest;
    number.trim_start_matches('0')
}

fn format_size(bytes: u64) -> String {
    const MB: f64 = 1e6;
    let mb = bytes as f64 / MB;
    if mb >= 1000.0 {
        format!("{:.1} GB", mb / 1000.0)
    } else if mb >= 10.0 {
        format!("{mb:.0} MB")
    } else {
        format!("{:.1} MB", mb.max(0.1))
    }
}

/// Pictures of videos: those on screen are asked for first, and the ones not
/// looked at for longest go when there are too many.
pub struct Thumbs<T> {
    /// With when each was last looked at. `None`: Android has no picture.
    loaded: HashMap<i64, (u64, Option<T>)>,
    /// The latest last.
    waiting: VecDeque<i64>,
    loading: Vec<i64>,
    clock: u64,
}

impl<T> Default for Thumbs<T> {
    fn default() -> Self {
        Self {
            loaded: HashMap::new(),
            waiting: VecDeque::new(),
            loading: Vec::new(),
            clock: 0,
        }
    }
}

impl<T: Clone> Thumbs<T> {
    /// About 30 MB.
    const KEEP: usize = 100;
    /// More than fit on a screen: older ones have been scrolled past.
    const WAIT: usize = 40;
    const AT_ONCE: usize = 2;

    /// The picture, if it is there. Otherwise [`Self::next`] gives it out.
    pub fn look(&mut self, id: i64) -> Option<T> {
        self.clock += 1;
        if let Some((seen, picture)) = self.loaded.get_mut(&id) {
            *seen = self.clock;
            return picture.clone();
        }
        if !self.loading.contains(&id) {
            self.waiting.retain(|&w| w != id);
            self.waiting.push_back(id);
            if self.waiting.len() > Self::WAIT {
                self.waiting.pop_front();
            }
        }
        None
    }

    /// The next one to load, unless enough are being loaded.
    pub fn next(&mut self) -> Option<i64> {
        if self.loading.len() >= Self::AT_ONCE {
            return None;
        }
        let id = self.waiting.pop_back()?;
        self.loading.push(id);
        Some(id)
    }

    pub fn arrived(&mut self, id: i64, picture: Option<T>) {
        self.loading.retain(|&l| l != id);
        self.clock += 1;
        self.loaded.insert(id, (self.clock, picture));
        if self.loaded.len() > Self::KEEP {
            let oldest = self.loaded.iter().min_by_key(|(_, (seen, _))| *seen);
            if let Some(id) = oldest.map(|(id, _)| *id) {
                self.loaded.remove(&id);
            }
        }
    }

    /// Ask again for those Android had no picture of: the file may have been
    /// half copied.
    pub fn retry_missing(&mut self) {
        self.loaded.retain(|_, (_, picture)| picture.is_some());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: i64, name: &str, folder: &str, added: i64, duration: f64) -> Entry {
        Entry {
            id,
            size: 1_500_000_000,
            duration,
            added,
            folder: folder.into(),
            name: name.into(),
        }
    }

    #[test]
    fn reads_the_list() {
        let list = parse("7\t1500\t90500\t12\tMovies\ta\tb.mkv\nbroken\n8\t-1\t0\t3\t\tc.mp4\n");
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].name, "a\tb.mkv");
        assert_eq!(list[0].duration, 90.5);
        assert_eq!(list[0].key(), "a\tb.mkv 1500");
        assert_eq!(list[1].details(), "");
        assert_eq!(entry(1, "x", "Movies", 0, 0.0).details(), "Movies · 1.5 GB");
    }

    #[test]
    fn sorts_and_filters() {
        let all = [
            entry(1, "Episode 10.mkv", "Series", 5, 100.0),
            entry(2, "episode 2.mkv", "Series", 9, 300.0),
            entry(3, "Beach.mp4", "Camera", 7, 20.0),
        ];
        assert_eq!(arrange(&all, None, Sort::Newest), [1, 2, 0]);
        assert_eq!(arrange(&all, None, Sort::Name), [2, 1, 0]);
        assert_eq!(arrange(&all, None, Sort::Longest), [1, 0, 2]);
        assert_eq!(arrange(&all, Some("Series"), Sort::Name), [1, 0]);
        assert_eq!(folders(&all), ["Camera", "Series"]);
        for s in Sort::ALL {
            assert_eq!(Sort::from_word(s.word()), s);
        }
    }

    #[test]
    fn finds_by_name() {
        let all = [
            entry(1, "My.Series.S01E10.mkv", "Series", 5, 0.0),
            entry(2, "my.series.s01e02.mkv", "Series", 9, 0.0),
            entry(3, "Лето на море.mp4", "Camera", 7, 0.0),
        ];
        let find = |words| search(&all, words, Sort::Name);
        assert_eq!(find("series"), [1, 0]);
        assert_eq!(find(" E10  SERIES "), [0]);
        assert_eq!(find("ЛЕТО"), [2]);
        assert_eq!(find("").len(), 3);
        assert!(find("camera").is_empty());

        assert_eq!(typed("", "Part", 0), "Part");
        assert_eq!(typed("two mkv", "ser", 4), "two sermkv");
        assert_eq!(typed("море", "а", 1), "мореа");
    }

    #[test]
    fn next_episode() {
        let all = [
            entry(1, "Episode 10.mkv", "Series", 5, 0.0),
            entry(2, "Episode 2.mkv", "Series", 9, 0.0),
            entry(3, "Episode 3.mkv", "Other", 7, 0.0),
            entry(4, "Episode 1.mkv", "Series", 7, 0.0),
        ];
        assert_eq!(neighbour(&all, 4, 1, false), Some(2));
        assert_eq!(neighbour(&all, 2, 1, false), Some(1));
        assert_eq!(neighbour(&all, 1, 1, false), None);
        assert_eq!(neighbour(&all, 1, -1, false), Some(2));
        assert_eq!(neighbour(&all, 4, -1, false), None);
        assert_eq!(neighbour(&all, 99, 1, false), None);
    }

    #[test]
    fn numbers_in_names() {
        assert_eq!(natural_cmp("a007b", "a7b"), Ordering::Equal);
        assert_eq!(natural_cmp("a", "a1"), Ordering::Less);
        assert_eq!(natural_cmp("я2", "Я10"), Ordering::Less);
    }

    #[test]
    fn pictures_latest_first_and_limited() {
        let mut t = Thumbs::<u8>::default();
        for id in 0..100 {
            assert_eq!(t.look(id), None);
        }
        assert_eq!((t.next(), t.next(), t.next()), (Some(99), Some(98), None));
        // Being loaded: not asked for twice.
        t.look(99);
        t.arrived(99, Some(1));
        assert_eq!(t.look(99), Some(1));
        assert_eq!(t.next(), Some(97));
        // No picture: not asked for again, until told to.
        t.arrived(98, None);
        assert_eq!(t.look(98), None);
        assert_eq!(t.next(), Some(96));
        t.arrived(97, None);
        t.arrived(96, None);
        t.retry_missing();
        t.look(98);
        assert_eq!(t.next(), Some(98));
        for id in 1000..1200 {
            t.look(99);
            t.arrived(id, Some(0));
        }
        assert_eq!(t.loaded.len(), Thumbs::<u8>::KEEP);
        assert_eq!(t.look(99), Some(1));
    }

    #[test]
    fn around_the_end() {
        assert_eq!(next_place(2, 1, 3, false), None);
        assert_eq!(next_place(2, 1, 3, true), Some(0));
        assert_eq!(next_place(0, -1, 3, true), Some(2));
        assert_eq!(next_place(1, 1, 3, false), Some(2));
        assert_eq!(next_place(0, 1, 0, true), None);
    }

    #[test]
    fn files_of_playlists() {
        let all = [
            entry(1, "Film.mkv", "Movies", 0, 0.0),
            entry(2, "Film.mkv", "Camera", 0, 0.0),
            entry(3, "Other.mp4", "Camera", 0, 0.0),
        ];
        assert_eq!(find_file(&all, "Film.mkv"), Some(1));
        assert_eq!(find_file(&all, "C:\\Camera\\film.MKV"), Some(2));
        assert_eq!(find_file(&all, "/home/x/Film.mkv"), Some(1));
        assert_eq!(find_file(&all, "None.mkv"), None);
        for e in &all {
            assert_eq!(find_file(&all, &file_for(&all, e)), Some(e.id));
        }
        assert_eq!(file_for(&all, &all[2]), "Other.mp4");
        assert_eq!(title("Film.mkv"), "Film");
        assert_eq!(title("Mr. Smith"), "Mr. Smith");
    }
}
