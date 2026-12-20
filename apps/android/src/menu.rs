//! What the menus say: the choices, and how each is called.

/// Again when it is over.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Repeat {
    #[default]
    Off,
    One,
    /// The playlist, or the video's folder.
    All,
}

impl Repeat {
    pub const ALL: [(Self, &'static str); 3] = [
        (Self::Off, "Off"),
        (Self::One, "This one, again and again"),
        (Self::All, "The whole playlist or folder"),
    ];
}

pub const SPEEDS: [f64; 8] = [0.5, 0.75, 1.0, 1.25, 1.5, 1.75, 2.0, 3.0];

pub fn speed(speed: f64) -> String {
    if speed == 1.0 {
        "Normal".into()
    } else {
        format!("{speed}×")
    }
}

/// Where the picture goes: name, then mpv's `panscan`, `keepaspect` and
/// `video-aspect-override`.
pub const SHAPES: [(&str, [&str; 3]); 5] = [
    ("Whole picture", ["0", "yes", "-1"]),
    ("Fill the screen, cut the edges", ["1", "yes", "-1"]),
    ("Stretch to the screen", ["0", "no", "-1"]),
    ("16:9", ["0", "yes", "16:9"]),
    ("4:3", ["0", "yes", "4:3"]),
];

/// Name, then FFmpeg's filters. The limiter keeps louder parts from crackling.
pub const SOUNDS: [(&str, &str); 5] = [
    ("Off", ""),
    (
        "More bass",
        "lavfi=[bass=g=7:f=110,alimiter=limit=0.95:level=false]",
    ),
    (
        "More treble",
        "lavfi=[treble=g=6:f=4000,alimiter=limit=0.95:level=false]",
    ),
    (
        "Clear voices",
        "lavfi=[highpass=f=90,equalizer=f=250:t=q:w=1:g=-3,equalizer=f=2500:t=q:w=1:g=5,alimiter=limit=0.95:level=false]",
    ),
    (
        "Night: quiet parts louder, loud parts quieter",
        "lavfi=[acompressor=threshold=0.05:ratio=6:attack=5:release=300:makeup=4:knee=4]",
    ),
];

/// The most lines a video from the internet comes with. 0: no limit.
pub const QUALITIES: [(u32, &str); 5] = [
    (360, "Up to 360p, for little data"),
    (480, "Up to 480p"),
    (720, "Up to 720p"),
    (1080, "Up to 1080p"),
    (0, "The best there is"),
];

/// yt-dlp's words for it.
pub fn quality(lines: u32) -> String {
    match lines {
        0 => "bv*+ba/b".into(),
        n => format!("bv*[height<=?{n}]+ba/b[height<=?{n}]/b"),
    }
}

/// The same for a video that goes to a TV: one that it plays as it is, if the
/// site has it.
pub fn quality_for_tv(lines: u32) -> String {
    let height = match lines {
        0 => String::new(),
        n => format!("[height<=?{n}]"),
    };
    format!(
        "bv*[vcodec^=avc1]{height}+ba[acodec^=mp4a]/b[vcodec^=avc1]{height}/{}",
        quality(lines)
    )
}

/// What happens when a sponsor comes, the usual one first.
pub const SPONSOR_SKIPS: [(&str, &str); 3] = [
    ("button", "Show a button to skip it"),
    ("auto", "Skip it by itself"),
    ("off", "Nothing"),
];

/// How much counts as one (online::sponsor). The usual one first.
pub const SPONSOR_KINDS: [(&str, &str); 3] = [
    ("promotion", "Sponsors, self-promotion, reminders"),
    ("sponsors", "Only sponsors"),
    ("all", "Also intros, endings, parts without music"),
];

/// How files go to a TV.
pub const CAST_QUALITIES: [(&str, &str); 3] = [
    ("auto", "Automatic"),
    ("original", "Always as they are"),
    ("convert", "Always converted"),
];

/// When to stop by itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Sleep {
    #[default]
    Off,
    /// In this many minutes.
    In(u64),
    /// When what plays now is over.
    AtEnd,
}

impl Sleep {
    pub const ALL: [Self; 7] = [
        Self::Off,
        Self::In(15),
        Self::In(30),
        Self::In(45),
        Self::In(60),
        Self::In(90),
        Self::AtEnd,
    ];

    pub fn name(self) -> String {
        match self {
            Self::Off => "Off".into(),
            Self::In(60) => "1 hour".into(),
            Self::In(m) => format!("{m} minutes"),
            Self::AtEnd => "At the end of this one".into(),
        }
    }
}

/// "+0.3 s", "0".
pub fn delay(seconds: f64) -> String {
    let tenths = (seconds * 10.0).round() as i64;
    match tenths {
        0 => "0 s".into(),
        t => format!("{:+.1} s", t as f64 / 10.0),
    }
}

/// How long until the sleep timer, in words.
pub fn left(seconds: u64) -> String {
    match seconds.div_ceil(60) {
        0 | 1 => "1 minute left".into(),
        m => format!("{m} minutes left"),
    }
}

/// Names with these words in them, in any order, capitals or not.
pub fn has_words(name: &str, words: &str) -> bool {
    let name = name.to_lowercase();
    words
        .to_lowercase()
        .split_whitespace()
        .all(|w| name.contains(w))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn in_words() {
        assert_eq!(speed(1.0), "Normal");
        assert_eq!(speed(1.25), "1.25×");
        assert_eq!(delay(0.3), "+0.3 s");
        assert_eq!(delay(-0.1 - 0.1), "-0.2 s");
        assert_eq!(delay(0.1 - 0.1), "0 s");
        assert_eq!(left(61), "2 minutes left");
        assert_eq!(left(3), "1 minute left");
        assert_eq!(Sleep::In(60).name(), "1 hour");
        assert!(quality_for_tv(720).starts_with("bv*[vcodec^=avc1][height<=?720]+ba"));
        assert!(quality_for_tv(0).ends_with(&quality(0)));
        assert!(quality(720).contains("height<=?720"));
        assert!(has_words("United Kingdom", "king UNI") && !has_words("Oman", "r"));
    }
}
