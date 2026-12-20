//! The user's playlists: a folder with an ordinary M3U8 file for each, the
//! kind the desktop app and other players read and write too.
//!
//! Videos of the phone stand in them by name only. Their addresses on a phone
//! mean nothing elsewhere; by name the app finds them on every phone, and a
//! computer finds them when they lie beside the playlist.

use std::io;
use std::path::{Path, PathBuf};

use online::playlist::{self, Entry};

use crate::library::natural_cmp;

pub struct Playlists {
    folder: PathBuf,
}

impl Playlists {
    pub fn new(folder: PathBuf) -> Self {
        Self { folder }
    }

    /// By name.
    pub fn names(&self) -> Vec<String> {
        let files = std::fs::read_dir(&self.folder).into_iter().flatten();
        let mut names: Vec<String> = files
            .filter_map(|f| {
                let name = f.ok()?.file_name().into_string().ok()?;
                Some(name.strip_suffix(".m3u8")?.to_owned())
            })
            .collect();
        names.sort_by(|a, b| natural_cmp(a, b).then_with(|| a.cmp(b)));
        names
    }

    pub fn file(&self, name: &str) -> PathBuf {
        self.folder.join(format!("{name}.m3u8"))
    }

    pub fn load(&self, name: &str) -> Vec<Entry> {
        let bytes = std::fs::read(self.file(name)).unwrap_or_default();
        playlist::parse(&bytes, Path::new(""))
    }

    pub fn save(&self, name: &str, entries: &[Entry]) -> io::Result<()> {
        std::fs::create_dir_all(&self.folder)?;
        // By way of a second file: a full phone must not cost the old one.
        let new = self.folder.join("new");
        std::fs::write(&new, playlist::write_m3u(entries))?;
        std::fs::rename(&new, self.file(name))
    }

    /// False when it is in there already.
    pub fn add(&self, name: &str, entry: &Entry) -> io::Result<bool> {
        let mut entries = self.load(name);
        if entries.iter().any(|e| e.file == entry.file) {
            return Ok(false);
        }
        entries.push(entry.clone());
        self.save(name, &entries)?;
        Ok(true)
    }

    /// Gives the name it got: another number when there is one called so.
    pub fn create(&self, name: &str, entries: &[Entry]) -> io::Result<String> {
        let name = self.free(&clean(name));
        self.save(&name, entries)?;
        Ok(name)
    }

    /// From a file. The same one again doesn't make a second playlist.
    pub fn import(&self, name: &str, entries: &[Entry]) -> io::Result<String> {
        let wanted = clean(name);
        if self.load(&wanted) == entries {
            return Ok(wanted);
        }
        self.create(name, entries)
    }

    pub fn rename(&self, old: &str, new: &str) -> io::Result<String> {
        let new = clean(new);
        if new == old {
            return Ok(new);
        }
        let new = self.free(&new);
        std::fs::rename(self.file(old), self.file(&new))?;
        Ok(new)
    }

    pub fn delete(&self, name: &str) -> io::Result<()> {
        std::fs::remove_file(self.file(name))
    }

    fn free(&self, name: &str) -> String {
        let numbered = (2..).map(|n| format!("{name} {n}"));
        std::iter::once(name.to_owned())
            .chain(numbered)
            .find(|n| !self.file(n).exists())
            .unwrap_or_default()
    }
}

/// What every system takes as a file's name.
fn clean(name: &str) -> String {
    let allowed = |c: char| {
        if c.is_control() || r#"/\:*?"<>|"#.contains(c) {
            ' '
        } else {
            c
        }
    };
    let name: String = name.chars().map(allowed).collect();
    let words: Vec<&str> = name.split_whitespace().collect();
    let mut name = words.join(" ").trim_matches('.').to_owned();
    // Names have at most 255 bytes.
    while name.len() > 180 {
        name.pop();
    }
    match name.trim() {
        "" => "Playlist".into(),
        name => name.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(file: &str) -> Entry {
        Entry {
            file: file.into(),
            title: Some("T".into()),
        }
    }

    #[test]
    fn kept_as_files() {
        let folder = std::env::temp_dir().join(format!("smp-lists-{}", std::process::id()));
        let lists = Playlists::new(folder.clone());
        assert!(lists.names().is_empty());
        assert_eq!(lists.create("Morning", &[]).unwrap(), "Morning");
        assert!(lists.add("Morning", &entry("http://a/b")).unwrap());
        assert!(!lists.add("Morning", &entry("http://a/b")).unwrap());
        assert!(lists.add("Morning", &entry("Film.mkv")).unwrap());
        assert_eq!(
            lists.load("Morning"),
            [entry("http://a/b"), entry("Film.mkv")]
        );
        let same = lists.load("Morning");
        assert_eq!(lists.import("Morning", &same).unwrap(), "Morning");
        assert_eq!(lists.import("Morning", &same[..1]).unwrap(), "Morning 2");
        assert_eq!(lists.rename("Morning 2", "AC/DC").unwrap(), "AC DC");
        assert_eq!(lists.rename("AC DC", "Morning").unwrap(), "Morning 2");
        assert_eq!(lists.names(), ["Morning", "Morning 2"]);
        lists.delete("Morning").unwrap();
        assert_eq!(lists.names(), ["Morning 2"]);
        let _ = std::fs::remove_dir_all(folder);
    }

    #[test]
    fn names_for_files() {
        assert_eq!(clean(" a/b: c?\n"), "a b c");
        assert_eq!(clean("../.."), "Playlist");
        assert_eq!(clean(""), "Playlist");
        assert!(clean(&"ș".repeat(300)).len() <= 180);
    }
}
