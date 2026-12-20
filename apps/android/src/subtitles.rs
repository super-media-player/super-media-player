//! Subtitle files the user opened for a video. Android lets the app read them
//! only once, so it keeps a copy for the next time the video is played.
//!
//! A folder for each video, with the file under its own name, as UTF-8.

use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use encoding_rs::Encoding;

/// So many videos have their file kept.
const MOST: usize = 200;
/// An empty file beside it: the video starts without it.
const OFF: &str = ".off";

pub struct SubtitleFiles {
    folder: PathBuf,
}

impl SubtitleFiles {
    pub fn new(folder: PathBuf) -> Self {
        Self { folder }
    }

    /// `key` as in resume.rs.
    fn of(&self, key: &str) -> PathBuf {
        // FNV-1a: the same in every version of the app.
        let hash = key.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| {
            (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
        });
        self.folder.join(format!("{hash:016x}"))
    }

    /// Write this file for the video. Then [`Self::keep`] it, or delete it
    /// when it can't be used: the one before is still there.
    pub fn write(&self, key: &str, name: &str, file: &[u8]) -> io::Result<PathBuf> {
        let folder = self.of(key);
        if !folder.exists() {
            self.make_room();
        }
        std::fs::create_dir_all(&folder)?;
        let path = folder.join(file_name(name));
        std::fs::write(&path, to_utf8(file))?;
        Ok(path)
    }

    /// From now on the video has this one instead of the one before.
    pub fn keep(&self, key: &str, file: &Path) {
        for other in std::fs::read_dir(self.of(key))
            .into_iter()
            .flatten()
            .flatten()
        {
            if other.path() != file {
                let _ = std::fs::remove_file(other.path());
            }
        }
    }

    /// The file, and whether the video starts with it.
    pub fn get(&self, key: &str) -> Option<(PathBuf, bool)> {
        let folder = self.of(key);
        let file = std::fs::read_dir(&folder)
            .ok()?
            .flatten()
            .find(|e| e.file_name() != OFF)?;
        Some((file.path(), !folder.join(OFF).exists()))
    }

    pub fn set_on(&self, key: &str, on: bool) {
        let off = self.of(key).join(OFF);
        let _ = if on {
            std::fs::remove_file(off)
        } else {
            std::fs::write(off, "")
        };
    }

    /// The oldest go.
    fn make_room(&self) {
        let Ok(all) = std::fs::read_dir(&self.folder) else {
            return;
        };
        let age = |e: &std::fs::DirEntry| e.metadata().and_then(|m| m.modified());
        let mut all: Vec<(SystemTime, PathBuf)> = all
            .flatten()
            .map(|e| (age(&e).unwrap_or(SystemTime::UNIX_EPOCH), e.path()))
            .collect();
        all.sort();
        for (_, folder) in all.iter().take((all.len() + 1).saturating_sub(MOST)) {
            let _ = std::fs::remove_dir_all(folder);
        }
    }
}

/// Without what would lead to another folder, and not too long for one.
fn file_name(name: &str) -> String {
    let name = name.replace(['/', '\\', '\0'], " ");
    let name = name.trim_start_matches(['.', ' ']);
    // The end stays: it tells what is in the file.
    let mut from = name.len().saturating_sub(200);
    while !name.is_char_boundary(from) {
        from += 1;
    }
    match &name[from..] {
        "" => "Subtitles".into(),
        name => name.into(),
    }
}

/// How sites often pack them.
pub fn is_zip(file: &[u8]) -> bool {
    file.starts_with(b"PK\x03\x04")
}

/// Older files are in the encoding of their country, without saying which.
fn to_utf8(file: &[u8]) -> Vec<u8> {
    if let Some((encoding, _)) = Encoding::for_bom(file) {
        return encoding.decode(file).0.into_owned().into_bytes();
    }
    // Pictures instead of text (`.sup`).
    if std::str::from_utf8(file).is_ok() || file.contains(&0) {
        return file.into();
    }
    // One broken letter doesn't make it another encoding.
    let text = String::from_utf8_lossy(file);
    let broken = text.matches('\u{fffd}').count();
    let special = text.chars().filter(|c| !c.is_ascii()).count();
    if broken * 10 < special {
        return text.into_owned().into_bytes();
    }
    let mut detector = chardetng::EncodingDetector::new(chardetng::Iso2022JpDetection::Allow);
    detector.feed(file, true);
    let encoding = detector.guess(None, chardetng::Utf8Detection::Deny);
    encoding.decode(file).0.into_owned().into_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROMANIAN: &str = "1\n00:00:01,000 --> 00:00:03,000\nBună seara! Ce faceţi aici, în mijlocul nopţii?\n\n2\n00:00:04,000 --> 00:00:06,000\nAşteptăm să vină maşina. Nu ştiu cât mai durează.\n";
    const RUSSIAN: &str = "1\n00:00:01,000 --> 00:00:03,000\nДобрый вечер! Что вы здесь делаете?\n\n2\n00:00:04,000 --> 00:00:06,000\nМы ждём машину.\n";
    const FRENCH: &str =
        "1\n00:00:01,000 --> 00:00:03,000\nÇa va? Où étiez-vous hier soir, après le dîner?\n";

    fn old(text: &str, encoding: &'static Encoding) -> Vec<u8> {
        let (bytes, _, lost) = encoding.encode(text);
        assert!(!lost && bytes != text.as_bytes());
        to_utf8(&bytes)
    }

    #[test]
    fn old_encodings() {
        use encoding_rs::{KOI8_R, WINDOWS_1250, WINDOWS_1251, WINDOWS_1252};
        let same = |text: &str, e| assert_eq!(String::from_utf8(old(text, e)).unwrap(), text);
        same(ROMANIAN, WINDOWS_1250);
        same(RUSSIAN, WINDOWS_1251);
        same(RUSSIAN, KOI8_R);
        same(FRENCH, WINDOWS_1252);
    }

    #[test]
    fn unicode() {
        assert_eq!(to_utf8(ROMANIAN.as_bytes()), ROMANIAN.as_bytes());
        let marked = format!("\u{feff}{RUSSIAN}");
        assert_eq!(to_utf8(marked.as_bytes()), RUSSIAN.as_bytes());
        let wide: Vec<u8> = marked.encode_utf16().flat_map(u16::to_le_bytes).collect();
        assert_eq!(to_utf8(&wide), RUSSIAN.as_bytes());
        let mut broken = RUSSIAN.as_bytes().to_vec();
        broken.push(0xd0);
        assert_eq!(to_utf8(&broken), format!("{RUSSIAN}\u{fffd}").as_bytes());
        // Pictures stay as they are.
        assert_eq!(to_utf8(b"PG\x00\xff\xfe"), b"PG\x00\xff\xfe");
    }

    #[test]
    fn kept_for_each_video() {
        let folder = std::env::temp_dir().join(format!("smp-subtitles-{}", std::process::id()));
        let files = SubtitleFiles::new(folder.clone());
        assert_eq!(files.get("film 1"), None);
        let first = files.write("film 1", "a.srt", b"a").unwrap();
        files.keep("film 1", &first);
        files.set_on("film 1", false);
        // One that can't be used changes nothing.
        let bad = files.write("film 1", "bad.srt", b"").unwrap();
        std::fs::remove_file(bad).unwrap();
        assert_eq!(files.get("film 1"), Some((first, false)));
        let file = files.write("film 1", "../b.srt", b"b").unwrap();
        files.keep("film 1", &file);
        assert_eq!(file.file_name().unwrap(), "b.srt".to_owned().as_str());
        assert_eq!(files.get("film 1"), Some((file.clone(), true)));
        assert_eq!(files.get("film 2"), None);
        files.set_on("film 1", false);
        assert_eq!(files.get("film 1"), Some((file.clone(), false)));
        files.set_on("film 1", true);
        assert_eq!(files.get("film 1"), Some((file, true)));
        for i in 0..MOST + 5 {
            files.write(&format!("other {i}"), "c.srt", b"c").unwrap();
        }
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), MOST);
        let _ = std::fs::remove_dir_all(folder);
    }

    #[test]
    fn names() {
        assert_eq!(file_name("Film.en.srt"), "Film.en.srt");
        assert_eq!(file_name("../.off"), "off");
        assert_eq!(file_name("/"), "Subtitles");
        let long = file_name(&format!("{}.srt", "ш".repeat(300)));
        assert!(long.len() <= 200 && long.ends_with(".srt"));
    }
}
