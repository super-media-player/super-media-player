//! What the user chose, kept in `settings.txt` in the app's folder:
//! `name=value` per line.

use std::path::PathBuf;

use crate::library::Sort;
use crate::menu::{CAST_QUALITIES, SOUNDS, SPONSOR_KINDS, SPONSOR_SKIPS};

#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    pub order: Sort,
    /// When a video ends, play the next one of its folder.
    pub play_next: bool,
    /// Leaving the app leaves a small window with the video, not only its sound.
    pub float: bool,
    /// The most lines of videos from the internet, 0 for all of them.
    pub quality: u32,
    /// Stations of this country (its code), "all", or `None`: where the phone is.
    pub country: Option<String>,
    /// How large subtitles are, in percent.
    pub subtitle_size: i32,
    /// Look for newer versions of yt-dlp.
    pub update_ytdl: bool,
    /// Say so when a newer version of the app is out.
    pub tell_new: bool,
    /// But not about this one.
    pub skip_version: String,
    /// The place in [`crate::menu::SOUNDS`].
    pub sound: usize,
    /// The first words of [`SPONSOR_SKIPS`], [`SPONSOR_KINDS`] and
    /// [`CAST_QUALITIES`].
    pub sponsors: &'static str,
    pub sponsor_kinds: &'static str,
    pub cast_quality: &'static str,
    /// Of a TV, as it was typed last.
    pub cast_address: String,
    file: PathBuf,
}

impl Settings {
    pub fn load(file: PathBuf) -> Self {
        let text = std::fs::read_to_string(&file).unwrap_or_default();
        Self::parse(&text, file)
    }

    fn parse(text: &str, file: PathBuf) -> Self {
        let value = |name: &str| {
            text.lines()
                .filter_map(|l| l.split_once('='))
                .find(|(n, _)| *n == name)
                .map(|(_, v)| v.trim())
        };
        let one_of = |name: &str, all: &[(&'static str, &str)]| {
            let now = value(name);
            let known = all.iter().find(|(word, _)| now == Some(word));
            known.unwrap_or(&all[0]).0
        };
        let number = |name: &str| value(name)?.parse::<u32>().ok();
        Self {
            order: value("order").map(Sort::from_word).unwrap_or_default(),
            play_next: value("play-next") != Some("no"),
            float: value("float") != Some("no"),
            quality: number("quality").unwrap_or(1080),
            country: value("country")
                .filter(|c| !c.is_empty())
                .map(str::to_owned),
            subtitle_size: number("subtitle-size").unwrap_or(100).clamp(50, 200) as i32,
            update_ytdl: value("update-yt-dlp") != Some("no"),
            tell_new: value("tell-new-versions") != Some("no"),
            skip_version: value("skip-version").unwrap_or_default().to_owned(),
            sound: number("sound").unwrap_or(0) as usize % SOUNDS.len(),
            sponsors: one_of("sponsors", &SPONSOR_SKIPS),
            sponsor_kinds: one_of("sponsor-kinds", &SPONSOR_KINDS),
            cast_quality: one_of("cast-quality", &CAST_QUALITIES),
            cast_address: value("cast-address").unwrap_or_default().to_owned(),
            file,
        }
    }

    fn text(&self) -> String {
        let word = |yes| if yes { "yes" } else { "no" };
        format!(
            "order={}\nplay-next={}\nfloat={}\nquality={}\ncountry={}\nsubtitle-size={}\nsound={}\nupdate-yt-dlp={}\ntell-new-versions={}\nskip-version={}\nsponsors={}\nsponsor-kinds={}\ncast-quality={}\ncast-address={}\n",
            self.order.word(),
            word(self.play_next),
            word(self.float),
            self.quality,
            self.country.as_deref().unwrap_or_default(),
            self.subtitle_size,
            self.sound,
            word(self.update_ytdl),
            word(self.tell_new),
            self.skip_version,
            self.sponsors,
            self.sponsor_kinds,
            self.cast_quality,
            self.cast_address,
        )
    }

    pub fn save(&self) -> std::io::Result<()> {
        let tmp = self.file.with_extension("txt.tmp");
        std::fs::write(&tmp, self.text())?;
        std::fs::rename(&tmp, &self.file)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_and_loaded() {
        let new = Settings::parse("", PathBuf::new());
        assert!(new.tell_new && new.skip_version.is_empty());
        assert!(new.play_next && new.float && new.order == Sort::Newest);
        assert!(new.sponsors == "button" && new.sponsor_kinds == "promotion");
        assert!(new.cast_quality == "auto");
        let changed = Settings {
            order: Sort::Name,
            play_next: false,
            float: false,
            quality: 0,
            country: Some("MD".into()),
            subtitle_size: 130,
            sound: 3,
            update_ytdl: false,
            tell_new: false,
            skip_version: "0.87.0".into(),
            sponsors: "auto",
            sponsor_kinds: "all",
            cast_quality: "convert",
            cast_address: "192.168.1.30".into(),
            file: PathBuf::new(),
        };
        assert_eq!(Settings::parse(&changed.text(), PathBuf::new()), changed);
        assert_eq!(Settings::parse("junk\norder=?\n", PathBuf::new()), new);
    }
}
