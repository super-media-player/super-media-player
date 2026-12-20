//! Super Media Player for Android: a test app that plays the phone's videos,
//! radio stations, links and playlists of them.
//!
//! `MainActivity` (java/) is a `NativeActivity`: it loads this library, and
//! Android's glue code calls [`android_main`] on a thread of its own. The
//! window is drawn by Slint, the video by mpv (video.rs).

// Without Android only the tests use it.
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
mod gestures;
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
mod library;
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
mod links;
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
mod menu;
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
mod playlists;
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
mod resume;
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
mod settings;
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
mod subtitles;
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
mod tracks;

#[cfg(target_os = "android")]
mod app;
#[cfg(target_os = "android")]
mod lists;
#[cfg(target_os = "android")]
mod platform;
#[cfg(target_os = "android")]
mod radio;
#[cfg(target_os = "android")]
mod video;
#[cfg(target_os = "android")]
mod videos;
#[cfg(target_os = "android")]
mod ytdl;

#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
fn android_main(app: slint::android::AndroidApp) {
    android_logger::init_once(
        android_logger::Config::default()
            .with_max_level(log::LevelFilter::Info)
            .with_tag("smp"),
    );
    if let Err(e) = app::run(app) {
        log::error!("{e}");
    }
    // Android keeps the process after the window is closed and would call
    // this function again in it, but Slint can only be set up once. Leave at
    // once, without cleaning up: the app may be opened again any moment.
    unsafe extern "C" {
        safe fn _exit(code: i32) -> !;
    }
    _exit(0);
}
