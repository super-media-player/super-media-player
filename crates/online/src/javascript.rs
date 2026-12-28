//! JavaScript for yt-dlp, as a way out: YouTube hides some videos behind it.
//! QuickJS, which the packages have, takes over ten seconds each time, and
//! nearly all videos play without it. So it is used only when that failed.

use std::path::Path;

/// `problem` is yt-dlp's message from the quick way without JavaScript. When
/// that names another reason, JavaScript changes nothing.
pub fn may_help(url: &str, problem: &str) -> bool {
    let host = crate::host(url);
    let host = host.split(':').next().unwrap_or(host).to_ascii_lowercase();
    let youtube = ["youtube.com", "youtu.be"]
        .iter()
        .any(|site| host == *site || host.ends_with(&format!(".{site}")));
    let other_reason = [
        "not a bot",
        "Private video",
        "confirm your age",
        "available in your country",
        "geo restrict",
        "Unsupported URL",
        "resolve",
        "timed out",
        "Network is unreachable",
        "has been removed",
        "account associated with this video",
        "live event will begin",
        "Premieres in",
    ]
    .iter()
    .any(|words| problem.contains(words));
    youtube && !other_reason
}

/// yt-dlp's option `js-runtimes` for the QuickJS program there.
pub fn quickjs(program: &Path) -> String {
    format!("quickjs:{}", program.display())
}

/// The same for mpv's list `ytdl-raw-options`. With its length: the path may
/// have signs that mean something to mpv.
pub fn raw_option(runtime: &str) -> String {
    format!("js-runtimes=%{}%{runtime}", runtime.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn when_it_helps() {
        let video = "https://www.youtube.com/watch?v=x";
        // The address was refused, and yt-dlp had nothing to say.
        assert!(may_help(video, ""));
        let formats = "ERROR: [youtube] x: Requested format is not available";
        assert!(may_help(video, formats));
        assert!(may_help("https://youtu.be/x", formats));
        assert!(may_help("https://www.youtube.com:443/watch?v=x", formats));
        assert!(may_help("https://youtu.be:443/x", formats));
        assert!(!may_help("https://vimeo.com/1", formats));
        assert!(!may_help("https://notyoutube.com:443/watch?v=x", formats));
        let bot = "ERROR: [youtube] x: Sign in to confirm you’re not a bot. This helps";
        assert!(!may_help(video, bot));
        let offline = "ERROR: Failed to resolve 'www.youtube.com'";
        assert!(!may_help(video, offline));
        let soon = "ERROR: [youtube] x: This live event will begin in 3 hours.";
        assert!(!may_help(video, soon));
    }

    #[test]
    fn options() {
        let runtime = quickjs(Path::new("/a b/c,d"));
        assert_eq!(runtime, "quickjs:/a b/c,d");
        assert_eq!(raw_option(&runtime), "js-runtimes=%16%quickjs:/a b/c,d");
    }
}
