//! How sound and subtitle tracks are named in the list to choose from.

/// The languages films mostly come in: file codes, then the name.
const LANGUAGES: &[(&[&str], &str)] = &[
    (&["en", "eng"], "English"),
    (&["ar", "ara"], "Arabic"),
    (&["bg", "bul"], "Bulgarian"),
    (&["cs", "cze", "ces"], "Czech"),
    (&["da", "dan"], "Danish"),
    (&["de", "ger", "deu"], "German"),
    (&["el", "gre", "ell"], "Greek"),
    (&["es", "spa"], "Spanish"),
    (&["fi", "fin"], "Finnish"),
    (&["fr", "fre", "fra"], "French"),
    (&["he", "heb"], "Hebrew"),
    (&["hi", "hin"], "Hindi"),
    (&["hr", "hrv"], "Croatian"),
    (&["hu", "hun"], "Hungarian"),
    (&["id", "ind"], "Indonesian"),
    (&["it", "ita"], "Italian"),
    (&["ja", "jpn"], "Japanese"),
    (&["ko", "kor"], "Korean"),
    (&["nl", "dut", "nld"], "Dutch"),
    (&["no", "nor", "nb", "nob"], "Norwegian"),
    (&["pl", "pol"], "Polish"),
    (&["pt", "por"], "Portuguese"),
    (&["ro", "rum", "ron"], "Romanian"),
    (&["ru", "rus"], "Russian"),
    (&["sk", "slo", "slk"], "Slovak"),
    (&["sr", "srp"], "Serbian"),
    (&["sv", "swe"], "Swedish"),
    (&["th", "tha"], "Thai"),
    (&["tr", "tur"], "Turkish"),
    (&["uk", "ukr"], "Ukrainian"),
    (&["vi", "vie"], "Vietnamese"),
    (&["zh", "chi", "zho"], "Chinese"),
];

fn language(code: &str) -> Option<String> {
    let lower = code.to_lowercase();
    // "pt-BR" is Portuguese all the same; the region stays readable.
    let (main, region) = match lower.split_once(['-', '_']) {
        Some((m, _)) => (m, code.get(m.len() + 1..)),
        None => (lower.as_str(), None),
    };
    if matches!(main, "" | "und" | "mis" | "zxx") {
        return None;
    }
    let name = LANGUAGES
        .iter()
        .find(|(codes, _)| codes.contains(&main))
        .map_or(code, |(_, name)| name);
    Some(match region {
        Some(r) if name != code => format!("{name} ({r})"),
        _ => name.to_owned(),
    })
}

/// "English · Commentary · 5.1"; `number` counts from 1 within its list.
pub fn label(
    number: usize,
    lang: Option<&str>,
    title: Option<&str>,
    channels: Option<&str>,
) -> String {
    let lang = lang.and_then(language);
    let title = title
        .map(str::trim)
        .filter(|t| !t.is_empty() && lang.as_deref() != Some(t));
    let named = lang.is_some() || title.is_some();
    let mut parts: Vec<String> = Vec::new();
    if !named {
        parts.push(format!("Track {number}"));
    }
    parts.extend(lang);
    parts.extend(title.map(str::to_owned));
    // mpv writes e.g. "5.1(side)".
    parts.extend(
        channels
            .map(|c| c.split('(').next().unwrap_or(c).to_owned())
            .filter(|c| !c.is_empty() && !c.starts_with("unknown")),
    );
    parts.join(" · ")
}

/// What to tell the user about yt-dlp's message, if there was one.
pub fn ytdl_problem(message: &str) -> Option<&'static str> {
    let has = |words: &str| message.contains(words);
    Some(match () {
        () if message.is_empty() => return None,
        () if has("not a bot") => {
            "YouTube did not give out this video: it wants a sign-in to see that no robot is asking. Try again later, or over another connection."
        }
        () if has("Private video") => "This video is private.",
        () if has("confirm your age") => "This video needs a sign-in, because of its age limit.",
        () if has("available in your country") || has("geo restrict") => {
            "This video can't be watched in this country."
        }
        () if has("Unsupported URL") => "There is no video behind this link.",
        () if has("Unable to download") || has("resolve") || has("timed out") => {
            "The site can't be reached. Check the connection, or try again later."
        }
        () => "The video behind this link can't be played.",
    })
}

/// YouTube hides some videos behind JavaScript. `problem` is yt-dlp's message
/// from the quick way without it. When that names another reason, JavaScript
/// changes nothing.
pub fn javascript_may_help(url: &str, problem: &str) -> bool {
    let host = online::host(url).to_lowercase();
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
    ]
    .iter()
    .any(|words| problem.contains(words));
    youtube && !other_reason
}

/// Sites whose links lead to a page, not to the video: only yt-dlp finds it.
pub fn needs_ytdl(url: &str) -> bool {
    let host = online::host(url).to_lowercase();
    [
        "youtube.com",
        "youtu.be",
        "vimeo.com",
        "twitch.tv",
        "soundcloud.com",
        "tiktok.com",
    ]
    .iter()
    .any(|site| host == *site || host.ends_with(&format!(".{site}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels() {
        assert_eq!(
            label(1, Some("eng"), Some("Commentary"), Some("5.1(side)")),
            "English · Commentary · 5.1"
        );
        assert_eq!(label(2, None, None, Some("stereo")), "Track 2 · stereo");
        assert_eq!(label(3, Some("und"), Some(" "), None), "Track 3");
        assert_eq!(label(1, Some("ron"), Some("Romanian"), None), "Romanian");
        assert_eq!(label(1, Some("pt-BR"), None, None), "Portuguese (BR)");
        assert_eq!(label(1, Some("xyz"), None, None), "xyz");
    }

    #[test]
    fn problems() {
        assert_eq!(ytdl_problem(""), None);
        let bot = "ERROR: [youtube] x: Sign in to confirm you’re not a bot. This helps";
        assert!(ytdl_problem(bot).unwrap().contains("robot"));
        assert!(ytdl_problem("ERROR: something new").is_some());
    }

    #[test]
    fn when_javascript_helps() {
        let video = "https://www.youtube.com/watch?v=x";
        // The address was refused, and yt-dlp had nothing to say.
        assert!(javascript_may_help(video, ""));
        let formats = "ERROR: [youtube] x: Requested format is not available";
        assert!(javascript_may_help(video, formats));
        assert!(javascript_may_help("https://youtu.be/x", formats));
        assert!(!javascript_may_help("https://vimeo.com/1", formats));
        let bot = "ERROR: [youtube] x: Sign in to confirm you’re not a bot. This helps";
        assert!(!javascript_may_help(video, bot));
        let offline = "ERROR: Failed to resolve 'www.youtube.com'";
        assert!(!javascript_may_help(video, offline));
    }

    #[test]
    fn video_sites() {
        assert!(needs_ytdl("https://www.youtube.com/watch?v=x"));
        assert!(needs_ytdl("https://youtu.be/x"));
        assert!(!needs_ytdl("https://notyoutube.com/a.mp4"));
    }
}
