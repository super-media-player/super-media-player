//! Livestreams that have just ended.
//!
//! Until YouTube has made a normal video of one, it only has the hundreds of
//! pieces of a few seconds that were sent while it was live. yt-dlp lists
//! them, but not how long each is, and mpv's yt-dlp script then gives up on
//! the list: mpv opens an address that sends no more than the last piece.
//!
//! yt-dlp does say how long the pieces are meant to be, and each has its
//! exact time in it, so that is enough to play them in order: from an HLS
//! playlist, which FFmpeg reads. (mpv's own lists, EDL, can hold them too, but
//! mpv keeps every piece open that it played: about 3 MB and a connection
//! each, so 5 GB an hour.) FFmpeg only takes such a playlist from a file.
//!
//! This runs right after mpv's script, as a client of its own: mpv waits for
//! it before it opens the file.

use std::ffi::{CStr, CString};
use std::fmt::Write as _;
use std::io::{self, Write as _};
use std::path::Path;
use std::time::Duration;

use mpv_sys::*;
use serde_json::Value as Json;
use tempfile::NamedTempFile;

use crate::node;

/// What mpv calls this client.
const NAME: &CStr = c"smp_pieces";
/// After mpv's yt-dlp script, which has 10.
const PRIORITY: i32 = 15;
/// What yt-dlp answered.
const ANSWER: &CStr = c"user-data/mpv/ytdl/json-subprocess-result";
const OPENS: &CStr = c"stream-open-filename";
/// The names of the playlists start with this.
pub(crate) const LIST: &str = "smp-pieces-";
/// Playlists left by a player that was killed are deleted after this time.
/// Their addresses are good for six hours.
const LEFT: Duration = Duration::from_secs(8 * 3600);
/// FFmpeg reads the playlist from a file, but the pieces from the internet:
/// by itself it doesn't mix the two. And it asks twice before it goes on
/// without a piece.
const READS: &str = "protocol_whitelist=%35%file,crypto,data,http,https,tcp,tls,seg_max_retry=1";
/// Tells the player that such a video can't be put together.
pub(crate) const UNFINISHED: &str = "smp-unfinished-recording";

struct Client {
    api: &'static Mpv,
    handle: *mut mpv_handle,
    /// The playlists of the video that plays. Dropped, they are deleted.
    lists: Vec<NamedTempFile>,
}

// SAFETY: the mpv client API is thread-safe, and one thread uses this handle.
unsafe impl Send for Client {}

impl Drop for Client {
    fn drop(&mut self) {
        unsafe { (self.api.mpv_destroy)(self.handle) };
    }
}

/// Look after every link that mpv opens, until it quits.
pub(crate) fn watch(api: &'static Mpv, player: *mut mpv_handle) {
    let handle = unsafe { (api.mpv_create_client)(player, NAME.as_ptr()) };
    if handle.is_null() {
        log::warn!("no client for videos in pieces");
        return;
    }
    let client = Client {
        api,
        handle,
        lists: Vec::new(),
    };
    for hook in [c"on_load", c"on_load_fail"] {
        unsafe { (api.mpv_hook_add)(handle, 0, hook.as_ptr(), PRIORITY) };
    }
    let thread = std::thread::Builder::new().name("mpv-pieces".into());
    // Without the thread the client is dropped, and mpv doesn't wait for it.
    if let Err(e) = thread.spawn(move || {
        delete_left(&std::env::temp_dir());
        client.run();
    }) {
        log::warn!("no thread for videos in pieces: {e}");
    }
}

impl Client {
    fn run(mut self) {
        loop {
            let event = unsafe { &*(self.api.mpv_wait_event)(self.handle, -1.0) };
            match event.event_id {
                // mpv waits for every client to go.
                MPV_EVENT_SHUTDOWN => return,
                MPV_EVENT_HOOK => {
                    let id = unsafe { (*(event.data as *const mpv_event_hook)).id };
                    self.opening();
                    unsafe { (self.api.mpv_hook_continue)(self.handle, id) };
                }
                _ => {}
            }
        }
    }

    fn opening(&mut self) {
        // Nothing for files, and for links that yt-dlp wasn't asked about.
        let Some(answer) = self.answer() else {
            return;
        };
        let Some(opens) = self.get(OPENS) else {
            return;
        };
        match put_together(&answer, &opens) {
            Pieces::None => {}
            Pieces::Joined(video) => match video.write(&std::env::temp_dir()) {
                Ok((opens, lists)) => {
                    log::info!("a livestream that just ended: playing its pieces");
                    self.set(OPENS, &opens);
                    self.lists = lists;
                    let options = self.get(c"demuxer-lavf-o").unwrap_or_default();
                    let comma = if options.is_empty() { "" } else { "," };
                    self.set(
                        c"file-local-options/demuxer-lavf-o",
                        &format!("{options}{comma}{READS}"),
                    );
                    // mpv sees a file, and would read too little ahead.
                    self.set(c"file-local-options/cache", "yes");
                }
                Err(e) => log::error!("no playlist for a video in pieces: {e}"),
            },
            Pieces::Unknown => {
                log::warn!("a livestream that just ended, in pieces of unknown length");
                let message = CString::new(UNFINISHED).expect("no NUL");
                let mut args = [
                    c"script-message".as_ptr(),
                    message.as_ptr(),
                    std::ptr::null(),
                ];
                unsafe { (self.api.mpv_command)(self.handle, args.as_mut_ptr()) };
            }
        }
    }

    fn answer(&self) -> Option<String> {
        let mut node = std::mem::MaybeUninit::<mpv_node>::zeroed();
        let rc = unsafe {
            (self.api.mpv_get_property)(
                self.handle,
                ANSWER.as_ptr(),
                MPV_FORMAT_NODE,
                node.as_mut_ptr().cast(),
            )
        };
        if rc < 0 {
            return None;
        }
        let value = unsafe { node::from_node(node.assume_init_ref()) };
        unsafe { (self.api.mpv_free_node_contents)(node.as_mut_ptr()) };
        value.str_field("stdout")
    }

    fn get(&self, name: &CStr) -> Option<String> {
        let p = unsafe { (self.api.mpv_get_property_string)(self.handle, name.as_ptr()) };
        if p.is_null() {
            return None;
        }
        let text = unsafe { node::cstr_to_string(p) };
        unsafe { (self.api.mpv_free)(p.cast()) };
        Some(text)
    }

    fn set(&self, name: &CStr, value: &str) {
        let Ok(value) = CString::new(value) else {
            return;
        };
        let rc = unsafe {
            (self.api.mpv_set_property_string)(self.handle, name.as_ptr(), value.as_ptr())
        };
        if rc < 0 {
            log::warn!("mpv doesn't take {name:?} for a video in pieces ({rc})");
        }
    }
}

#[derive(Debug, PartialEq)]
enum Pieces {
    /// Nothing to do: a normal video.
    None,
    Joined(Joined),
    /// A livestream that just ended, but its pieces can't be put in order.
    Unknown,
}

/// What mpv is to open instead of what its script made.
#[derive(Debug, PartialEq)]
struct Joined {
    /// What mpv's script made of it.
    opens: String,
    /// Addresses in it, and the playlists to put in their places.
    lists: Vec<(String, String)>,
}

impl Joined {
    /// Write the playlists. Returns what to open, and the files.
    fn write(self, folder: &Path) -> io::Result<(String, Vec<NamedTempFile>)> {
        let mut opens = self.opens;
        let mut files = Vec::new();
        for (url, list) in self.lists {
            // Only this user can read it: the addresses have theirs in them.
            let mut file = tempfile::Builder::new()
                .prefix(LIST)
                .suffix(".m3u8")
                .tempfile_in(folder)?;
            file.write_all(list.as_bytes())?;
            let path = file
                .path()
                .to_str()
                .ok_or_else(|| io::Error::other("the folder's name isn't text"))?;
            opens = if opens == url {
                path.to_owned()
            } else {
                opens.replace(&counted(&url), &counted(path))
            };
            files.push(file);
        }
        Ok((opens, files))
    }
}

/// Delete the playlists that were left in `folder` long ago.
fn delete_left(folder: &Path) {
    for file in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        let old = || file.metadata().ok()?.modified().ok()?.elapsed().ok();
        if file.file_name().to_string_lossy().starts_with(LIST) && old().is_some_and(|t| t > LEFT) {
            let _ = std::fs::remove_file(file.path());
        }
    }
}

/// `answer` is yt-dlp's, `opens` what mpv's script made of it.
fn put_together(answer: &str, opens: &str) -> Pieces {
    // The answers for most videos are long too, and need not be read.
    if !answer.contains("\"post_live\"") {
        return Pieces::None;
    }
    let Ok(video) = serde_json::from_str::<Json>(answer) else {
        return Pieces::None;
    };
    if video["live_status"] != "post_live" {
        return Pieces::None;
    }
    let mut formats: Vec<&Json> = ["formats", "requested_formats"]
        .iter()
        .filter_map(|list| video[*list].as_array())
        .flatten()
        .collect();
    // One format alone is in the answer itself.
    formats.push(&video);

    let duration = video["duration"].as_f64();
    let mut lists: Vec<(String, String)> = Vec::new();
    for format in formats {
        let Some(url) = format["url"].as_str() else {
            continue;
        };
        if !in_pieces(format)
            || !(opens == url || opens.contains(&counted(url)))
            || lists.iter().any(|(u, _)| u == url)
        {
            continue;
        }
        let Some(pieces) = join(format, duration) else {
            return Pieces::Unknown;
        };
        lists.push((url.to_owned(), pieces));
    }
    if lists.is_empty() {
        return Pieces::None;
    }
    Pieces::Joined(Joined {
        opens: opens.to_owned(),
        lists,
    })
}

/// It has pieces that mpv's script couldn't use.
fn in_pieces(format: &Json) -> bool {
    format["protocol"] == "http_dash_segments"
        && format["fragments"]
            .as_array()
            .is_some_and(|f| f.len() > 1 && f.iter().all(|f| f["duration"].is_null()))
}

/// All pieces of a format as an HLS playlist.
fn join(format: &Json, duration: Option<f64>) -> Option<String> {
    let pieces = format["fragments"].as_array()?;
    let length = piece_length(format["target_duration"].as_f64(), duration, pieces.len())?;
    let mut list = format!(
        "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:{}\n#EXT-X-PLAYLIST-TYPE:VOD\n",
        length.ceil()
    );
    for piece in pieces {
        let url = piece["url"].as_str()?;
        let link = url.starts_with("https://") || url.starts_with("http://");
        if !link || url.contains(char::is_control) {
            return None;
        }
        write!(list, "#EXTINF:{length},\n{url}\n").ok()?;
    }
    list.push_str("#EXT-X-ENDLIST\n");
    Some(list)
}

/// How long a piece is, in seconds: what they are meant to be, unless that
/// doesn't fit the whole video.
fn piece_length(meant: Option<f64>, duration: Option<f64>, count: usize) -> Option<f64> {
    let average = duration.map(|d| d / count as f64).filter(|l| *l > 0.0);
    match (meant.filter(|l| *l > 0.0), average) {
        (Some(meant), Some(average)) if (meant - average).abs() > average * 0.02 => Some(average),
        (Some(meant), _) => Some(meant),
        (None, average) => average,
    }
}

/// Text that may have any signs in it, for mpv's lists.
fn counted(text: &str) -> String {
    format!("%{}%{text}", text.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn format(kind: &str, pieces: usize) -> Json {
        let fragments: Vec<Json> = (0..pieces)
            .map(|n| serde_json::json!({ "url": format!("https://a.example/{kind}?sq={n}") }))
            .collect();
        serde_json::json!({
            "url": format!("https://a.example/{kind}"),
            "protocol": "http_dash_segments",
            "target_duration": 5,
            "fragments": fragments,
        })
    }

    fn video(status: &str, formats: &[Json]) -> String {
        serde_json::json!({
            "live_status": status,
            "duration": 10,
            "formats": formats,
            "requested_formats": formats,
        })
        .to_string()
    }

    const OPENS: &str = "edl://!new_stream;!delay_open,media_type=video;%19%https://a.example/v,length=10;!new_stream;%19%https://a.example/a,length=10";

    fn playlist(kind: &str) -> String {
        format!(
            "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:5\n#EXT-X-PLAYLIST-TYPE:VOD\n\
             #EXTINF:5,\nhttps://a.example/{kind}?sq=0\n\
             #EXTINF:5,\nhttps://a.example/{kind}?sq=1\n#EXT-X-ENDLIST\n"
        )
    }

    /// What is opened, and what is in the files.
    fn written(answer: &str, opens: &str) -> (String, Vec<(String, String)>) {
        let Pieces::Joined(video) = put_together(answer, opens) else {
            panic!("not joined");
        };
        let (opens, files) = video.write(&std::env::temp_dir()).unwrap();
        let read = |f: &NamedTempFile| {
            let path = f.path().to_str().unwrap().to_owned();
            let text = std::fs::read_to_string(&path).unwrap();
            (path, text)
        };
        let lists: Vec<_> = files.iter().map(read).collect();
        drop(files);
        assert!(lists.iter().all(|(path, _)| !Path::new(path).exists()));
        (opens, lists)
    }

    #[test]
    fn joins_picture_and_sound() {
        let answer = video("post_live", &[format("v", 2), format("a", 2)]);
        let (opens, lists) = written(&answer, OPENS);
        let [(v, v_list), (a, a_list)] = lists.as_slice() else {
            panic!("{lists:?}");
        };
        assert_eq!((v_list, a_list), (&playlist("v"), &playlist("a")));
        assert_eq!(
            opens,
            format!(
                "edl://!new_stream;!delay_open,media_type=video;%{}%{v},length=10;!new_stream;%{}%{a},length=10",
                v.len(),
                a.len()
            )
        );
    }

    #[test]
    fn joins_one_alone() {
        let mut one = format("a", 2);
        one["live_status"] = "post_live".into();
        let (opens, lists) = written(&one.to_string(), "https://a.example/a");
        assert_eq!(lists, [(opens, playlist("a"))]);
    }

    #[test]
    fn deletes_only_old_playlists() {
        let folder = tempfile::tempdir().unwrap();
        let make = |name: &str, age: Duration| {
            let path = folder.path().join(name);
            let file = std::fs::File::create(&path).unwrap();
            file.set_modified(std::time::SystemTime::now() - age)
                .unwrap();
            path
        };
        let old = make("smp-pieces-a.m3u8", LEFT * 2);
        let new = make("smp-pieces-b.m3u8", Duration::ZERO);
        let other = make("other.m3u8", LEFT * 2);
        delete_left(folder.path());
        assert!(!old.exists() && new.exists() && other.exists());
    }

    #[test]
    fn leaves_other_videos_alone() {
        let formats = [format("v", 2), format("a", 2)];
        for status in ["not_live", "is_live", "was_live"] {
            assert_eq!(put_together(&video(status, &formats), OPENS), Pieces::None);
        }
        assert_eq!(put_together("post_live", OPENS), Pieces::None);
        // mpv's script could use the pieces: their lengths are known.
        let mut known = format("v", 2);
        for piece in known["fragments"].as_array_mut().unwrap() {
            piece["duration"] = 5.into();
        }
        assert_eq!(
            put_together(&video("post_live", &[known]), OPENS),
            Pieces::None
        );
        // Finished: a file like any other.
        let mut whole = format("v", 0);
        whole["protocol"] = "https".into();
        assert_eq!(
            put_together(&video("post_live", &[whole]), OPENS),
            Pieces::None
        );
    }

    #[test]
    fn says_when_it_cannot() {
        let mut odd = format("v", 2);
        odd["fragments"][1] = serde_json::json!({ "path": "sq/1" });
        assert_eq!(
            put_together(&video("post_live", &[odd]), OPENS),
            Pieces::Unknown
        );
    }

    #[test]
    fn a_link_is_one_line() {
        let mut odd = format("v", 2);
        odd["fragments"][1]["url"] = "https://a.example/v\nfile:///etc/passwd".into();
        assert_eq!(
            put_together(&video("post_live", &[odd]), OPENS),
            Pieces::Unknown
        );
    }

    #[test]
    fn length_of_a_piece() {
        assert_eq!(piece_length(Some(5.0), Some(3771.0), 755), Some(5.0));
        assert_eq!(piece_length(Some(5.0), Some(200.0), 100), Some(2.0));
        assert_eq!(piece_length(Some(5.0), None, 100), Some(5.0));
        assert_eq!(piece_length(None, Some(200.0), 100), Some(2.0));
        assert_eq!(piece_length(None, None, 100), None);
    }
}
