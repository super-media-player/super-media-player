//! Is a newer version of the player out? Its releases are on GitHub.

use serde_json::Value;

/// What GitHub says about the newest release.
pub const LATEST: &str =
    "https://api.github.com/repos/super-media-player/super-media-player/releases/latest";
/// The same for people.
pub const PAGE: &str = "https://github.com/super-media-player/super-media-player/releases/latest";
/// Where its files are.
const FILES: &str = "https://github.com/super-media-player/super-media-player/releases/download/";

/// A version and where its file is.
#[derive(Clone, Debug, PartialEq)]
pub struct Release {
    pub version: String,
    pub file: String,
}

/// The version ("0.69.0") in the answer from [`LATEST`], when it is newer than
/// this one.
pub fn newer(answer: &str, current: &str) -> Result<Option<String>, String> {
    newer_release(&parse(answer)?, current)
}

/// The same for one kind of package, by the end of its file's name. `None` also
/// when the release has no such file (yet).
pub fn newer_with_file(
    answer: &str,
    current: &str,
    ending: &str,
) -> Result<Option<Release>, String> {
    let answer = parse(answer)?;
    let Some(version) = newer_release(&answer, current)? else {
        return Ok(None);
    };
    let files = answer["assets"].as_array().into_iter().flatten();
    let file = files
        .filter(|a| a["state"] == "uploaded")
        .filter(|a| a["name"].as_str().is_some_and(|n| n.ends_with(ending)))
        .filter_map(|a| a["browser_download_url"].as_str())
        .find(|url| url.starts_with(FILES));
    Ok(file.map(|file| Release {
        version,
        file: file.to_owned(),
    }))
}

fn parse(answer: &str) -> Result<Value, String> {
    serde_json::from_str(answer).map_err(|e| e.to_string())
}

fn newer_release(answer: &Value, current: &str) -> Result<Option<String>, String> {
    let tag = answer["tag_name"].as_str().ok_or("no version in reply")?;
    let latest = tag.trim_start_matches(['v', 'V']);
    Ok(is_newer(latest, current).then(|| latest.to_owned()))
}

/// Versions are numbers with dots ("0.69.0", yt-dlp's "2026.11.03"), so newer
/// means greater number by number.
pub fn is_newer(latest: &str, current: &str) -> bool {
    let parse = |v: &str| -> Vec<u64> { v.split('.').map(|p| p.parse().unwrap_or(0)).collect() };
    let (l, c) = (parse(latest), parse(current));
    !l.iter().all(|&n| n == 0) && l > c
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answer(files: &str) -> String {
        format!(r#"{{"tag_name":"v0.87.0","assets":[{files}]}}"#)
    }

    #[test]
    fn a_newer_version() {
        assert_eq!(newer(&answer(""), "0.86.0"), Ok(Some("0.87.0".into())));
        assert_eq!(newer(&answer(""), "0.87.0"), Ok(None));
        assert_eq!(newer(&answer(""), "0.100.0"), Ok(None));
        assert!(newer("{}", "0.86.0").is_err());
        assert!(newer("<html>", "0.86.0").is_err());
    }

    #[test]
    fn only_with_the_file() {
        let of = |files: &str| newer_with_file(&answer(files), "0.86.0", "-android.apk").unwrap();
        let url = format!("{FILES}v0.87.0/a-android.apk");
        let file = |name: &str, state: &str, url: &str| {
            format!(r#"{{"name":"{name}","state":"{state}","browser_download_url":"{url}"}}"#)
        };
        let found = of(&file("a-android.apk", "uploaded", &url)).unwrap();
        assert_eq!(
            (found.version.as_str(), found.file),
            ("0.87.0", url.clone())
        );
        assert_eq!(of(""), None);
        assert_eq!(of(&file("a.deb", "uploaded", &url)), None);
        // Not there yet, or from elsewhere.
        assert_eq!(of(&file("a-android.apk", "starter", &url)), None);
        let elsewhere = "https://example.com/a-android.apk";
        assert_eq!(of(&file("a-android.apk", "uploaded", elsewhere)), None);
    }
}
