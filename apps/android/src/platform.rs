//! The Java side: `MainActivity` shows Android's file picker and hands back
//! what was chosen (java/io/github/super_media_player/MainActivity.java).

use std::ffi::c_void;
use std::os::fd::{FromRawFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use jni::objects::{JByteArray, JClass, JObject, JString, JValue};
use jni::{EnvUnowned, JavaVM, jni_sig, jni_str};
use slint::android::AndroidApp;
use slint::{Rgba8Pixel, SharedPixelBuffer};

/// Something to play, from the file picker or another app.
pub struct Opened {
    /// An open file handed over by Android (closed on drop if not passed to mpv).
    pub fd: Option<OwnedFd>,
    /// A web address (`http://` or `https://`), or empty when `fd` is set or opening failed.
    pub url: String,
    pub name: String,
    /// The same for the same file each time (resume.rs).
    pub key: String,
    /// Its number in the list, when it was opened from there.
    pub id: Option<i64>,
    /// When it was chosen on the Online screen.
    pub station: Option<online::Station>,
}

/// What became of the small window over other apps (picture-in-picture).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Floating {
    /// The app has the whole screen again.
    No,
    Yes,
    /// Closed with its cross.
    Closed,
}

/// Asked for in the notification, on the lock screen, with a headset's
/// buttons, or by Android when someone calls (PlaybackService.java).
#[derive(Debug, Clone, Copy)]
pub enum Command {
    Play,
    Pause,
    Stop,
    /// To this many seconds.
    SeekTo(f64),
    /// By this many seconds.
    Skip(f64),
    Next,
    Previous,
    /// Of the TV, 0 to 1.
    Volume(f64),
}

/// May the app see the phone's videos? The same numbers as in MainActivity.java.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    None = 0,
    /// Those the user chose (Android 14).
    Chosen = 1,
    All = 2,
}

/// What [`Access`] allows, for library.rs to read.
static VIDEOS: Mutex<Option<(Access, String)>> = Mutex::new(None);

pub fn take_videos() -> Option<(Access, String)> {
    VIDEOS.lock().unwrap_or_else(|e| e.into_inner()).take()
}

/// The name and the text of a playlist file that was opened.
static PLAYLIST: Mutex<Option<(String, String)>> = Mutex::new(None);

pub fn take_playlist() -> Option<(String, String)> {
    PLAYLIST.lock().unwrap_or_else(|e| e.into_inner()).take()
}

#[unsafe(no_mangle)]
extern "system" fn Java_io_github_super_1media_1player_MainActivity_playlist<'a>(
    mut env: EnvUnowned<'a>,
    _class: JClass<'a>,
    name: JString<'a>,
    text: JString<'a>,
) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        env.with_env(|env| -> jni::errors::Result<()> {
            let playlist = (name.try_to_string(env)?, text.try_to_string(env)?);
            *PLAYLIST.lock().unwrap_or_else(|e| e.into_inner()) = Some(playlist);
            // Fails while the app is still starting; it looks by itself then.
            let _ = slint::invoke_from_event_loop(crate::app::open_playlist);
            Ok(())
        })
        .resolve::<jni::errors::LogErrorAndDefault>()
    }));
}

#[unsafe(no_mangle)]
extern "system" fn Java_io_github_super_1media_1player_MainActivity_subtitles<'a>(
    mut env: EnvUnowned<'a>,
    _class: JClass<'a>,
    name: JString<'a>,
    file: JByteArray<'a>,
) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        env.with_env(|env| -> jni::errors::Result<()> {
            let name = name.try_to_string(env)?;
            let file = (!file.is_null())
                .then(|| env.convert_byte_array(&file))
                .transpose()?;
            let _ =
                slint::invoke_from_event_loop(move || crate::app::subtitles_picked(&name, file));
            Ok(())
        })
        .resolve::<jni::errors::LogErrorAndDefault>()
    }));
}

/// Set by Java's threads, taken by the app's.
static OPENED: Mutex<Option<Opened>> = Mutex::new(None);

pub fn take_opened() -> Option<Opened> {
    OPENED.lock().unwrap_or_else(|e| e.into_inner()).take()
}

/// The same for a station. Then call [`crate::app::play_opened`].
pub fn set_station(station: online::Station) {
    *OPENED.lock().unwrap_or_else(|e| e.into_inner()) = Some(Opened {
        fd: None,
        url: station.url.clone(),
        name: station.name.clone(),
        key: station.url.clone(),
        id: None,
        station: Some(station),
    });
}

#[unsafe(no_mangle)]
extern "system" fn Java_io_github_super_1media_1player_MainActivity_opened<'a>(
    mut env: EnvUnowned<'a>,
    _class: JClass<'a>,
    fd: i32,
    url: JString<'a>,
    name: JString<'a>,
    key: JString<'a>,
    id: i64,
) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        // SAFETY: Java detached this descriptor exclusively for us (or passed -1).
        // Wrap it immediately so it cannot leak even if JNI conversion fails.
        let fd = (fd >= 0).then(|| unsafe { OwnedFd::from_raw_fd(fd) });
        env.with_env(|env| -> jni::errors::Result<()> {
            let opened = Opened {
                fd,
                url: url.try_to_string(env)?,
                name: name.try_to_string(env)?,
                key: key.try_to_string(env)?,
                id: (id >= 0).then_some(id),
                station: None,
            };
            *OPENED.lock().unwrap_or_else(|e| e.into_inner()) = Some(opened);
            // Fails while the app is still starting; it looks by itself then.
            let _ = slint::invoke_from_event_loop(crate::app::play_opened);
            Ok(())
        })
        .resolve::<jni::errors::LogErrorAndDefault>()
    }));
}

#[unsafe(no_mangle)]
extern "system" fn Java_io_github_super_1media_1player_MainActivity_floating<'a>(
    _env: EnvUnowned<'a>,
    _class: JClass<'a>,
    state: i32,
) {
    let _ = std::panic::catch_unwind(|| {
        let state = match state {
            1 => Floating::Yes,
            2 => Floating::Closed,
            _ => Floating::No,
        };
        let _ = slint::invoke_from_event_loop(move || crate::app::floating(state));
    });
}

#[unsafe(no_mangle)]
extern "system" fn Java_io_github_super_1media_1player_MainActivity_videos<'a>(
    mut env: EnvUnowned<'a>,
    _class: JClass<'a>,
    access: i32,
    list: JString<'a>,
) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        env.with_env(|env| -> jni::errors::Result<()> {
            let access = match access {
                2 => Access::All,
                1 => Access::Chosen,
                _ => Access::None,
            };
            *VIDEOS.lock().unwrap_or_else(|e| e.into_inner()) =
                Some((access, list.try_to_string(env)?));
            // As above.
            let _ = slint::invoke_from_event_loop(crate::app::list_videos);
            Ok(())
        })
        .resolve::<jni::errors::LogErrorAndDefault>()
    }));
}

#[unsafe(no_mangle)]
extern "system" fn Java_io_github_super_1media_1player_MainActivity_thumbnail<'a>(
    mut env: EnvUnowned<'a>,
    _class: JClass<'a>,
    id: i64,
    width: i32,
    height: i32,
    pixels: JByteArray<'a>,
) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        env.with_env(|env| -> jni::errors::Result<()> {
            let bytes = env.convert_byte_array(&pixels)?;
            let (w, h) = (width.max(0) as u32, height.max(0) as u32);
            let expected = (w as usize)
                .checked_mul(h as usize)
                .and_then(|n| n.checked_mul(4));
            let whole = !bytes.is_empty() && expected == Some(bytes.len());
            let picture =
                whole.then(|| SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(&bytes, w, h));
            let _ = slint::invoke_from_event_loop(move || crate::app::picture_arrived(id, picture));
            Ok(())
        })
        .resolve::<jni::errors::LogErrorAndDefault>()
    }));
}

#[unsafe(no_mangle)]
extern "system" fn Java_io_github_super_1media_1player_PlaybackService_command<'a>(
    _env: EnvUnowned<'a>,
    _class: JClass<'a>,
    what: i32,
    ms: i64,
) {
    let _ = std::panic::catch_unwind(|| {
        let seconds = ms as f64 / 1000.0;
        let command = match what {
            1 => Command::Play,
            2 => Command::Pause,
            3 => Command::Stop,
            4 => Command::SeekTo(seconds),
            5 => Command::Skip(seconds),
            6 => Command::Next,
            7 => Command::Previous,
            // Percent.
            8 => Command::Volume((ms as f64 / 100.0).clamp(0.0, 1.0)),
            _ => return,
        };
        let _ = slint::invoke_from_event_loop(move || crate::app::command(command));
    });
}

/// Call a method of the activity that returns nothing.
fn call(app: &AndroidApp, f: impl FnOnce(&mut jni::Env, &JObject) -> jni::errors::Result<()>) {
    // SAFETY: the pointers are the process's Java VM and the activity, which
    // lives as long as `android_main` runs.
    let result = unsafe { JavaVM::from_raw(app.vm_as_ptr().cast()) }.attach_current_thread(|env| {
        let activity = app.activity_as_ptr().cast();
        let activity = unsafe { env.as_cast_raw::<jni::refs::Global<JObject>>(&activity)? };
        f(env, activity.as_ref())
    });
    if let Err(e) = result {
        log::error!("activity: {e}");
    }
}

/// Call a method of the activity that takes two texts and returns one.
fn call_text(
    app: &AndroidApp,
    method: &'static jni::strings::JNIStr,
    [a, b]: [&str; 2],
) -> Option<String> {
    let mut answer = None;
    call(app, |env, activity| {
        let (a, b) = (JString::new(env, a)?, JString::new(env, b)?);
        let text = env
            .call_method(
                activity,
                method,
                jni_sig!("(Ljava/lang/String;Ljava/lang/String;)Ljava/lang/String;"),
                &[JValue::Object(&a), JValue::Object(&b)],
            )?
            .l()?;
        let text = env.cast_local::<JString>(text)?;
        answer = Some(text.try_to_string(env)?);
        Ok(())
    });
    answer
}

/// Get a web page as text. Takes a while: not on the window's thread.
pub fn fetch(app: &AndroidApp, url: &str) -> Result<String, String> {
    const AGENT: &str = concat!("SuperMediaPlayer/", env!("CARGO_PKG_VERSION"));
    let answer = call_text(app, jni_str!("fetch"), [url, AGENT]).unwrap_or_default();
    match answer.split_at_checked(1) {
        Some(("+", page)) => Ok(page.into()),
        Some((_, error)) => Err(error.into()),
        None => Err("Android gave no answer".into()),
    }
}

/// The code and the name of the country the phone is in, or empty.
pub fn country(app: &AndroidApp) -> (String, String) {
    let answer = call_text(app, jni_str!("country"), ["", ""]).unwrap_or_default();
    let (code, name) = answer.split_once('\t').unwrap_or_default();
    (code.into(), name.into())
}

/// The codes and names of all countries.
pub fn countries(app: &AndroidApp) -> Vec<(String, String)> {
    let answer = call_text(app, jni_str!("countries"), ["", ""]).unwrap_or_default();
    let pairs = answer.lines().filter_map(|l| l.split_once('\t'));
    pairs.map(|(a, b)| (a.into(), b.into())).collect()
}

/// Let the user send this with any app.
pub fn share_text(app: &AndroidApp, title: &str, text: &str) {
    call_text(app, jni_str!("share"), [title, text]);
}

/// The same for a playlist file. False when it can't be.
pub fn share_file(app: &AndroidApp, file: &Path, name: &str) -> bool {
    let answer = call_text(app, jni_str!("shareFile"), [&file.to_string_lossy(), name]);
    match answer.as_deref() {
        Some("") => true,
        error => {
            log::error!("can't share: {}", error.unwrap_or("no answer"));
            false
        }
    }
}

/// The same for a video of the list.
pub fn share_video(app: &AndroidApp, id: i64, name: &str) {
    call_text(app, jni_str!("shareVideo"), [&id.to_string(), name]);
}

/// Open a web page in the browser.
pub fn browse(app: &AndroidApp, url: &str) {
    call_text(app, jni_str!("browse"), [url, ""]);
}

/// How the screen is held: 0 as the phone is, 1 wide, 2 upright.
pub fn turn(app: &AndroidApp, how: usize) {
    ask(app, jni_str!("turn"), how as f32);
}

/// Where Android put the package's libraries. Programs run from nowhere else.
pub fn program_folder(app: &AndroidApp) -> Option<String> {
    call_text(app, jni_str!("programFolder"), ["", ""]).filter(|f| !f.is_empty())
}

/// Unpack `<name>.zip` of the package into this folder, unless it is there in
/// the same version. Takes a while: not on the window's thread.
pub fn unpack(app: &AndroidApp, name: &str, to: &Path) -> bool {
    let answer = call_text(app, jni_str!("unpack"), [name, &to.to_string_lossy()]);
    match answer.as_deref() {
        Some("") => true,
        error => {
            log::error!("can't unpack {name}: {}", error.unwrap_or("no answer"));
            false
        }
    }
}

/// Show Android's file picker. The choice arrives through [`take_opened`].
pub fn pick_video(app: &AndroidApp) {
    call(app, |env, activity| {
        env.call_method(activity, jni_str!("pickVideo"), jni_sig!("()V"), &[])?;
        Ok(())
    });
}

/// The same for a playlist. It arrives through [`take_playlist`].
pub fn pick_playlist(app: &AndroidApp) {
    call(app, |env, activity| {
        env.call_method(activity, jni_str!("pickPlaylist"), jni_sig!("()V"), &[])?;
        Ok(())
    });
}

/// The same for subtitles. The answer goes to [`crate::app::subtitles_picked`].
pub fn pick_subtitles(app: &AndroidApp) {
    call(app, |env, activity| {
        env.call_method(activity, jni_str!("pickSubtitles"), jni_sig!("()V"), &[])?;
        Ok(())
    });
}

/// Ask the user to let the app see the phone's videos, or more of them.
pub fn allow_videos(app: &AndroidApp) {
    call(app, |env, activity| {
        env.call_method(activity, jni_str!("allowVideos"), jni_sig!("()V"), &[])?;
        Ok(())
    });
}

/// Open a video of the list. It arrives through [`take_opened`].
pub fn open_video(app: &AndroidApp, id: i64) {
    call(app, |env, activity| {
        env.call_method(
            activity,
            jni_str!("openVideo"),
            jni_sig!("(J)V"),
            &[JValue::Long(id)],
        )?;
        Ok(())
    });
}

/// The answer goes to [`crate::app::picture_arrived`].
pub fn load_thumbnail(app: &AndroidApp, id: i64) {
    call(app, |env, activity| {
        env.call_method(
            activity,
            jni_str!("loadThumbnail"),
            jni_sig!("(J)V"),
            &[JValue::Long(id)],
        )?;
        Ok(())
    });
}

/// Go to the background.
pub fn leave(app: &AndroidApp) {
    call(app, |env, activity| {
        env.call_method(activity, jni_str!("leave"), jni_sig!("()V"), &[])?;
        Ok(())
    });
}

/// What the notification and the lock screen show. `open` false takes them away.
#[derive(Debug, Clone, PartialEq)]
pub struct Playback {
    pub open: bool,
    pub playing: bool,
    pub duration: f64,
    pub title: String,
    /// Under the title: the station.
    pub from: String,
    /// It comes from the internet.
    pub online: bool,
    /// No length: a live stream.
    pub live: bool,
    /// There is something after and before this one.
    pub next: bool,
    pub previous: bool,
    pub speed: f64,
    /// The TV or speaker it plays on, and its volume, 0 to 1.
    pub away: Option<String>,
    pub volume: f64,
}

/// Times are in seconds.
pub fn set_playback(app: &AndroidApp, p: &Playback, position: f64) {
    call(app, |env, activity| {
        let title = JString::new(env, &p.title)?;
        let from = JString::new(env, &p.from)?;
        let away = JString::new(env, p.away.as_deref().unwrap_or_default())?;
        env.call_method(
            activity,
            jni_str!("setPlayback"),
            jni_sig!("(ZZJJLjava/lang/String;Ljava/lang/String;ZZZZFLjava/lang/String;I)V"),
            &[
                JValue::Bool(p.open),
                JValue::Bool(p.playing),
                JValue::Long((position * 1000.0) as i64),
                JValue::Long((p.duration * 1000.0) as i64),
                JValue::Object(&title),
                JValue::Object(&from),
                JValue::Bool(p.online),
                JValue::Bool(p.live),
                JValue::Bool(p.next),
                JValue::Bool(p.previous),
                JValue::Float(p.speed as f32),
                JValue::Object(&away),
                JValue::Int((p.volume * 100.0).round() as i32),
            ],
        )?;
        Ok(())
    });
}

/// Whether leaving the app leaves a small window, and the picture's size.
pub fn set_floating(app: &AndroidApp, allowed: bool, (width, height): (i32, i32)) {
    call(app, |env, activity| {
        env.call_method(
            activity,
            jni_str!("setFloating"),
            jni_sig!("(ZII)V"),
            &[
                JValue::Bool(allowed),
                JValue::Int(width),
                JValue::Int(height),
            ],
        )?;
        Ok(())
    });
}

/// Call a method that takes a number and gives one back.
fn ask(app: &AndroidApp, method: &'static jni::strings::JNIStr, value: f32) -> Option<f32> {
    let mut answer = None;
    call(app, |env, activity| {
        answer = Some(
            env.call_method(activity, method, jni_sig!("(F)F"), &[JValue::Float(value)])?
                .f()?,
        );
        Ok(())
    });
    answer
}

/// The phone's volume, 0 to 1.
pub fn volume(app: &AndroidApp) -> f32 {
    ask(app, jni_str!("volume"), -1.0).unwrap_or(1.0)
}

/// Gives back what it is now: it has steps, and Android may not allow more.
pub fn set_volume(app: &AndroidApp, volume: f32) -> f32 {
    ask(app, jni_str!("volume"), volume.max(0.0)).unwrap_or(volume)
}

/// How bright the phone's own setting is, 0 to 1 as the eye sees it.
pub fn phone_brightness(app: &AndroidApp) -> f32 {
    ask(app, jni_str!("brightness"), -1.0).unwrap_or(0.5)
}

/// Only while the app is in front. `None`: the phone's own.
pub fn set_brightness(app: &AndroidApp, level: Option<f32>) {
    ask(
        app,
        jni_str!("brightness"),
        level.map_or(-2.0, |l| l.max(0.0)),
    );
}

/// Keep the screen on, and hide the system bars.
pub fn set_screen(app: &AndroidApp, keep_on: bool, hide_bars: bool) {
    call(app, |env, activity| {
        env.call_method(
            activity,
            jni_str!("setScreen"),
            jni_sig!("(ZZ)V"),
            &[JValue::Bool(keep_on), JValue::Bool(hide_bars)],
        )?;
        Ok(())
    });
}

/// Hold or release Android's Wi-Fi multicast lock for cast discovery.
pub fn set_multicast(app: &AndroidApp, hold: bool) {
    call(app, |env, activity| {
        env.call_method(
            activity,
            jni_str!("setMulticast"),
            jni_sig!("(Z)V"),
            &[JValue::Bool(hold)],
        )?;
        Ok(())
    });
}

/// FFmpeg reaches Android's hardware decoders through the Java VM. Call it
/// before the first file is played.
pub fn give_ffmpeg_the_vm(app: &AndroidApp) -> Result<(), libloading::Error> {
    type SetJavaVm = unsafe extern "C" fn(*mut c_void, *mut c_void) -> i32;
    // SAFETY: the function has this signature (libavcodec/jni.h). mpv uses the
    // same copy of the library.
    unsafe {
        let avcodec = libloading::Library::new("libavcodec.so")?;
        let set: libloading::Symbol<SetJavaVm> = avcodec.get(b"av_jni_set_java_vm\0")?;
        if set(app.vm_as_ptr(), std::ptr::null_mut()) < 0 {
            log::error!("FFmpeg did not take the Java VM: no hardware decoding");
        }
        std::mem::forget(avcodec);
    }
    Ok(())
}

/// The certificates Android trusts, in one file for mpv: without them it can't
/// check who answers behind an `https` address, and refuses.
pub fn trusted_certificates(data: &Path) -> std::io::Result<PathBuf> {
    // Updated with Google Play since Android 14.
    let new = Path::new("/apex/com.android.conscrypt/cacerts");
    let old = Path::new("/system/etc/security/cacerts");
    let mut all = String::new();
    for entry in std::fs::read_dir(new).or_else(|_| std::fs::read_dir(old))? {
        let Ok(entry) = entry else { continue };
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        // Some have a description around it.
        let Ok(text) = std::fs::read(&path) else {
            continue;
        };
        let text = String::from_utf8_lossy(&text);
        const END: &str = "-----END CERTIFICATE-----";
        if let Some(from) = text.find("-----BEGIN CERTIFICATE-----")
            && let Some(length) = text[from..].find(END)
        {
            all.push_str(&text[from..from + length + END.len()]);
            all.push('\n');
        }
    }
    if all.is_empty() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "no trusted certificates found",
        ));
    }
    let file = data.join("certificates.pem");
    let tmp = data.join("certificates.pem.tmp");
    std::fs::write(&tmp, all)?;
    std::fs::rename(&tmp, &file)?;
    Ok(file)
}

/// Subtitles find their fonts through fontconfig, which knows nothing about
/// Android: tell it where the system's fonts are. Call it before mpv loads.
pub fn set_up_fonts(data: &Path) -> std::io::Result<()> {
    let conf = data.join("fonts.conf");
    let cache = data.join("fontconfig");
    std::fs::write(
        &conf,
        format!(
            r#"<?xml version="1.0"?>
<!DOCTYPE fontconfig SYSTEM "fonts.dtd">
<fontconfig>
<dir>/system/fonts</dir>
<cachedir>{}</cachedir>
<alias><family>sans-serif</family><prefer><family>Roboto</family><family>Noto Sans</family></prefer></alias>
</fontconfig>
"#,
            cache.display()
        ),
    )?;
    // SAFETY: called at the start, before anything reads the environment on
    // another thread of ours.
    unsafe { std::env::set_var("FONTCONFIG_FILE", &conf) };
    Ok(())
}
