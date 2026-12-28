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
    let Some((tag, version)) = newer_release_with_tag(&answer, current)? else {
        return Ok(None);
    };
    if tag.contains("..")
        || tag.contains(['/', '\\', '?', '#'])
        || tag.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Ok(None);
    }
    let prefix = format!("{FILES}{tag}/");
    let files = answer["assets"].as_array().into_iter().flatten();
    let file = files
        .filter(|a| a["state"] == "uploaded")
        .filter(|a| a["name"].as_str().is_some_and(|n| n.ends_with(ending)))
        .filter_map(|a| a["browser_download_url"].as_str())
        .find(|url| {
            url.starts_with(&prefix)
                && url.len() > prefix.len()
                && !url.contains("..")
                && !url.contains(['?', '#'])
                && !url.chars().any(|c| c.is_control() || c.is_whitespace())
        });
    Ok(file.map(|file| Release {
        version,
        file: file.to_owned(),
    }))
}

fn parse(answer: &str) -> Result<Value, String> {
    serde_json::from_str(answer).map_err(|e| e.to_string())
}

fn newer_release(answer: &Value, current: &str) -> Result<Option<String>, String> {
    Ok(newer_release_with_tag(answer, current)?.map(|(_, version)| version))
}

fn newer_release_with_tag(
    answer: &Value,
    current: &str,
) -> Result<Option<(String, String)>, String> {
    let tag = answer["tag_name"].as_str().ok_or("no version in reply")?;
    let latest = tag.trim_start_matches(['v', 'V']);
    Ok(is_newer(latest, current).then(|| (tag.to_owned(), latest.to_owned())))
}

struct ParsedVersion<'a> {
    core: Vec<u64>,
    pre: Option<&'a str>,
}

fn parse_version(v: &str) -> Option<ParsedVersion<'_>> {
    // Strip optional build metadata (+...) per SemVer.
    let v = v.trim().split('+').next()?;
    if v.is_empty() {
        return None;
    }
    let (core_str, pre) = match v.split_once('-') {
        Some((c, p)) => (c, Some(p)),
        None => (v, None),
    };
    let core: Vec<u64> = core_str
        .split('.')
        .map(|part| part.parse::<u64>().ok())
        .collect::<Option<Vec<_>>>()?;
    if core.is_empty() {
        return None;
    }
    Some(ParsedVersion { core, pre })
}

fn cmp_prerelease(a: &str, b: &str) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    let mut ai = a.split('.');
    let mut bi = b.split('.');
    loop {
        match (ai.next(), bi.next()) {
            (Some(ap), Some(bp)) => {
                let ord = match (ap.parse::<u64>(), bp.parse::<u64>()) {
                    (Ok(an), Ok(bn)) => an.cmp(&bn),
                    (Ok(_), Err(_)) => Ordering::Less,
                    (Err(_), Ok(_)) => Ordering::Greater,
                    (Err(_), Err(_)) => ap.cmp(bp),
                };
                if ord != Ordering::Equal {
                    return ord;
                }
            }
            (Some(_), None) => return Ordering::Greater,
            (None, Some(_)) => return Ordering::Less,
            (None, None) => return Ordering::Equal,
        }
    }
}

/// Versions are dot-separated numbers with optional SemVer `-prerelease`
/// suffixes ("0.69.0", "0.87.0-beta.1", yt-dlp's "2026.11.03"). Trailing
/// `.0` components compare equal ("1.0.0" == "1.0"), and a prerelease has
/// lower precedence than its matching final release.
pub fn is_newer(latest: &str, current: &str) -> bool {
    use std::cmp::Ordering;
    let Some(l) = parse_version(latest) else {
        return false;
    };
    if l.core.iter().all(|&n| n == 0) {
        return false;
    }
    let Some(c) = parse_version(current) else {
        return true;
    };
    let len = l.core.len().max(c.core.len());
    for i in 0..len {
        let ln = l.core.get(i).copied().unwrap_or(0);
        let cn = c.core.get(i).copied().unwrap_or(0);
        match ln.cmp(&cn) {
            Ordering::Greater => return true,
            Ordering::Less => return false,
            Ordering::Equal => {}
        }
    }
    match (l.pre, c.pre) {
        (None, None) => false,
        (None, Some(_)) => true,
        (Some(_), None) => false,
        (Some(lp), Some(cp)) => cmp_prerelease(lp, cp) == Ordering::Greater,
    }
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
    fn version_comparison_handles_prereleases_and_trailing_zeros() {
        assert!(!is_newer("0.87.0-beta.1", "0.87.0"));
        assert!(is_newer("0.87.0", "0.87.0-beta.1"));
        assert!(is_newer("0.87.0-beta.2", "0.87.0-beta.1"));
        assert!(is_newer("0.87.0-beta.10", "0.87.0-beta.2"));
        assert!(is_newer("0.87.0-rc.1", "0.87.0-beta.9"));
        assert!(!is_newer("0.87.0-beta.1", "0.87.0-beta.1"));
        assert!(!is_newer("1.0.0", "1.0"));
        assert!(!is_newer("1.0", "1.0.0"));
        assert!(is_newer("1.0.1", "1.0"));
        assert!(is_newer("2026.11.03.123456", "2026.11.03"));
        assert!(!is_newer("garbage", "0.87.0"));
        assert!(is_newer("0.87.0", ""));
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
        // Wrong tag, traversal, query, fragment, or control chars must be rejected.
        for bad in [
            format!("{FILES}v0.86.0/a-android.apk"),
            format!("{FILES}v0.87.0/../v0.86.0/a-android.apk"),
            format!("{FILES}v0.87.0/a-android.apk?foo=1"),
            format!("{FILES}v0.87.0/a-android.apk#frag"),
            format!("{FILES}v0.87.0/a-android.apk\\u000a"),
        ] {
            assert_eq!(of(&file("a-android.apk", "uploaded", &bad)), None, "{bad}");
        }
    }
}
