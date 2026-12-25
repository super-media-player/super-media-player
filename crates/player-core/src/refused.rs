//! Online videos whose sound or picture the site refused.
//!
//! YouTube and others send the sound and the picture as two streams, each
//! with an address of its own from yt-dlp. Now and then the site refuses one
//! of them (HTTP 403). mpv then plays the other alone and never asks again:
//! a video without sound. Opening the link once more gets new addresses,
//! which nearly always work. How that is done is up to the app.

use std::time::Duration;

use crate::Player;

/// Times a link is opened again before giving up.
pub const MAX_TRIES: u32 = 2;
/// The same for a video in pieces ([`in_pieces`]). YouTube stops sending some
/// of them after about 30 seconds, for all their addresses at once, so new
/// addresses may be of that kind again.
pub const MAX_TRIES_PIECES: u32 = 5;
/// A video in pieces that got this far had good addresses: the tries count
/// anew.
pub const LASTED: Duration = Duration::from_secs(60);
/// How long after a refusal, with the rest playing, to look at what is
/// missing.
pub const SETTLE: Duration = Duration::from_millis(1500);

/// A line of mpv's log says that a stream of an online video didn't open.
/// Maybe only its subtitles: [`missing`] tells.
pub fn is_refusal(prefix: &str, text: &str) -> bool {
    prefix == "timeline" && text.contains("failed to load segment")
}

/// The error of a file that ended says that nothing of it could be played:
/// every stream was refused.
pub fn nothing_played(error: Option<&str>) -> bool {
    error.is_some_and(|e| e.contains("no audio or video data"))
}

/// The playing file is a livestream that just ended, put together from its
/// pieces. When one is refused, mpv plays none of those after it.
pub fn in_pieces(player: &Player) -> bool {
    player
        .get_string("stream-open-filename")
        .is_some_and(|s| s.starts_with("edl://") && s.contains("edl://!mp4_dash;"))
}

/// What a selected track of the playing file should have by now, but hasn't:
/// "sound" or "picture".
pub fn missing(player: &Player) -> Option<&'static str> {
    let selected = |prop| {
        player
            .get_string(prop)
            .is_some_and(|id| id.parse::<i64>().is_ok())
    };
    // `video-params` won't do: yt-dlp's word for the size is in it.
    if selected("aid") && player.get_string("audio-params/samplerate").is_none() {
        Some("sound")
    } else if selected("vid") && player.get_string("video-out-params/w").is_none() {
        Some("picture")
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_a_refused_stream() {
        assert!(is_refusal("timeline", "failed to load segment\n"));
        assert!(!is_refusal("ffmpeg", "https: HTTP error 403 Forbidden\n"));
        assert!(nothing_played(Some("no audio or video data played")));
        assert!(!nothing_played(Some("loading failed")));
        assert!(!nothing_played(None));
    }
}
