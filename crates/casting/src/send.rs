//! What both apps do alike with the file that plays: describe it for
//! [`convert::plan`], and offer it to the device.

use std::sync::{Arc, OnceLock};

use player_core::{Player, Value};

use crate::convert::{self, AudioTrack, Job, Plan, Source, SubTrack, VideoOut, VideoTrack};
use crate::server::{Content, Item, Lazy, Server};
use crate::session::Media;

/// Subtitles read out of a file, once for all starts of it.
pub type Cues = Arc<OnceLock<Vec<convert::Cue>>>;

/// What mpv has open at `path`. The names, the cover and what a web site
/// needs are for the caller to add. `hidden`: the picture counts even when
/// mpv doesn't show it now (no window).
pub fn describe(p: &Player, path: &str, hidden: bool) -> Source {
    let list = p.get_value("track-list").unwrap_or_default();
    let tracks = list.as_array();
    let text = |t: &Value, k: &str| t.get(k).and_then(Value::as_str).unwrap_or("").to_owned();
    let int = |t: &Value, k: &str| t.get(k).and_then(Value::as_i64);
    let flag = |t: &Value, k: &str| t.get(k).and_then(Value::as_bool).unwrap_or(false);
    let of = |kind: &'static str| {
        tracks
            .iter()
            .filter(move |t| t.get("type").and_then(Value::as_str) == Some(kind))
    };
    let embedded = |kind| of(kind).filter(|t| !flag(t, "external")).count() as i64;
    let outside = |t: &Value| {
        flag(t, "external")
            .then(|| text(t, "external-filename"))
            .filter(|f| !f.is_empty())
    };
    let gamma = p.get_string("video-params/gamma").unwrap_or_default();
    let format = [
        "video-params/hw-pixelformat",
        "video-params/pixelformat",
        "video-dec-params/pixelformat",
    ]
    .iter()
    .filter_map(|n| p.get_string(n))
    .collect::<String>();
    let picture = |t: &&Value| !flag(t, "albumart") && !flag(t, "image");
    let video = of("video")
        .filter(picture)
        .find(|t| flag(t, "selected"))
        .or_else(|| of("video").filter(picture).find(|_| hidden))
        .map(|t| VideoTrack {
            id: int(t, "id").unwrap_or(1),
            index: int(t, "ff-index"),
            codec: text(t, "codec"),
            width: int(t, "demux-w").unwrap_or(0),
            height: int(t, "demux-h").unwrap_or(0),
            // "High 10", "Main 10": known even before the first picture.
            ten_bit: text(t, "codec-profile").contains("10")
                || ["p010", "p10", "p012", "p12", "p016"]
                    .iter()
                    .any(|f| format.contains(f)),
            hdr: gamma == "pq" || gamma == "hlg",
        });
    let first = of("audio").next().and_then(|t| int(t, "id"));
    let audio = of("audio")
        .find(|t| flag(t, "selected"))
        .map(|t| AudioTrack {
            id: int(t, "id").unwrap_or(1),
            index: int(t, "ff-index"),
            codec: text(t, "codec"),
            channels: int(t, "demux-channel-count").unwrap_or(2),
            rate: int(t, "demux-samplerate").unwrap_or(0),
            first: int(t, "id") == first,
            file: outside(t),
            embedded: embedded("audio"),
        });
    let sub = of("sub")
        .find(|t| flag(t, "selected") && int(t, "main-selection").unwrap_or(0) == 0)
        .map(|t| SubTrack {
            id: int(t, "id").unwrap_or(1),
            index: int(t, "ff-index"),
            codec: text(t, "codec"),
            file: outside(t),
            embedded: embedded("sub"),
        });
    Source {
        path: path.to_owned(),
        stream: p.get_string("stream-open-filename").unwrap_or_default(),
        format: p.get_string("file-format").unwrap_or_default(),
        duration: p.get_double("duration").unwrap_or(0.0),
        video,
        audio,
        sub,
        sub_delay: p.get_double("sub-delay").unwrap_or(0.0),
        ..Default::default()
    }
}

/// How one load of a file goes to the device.
pub struct Offer<'a> {
    pub id: u64,
    pub src: &'a Source,
    pub plan: &'a Plan,
    /// Where the stream sent begins in the file, and where to play from.
    pub base: f64,
    pub start: f64,
    pub paused: bool,
    /// The device has a screen.
    pub video: bool,
}

/// Serve the file planned, and say what to tell the device. `cues`: the
/// subtitles last read, for the next start of the same film.
pub fn offer(server: &Server, o: &Offer, cues: &mut Option<(String, Cues)>) -> Media {
    let Offer {
        id,
        src,
        plan,
        base,
        ..
    } = *o;
    let content = match &src.file {
        Some(f) if plan.direct => Content::Open(f.0.clone()),
        _ if plan.direct && src.path.contains("://") => {
            Content::Remote(src.path.clone(), src.headers.clone())
        }
        _ if plan.direct => Content::File(src.path.clone().into()),
        _ => Content::Live(Arc::new(Job {
            source: src.clone(),
            plan: plan.clone(),
            start: base,
        })),
    };
    // Text subtitles go along; the device draws them.
    let has_text = plan.video != VideoOut::None
        && o.video
        && src.video.is_some()
        && !plan.burn
        && src.sub.as_ref().is_some_and(|s| !s.is_picture());
    let (mut vtt, mut srt) = (None, None);
    if has_text {
        let key = format!("{}\n{:?}", src.path, src.sub);
        let cues = match cues {
            Some((k, c)) if *k == key => c.clone(),
            _ => {
                let c = Cues::default();
                *cues = Some((key, c.clone()));
                c
            }
        };
        let (v, s) = (Lazy::default(), Lazy::default());
        vtt = Some(server.add(
            &format!("{id}/subtitles.vtt"),
            Item::new(Content::Text(v.clone()), "text/vtt; charset=utf-8"),
        ));
        srt = Some(server.add(
            &format!("{id}/subtitles.srt"),
            Item::new(Content::Text(s.clone()), "text/srt; charset=utf-8"),
        ));
        let (src, shift) = (src.clone(), src.sub_delay - base);
        std::thread::spawn(move || {
            let list = cues.get_or_init(|| convert::read_cues(&src));
            let _ = v.set(convert::write_cues(list, shift, true).into_bytes());
            let _ = s.set(convert::write_cues(list, shift, false).into_bytes());
        });
    }
    let mut item = Item::new(content, &plan.mime);
    item.dlna = convert::dlna_features(plan.direct);
    item.srt = srt.clone();
    let features = item.dlna.clone();
    // Some TVs go by the ending of the link.
    let ext = ending(src, plan);
    let url = server.add(&format!("{id}/media.{ext}"), item);
    let art = src.art.as_ref().map(|f| {
        let png = f.extension().is_some_and(|e| e.eq_ignore_ascii_case("png"));
        let (name, mime) = if png {
            ("cover.png", "image/png")
        } else {
            ("cover.jpg", "image/jpeg")
        };
        server.add(
            &format!("{id}/{name}"),
            Item::new(Content::File(f.clone()), mime),
        )
    });
    Media {
        id,
        url,
        mime: plan.mime.clone(),
        title: src.title.clone(),
        artist: src.artist.clone(),
        album: src.album.clone(),
        art,
        vtt,
        srt,
        start: (o.start - base).max(0.0),
        duration: (src.duration - base).max(0.0),
        video: src.video.is_some() && o.video,
        paused: o.paused,
        dlna: features,
    }
}

fn ending(src: &Source, plan: &Plan) -> String {
    if !plan.direct {
        return match plan.container {
            convert::Container::Mp4 => "mp4",
            convert::Container::Ts => "ts",
            convert::Container::Mp3 => "mp3",
            convert::Container::Flac => "flac",
        }
        .into();
    }
    std::path::Path::new(src.path.split('?').next().unwrap_or(""))
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .filter(|e| e.len() <= 5 && e.chars().all(|c| c.is_ascii_alphanumeric()))
        .unwrap_or_else(|| "bin".into())
}

/// The links to the picture and the sound in what mpv's yt-dlp script opens
/// for a site that sends them apart:
/// `edl://!new_stream;!delay_open,media_type=video,…;%<length>%<link>;…`.
/// It can hold all qualities the site has; `video` and `audio` are the numbers
/// of the tracks chosen. The first link is the main one. `None`: it is
/// something else, or what was chosen comes in many pieces.
pub fn links_of_site(
    edl: &str,
    video: Option<i64>,
    audio: Option<i64>,
) -> Option<(String, Option<String>)> {
    let streams = streams_of(edl)?;
    let link = |s: &Stream| {
        s.link
            .clone()
            .filter(|l| l.starts_with("http://") || l.starts_with("https://"))
    };
    if streams.iter().any(|s| s.kind.is_empty()) {
        // Without their kinds: the picture, then the sound, or both in one.
        return match streams.as_slice() {
            [one] => Some((link(one)?, None)),
            [first, second] => Some((link(first)?, Some(link(second)?))),
            _ => None,
        };
    }
    let chosen = |kind: &str, id: Option<i64>| {
        let n = usize::try_from(id?.checked_sub(1)?).ok()?;
        streams.iter().filter(|s| s.kind == kind).nth(n)
    };
    match (chosen("video", video), chosen("audio", audio)) {
        (Some(v), Some(a)) => Some((link(v)?, Some(link(a)?))),
        (Some(one), None) | (None, Some(one)) => Some((link(one)?, None)),
        (None, None) => None,
    }
}

#[derive(Default)]
struct Stream<'a> {
    /// "video", "audio", or empty.
    kind: &'a str,
    /// `None` also when it is in several pieces.
    link: Option<String>,
    pieces: usize,
}

fn streams_of(edl: &str) -> Option<Vec<Stream<'_>>> {
    let mut rest = edl.strip_prefix("edl://")?;
    let mut streams = vec![Stream::default()];
    while !rest.is_empty() {
        // One entry: up to the next ";" that is not inside a counted text.
        let entry = rest;
        let mut first = None;
        loop {
            if let Some(counted) = rest.strip_prefix('%') {
                let (n, text) = counted.split_once('%')?;
                let length: usize = n.parse().ok()?;
                first.get_or_insert(text.get(..length)?);
                rest = &text[length..];
            } else {
                let end = rest.find(['%', ';']).unwrap_or(rest.len());
                // (A link that is not counted has no signs to mix up.)
                first.get_or_insert(rest[..end].split(',').next()?);
                rest = &rest[end..];
            }
            if rest.is_empty() || rest.starts_with(';') {
                break;
            }
        }
        let entry = &entry[..entry.len() - rest.len()];
        rest = rest.strip_prefix(';').unwrap_or(rest);
        let now = streams.last_mut()?;
        if entry == "!new_stream" {
            // The first one need not be announced.
            if now.pieces > 0 || !now.kind.is_empty() {
                streams.push(Stream::default());
            }
        } else if let Some(options) = entry.strip_prefix("!delay_open,") {
            let kind = options
                .split(',')
                .find_map(|o| o.strip_prefix("media_type="));
            now.kind = kind.unwrap_or_default();
        } else if !entry.starts_with('!') && !entry.is_empty() {
            now.pieces += 1;
            now.link = first.filter(|_| now.pieces == 1).map(str::to_owned);
        }
    }
    Some(streams)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_in_edl() {
        let (v, a) = ("https://v.example/x?a=1;b,c%20", "https://a.example/y");
        let edl = format!(
            "edl://!new_stream;!no_clip;!no_chapters;%{}%{v};!new_stream;!no_clip;!no_chapters;%{}%{a}",
            v.len(),
            a.len()
        );
        let both = Some((v.to_owned(), Some(a.to_owned())));
        assert_eq!(links_of_site(&edl, Some(1), Some(1)), both);
        // All there are: the second picture, the first sound.
        let of = |kind: &str, codec: &str, link: &str| {
            format!(
                "!new_stream;!no_clip;!delay_open,media_type={kind},codec=%{}%{codec},w=1;!track_meta,title=%3%a;b,byterate=1;%{}%{link};",
                codec.len(),
                link.len()
            )
        };
        let all = format!(
            "edl://{}{}{}{}",
            of("video", "av01;x", "https://no.example/1"),
            of("video", "avc1", v),
            of("audio", "mp4a", a),
            of("audio", "opus", "https://no.example/2"),
        );
        assert_eq!(links_of_site(&all, Some(2), Some(1)), both);
        assert_eq!(links_of_site(&all, None, Some(1)), Some((a.into(), None)));
        assert_eq!(links_of_site(&all, Some(3), None), None);
        // In pieces; no links; cut short.
        let pieces = "edl://!new_stream;%10%https://ab,length=4;%10%https://cd";
        assert_eq!(links_of_site(pieces, Some(1), None), None);
        assert_eq!(links_of_site("https://v.example/", Some(1), None), None);
        assert_eq!(links_of_site("edl://%99%https://x", Some(1), None), None);
        assert_eq!(links_of_site("edl:///v/a.mkv", Some(1), None), None);
        // Non-http(s) scheme prefix and negative/min track ids must be rejected safely.
        assert_eq!(links_of_site("edl://!new_stream;%14%httpfoo://evil", Some(1), None), None);
        assert_eq!(links_of_site(&all, Some(i64::MIN), Some(0)), None);
    }
}
