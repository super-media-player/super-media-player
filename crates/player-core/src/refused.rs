//! Online videos whose sound or picture the site refused.
//!
//! YouTube and others send the sound and the picture as two streams, each
//! with an address of its own from yt-dlp. Now and then the site refuses one
//! of them (HTTP 403). mpv then plays the other alone and never asks again:
//! a video without sound. Opening the link once more gets new addresses,
//! which nearly always work. How that is done is up to the app.

use std::time::Duration;

use crate::Player;
use crate::pieces::LIST;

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
        || is_piece_refusal(prefix, text)
}

/// The same for a piece of a video in many pieces ([`in_pieces`]). Without new
/// addresses FFmpeg then asks for all the others in vain.
fn is_piece_refusal(prefix: &str, text: &str) -> bool {
    prefix == "ffmpeg/demuxer"
        && text.starts_with("hls: Segment ")
        && text.contains("failed too many times, skipping")
}

/// FFmpeg notes that a new piece begins like a file of its own. That is so
/// for every piece of a video in many ([`in_pieces`]), and nothing is wrong.
pub fn is_piece_note(prefix: &str, text: &str) -> bool {
    prefix == "ffmpeg/demuxer"
        && [
            "Found duplicated MOOV Atom",
            "Found unknown-length element with ID 0x18538067",
            "Seek to desired resync point failed. Seeking to earliest point",
            "hls: Disabling http_",
        ]
        .iter()
        .any(|note| text.contains(note))
}

/// The error of a file that ended says that nothing of it could be played:
/// every stream was refused.
pub fn nothing_played(error: Option<&str>) -> bool {
    error.is_some_and(|e| e.contains("no audio or video data"))
}

/// The playing file is a livestream that just ended, put together from its
/// pieces. When one is refused, so are nearly always all those after it.
pub fn in_pieces(player: &Player) -> bool {
    player
        .get_string("stream-open-filename")
        .is_some_and(|s| s.contains(LIST))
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
        assert!(is_refusal(
            "ffmpeg/demuxer",
            "hls: Segment 7 of playlist 0 failed too many times, skipping\n"
        ));
        assert!(is_piece_note(
            "ffmpeg/demuxer",
            "mov,mp4,m4a,3gp,3g2,mj2: Found duplicated MOOV Atom. Skipped it\n"
        ));
        assert!(!is_piece_note(
            "ffmpeg/demuxer",
            "hls: Failed to open segment 7\n"
        ));
        assert!(nothing_played(Some("no audio or video data played")));
        assert!(!nothing_played(Some("loading failed")));
        assert!(!nothing_played(None));
    }
}
