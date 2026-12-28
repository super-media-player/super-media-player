//! Pick up where you left off, by the same rules as the desktop app
//! (apps/desktop/src/resume.rs): long videos, and long audio such as podcasts,
//! but not songs and short clips.
//!
//! Kept in `resume.tsv` in the app's folder: `seconds<TAB>key` per line, the
//! latest first. Android hands over open files without a path, so the key is
//! the file's name and size.

use std::path::PathBuf;
use std::time::{Duration, Instant};

const MAX_ENTRIES: usize = 500;
const MIN_VIDEO_SECS: f64 = 5.0 * 60.0;
const MIN_AUDIO_SECS: f64 = 20.0 * 60.0;
/// Not worth resuming this close to either end.
const HEAD_SECS: f64 = 30.0;
const TAIL_SECS: f64 = 60.0;
const SAVE_EVERY: Duration = Duration::from_secs(10);

#[derive(Default)]
pub struct Positions {
    file: PathBuf,
    entries: Vec<(f64, String)>,
    dirty: bool,
    last_save: Option<Instant>,
}

impl Positions {
    pub fn load(file: PathBuf) -> Self {
        let entries = std::fs::read_to_string(&file)
            .map(|t| parse(&t))
            .unwrap_or_default();
        Self {
            file,
            entries,
            ..Default::default()
        }
    }

    pub fn get(&self, key: &str) -> Option<f64> {
        let key = clean(key);
        self.entries.iter().find(|(_, k)| *k == key).map(|e| e.0)
    }

    /// Where a file is now. Near its ends it is forgotten.
    pub fn playing(&mut self, key: &str, pos: f64, duration: f64, video: bool) {
        let min = if video {
            MIN_VIDEO_SECS
        } else {
            MIN_AUDIO_SECS
        };
        if duration < min {
            return;
        }
        let keep = pos > HEAD_SECS && pos < duration - TAIL_SECS;
        self.set(key, keep.then_some(pos));
    }

    pub fn forget(&mut self, key: &str) {
        self.set(key, None);
    }

    fn set(&mut self, key: &str, pos: Option<f64>) {
        let old = self.get(key);
        if old.is_none() && pos.is_none() {
            return;
        }
        let key = clean(key);
        self.entries.retain(|(_, k)| *k != key);
        if let Some(t) = pos {
            self.entries.insert(0, (t, key));
            self.entries.truncate(MAX_ENTRIES);
        }
        self.dirty = true;
    }

    /// Write when changed, at most every ten seconds unless `now`.
    pub fn save(&mut self, now: bool) {
        let due = self.last_save.is_none_or(|t| t.elapsed() > SAVE_EVERY);
        if !self.dirty || !(now || due) {
            return;
        }
        self.dirty = false;
        self.last_save = Some(Instant::now());
        let text: String = self
            .entries
            .iter()
            .map(|(t, k)| format!("{t:.1}\t{k}\n"))
            .collect();
        let tmp = self.file.with_extension("tsv.tmp");
        if let Err(e) = std::fs::write(&tmp, text).and_then(|()| std::fs::rename(&tmp, &self.file))
        {
            log::warn!("could not save the positions: {e}");
        }
    }
}

/// One line each, whatever is in a file's name.
fn clean(key: &str) -> String {
    key.replace(['\n', '\r'], " ")
}

fn parse(text: &str) -> Vec<(f64, String)> {
    text.lines()
        .filter_map(|l| {
            let (t, k) = l.split_once('\t')?;
            let t = t.parse::<f64>().ok().filter(|t| t.is_finite())?;
            (!k.is_empty()).then(|| (t, k.to_owned()))
        })
        .take(MAX_ENTRIES)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_long_files_and_not_near_the_ends() {
        let mut p = Positions::default();
        p.playing("clip", 60.0, 120.0, true);
        p.playing("song", 100.0, 300.0, false);
        assert!(p.entries.is_empty());
        p.playing("film", 10.0, 5400.0, true);
        assert_eq!(p.get("film"), None);
        p.playing("film", 600.0, 5400.0, true);
        assert_eq!(p.get("film"), Some(600.0));
        p.playing("film", 5390.0, 5400.0, true);
        assert_eq!(p.get("film"), None);
    }

    #[test]
    fn saved_and_loaded() {
        let file = std::env::temp_dir().join(format!("smp-resume-{}.tsv", std::process::id()));
        let mut p = Positions::load(file.clone());
        p.playing("a\nb 1", 100.0, 5400.0, true);
        p.playing("c\td", 200.0, 5400.0, true);
        p.save(true);
        let again = Positions::load(file.clone());
        assert_eq!(again.get("a\nb 1"), Some(100.0));
        assert_eq!(again.get("c\td"), Some(200.0));
        let _ = std::fs::remove_file(file);
        assert_eq!(parse("junk\nnan\tx\n12.5\tok\n"), [(12.5, "ok".into())]);
    }
}
