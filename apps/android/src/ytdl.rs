//! yt-dlp, which finds the video behind a link to YouTube and many other sites.
//! mpv runs it as on the desktop; here it comes with a Python of its own
//! (scripts/fetch-python-android.sh). Its files are in the app's package and
//! have to be unpacked once, and again after an update. Newer versions of
//! yt-dlp come from its makers between updates of the app (python/update.py).

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

use slint::android::AndroidApp;

use crate::platform;

const UPDATER: &str = include_str!("../python/update.py");

/// Look by itself when the last look was this long ago. The same on the desktop.
const WEEK: i64 = 7 * 24 * 3600;
/// The same when a video could not be found: it may need a newer one.
const HOUR: i64 = 3600;

/// Why to look for a newer version.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    Time,
    Failed,
    Asked,
}

/// What came of it.
#[derive(Debug)]
pub enum Outcome {
    /// This version is in use.
    Using(String),
    Updated(String),
    Failed,
}

struct Files {
    program: PathBuf,
    updater: PathBuf,
    packaged: PathBuf,
    /// The folder for newer versions.
    store: PathBuf,
}

static FILES: OnceLock<Files> = OnceLock::new();
/// The files are unpacked.
static READY: AtomicBool = AtomicBool::new(false);
static BUSY: Mutex<()> = Mutex::new(());

/// Look for a newer version, and use it when there is one. What came of it
/// goes to [`crate::app::ytdl_looked`]. False: it is already looking, or there
/// is no yt-dlp.
pub fn look(why: Why) -> bool {
    let Some(files) = FILES.get() else {
        return false;
    };
    if !READY.load(Ordering::Acquire) || BUSY.try_lock().is_err() {
        return false;
    }
    std::thread::spawn(move || {
        let Ok(_busy) = BUSY.try_lock() else { return };
        run_updater(files, why);
    });
    true
}

fn run_updater(files: &Files, why: Why) {
    let seconds = match why {
        Why::Time => WEEK,
        Why::Failed => HOUR,
        Why::Asked => 0,
    };
    let outcome = update(files, seconds);
    let _ = slint::invoke_from_event_loop(move || crate::app::ytdl_looked(why, outcome));
}

/// `seconds`: see update.py.
fn update(files: &Files, seconds: i64) -> Outcome {
    let run = Command::new(&files.program)
        .env("SMP_YTDLP", &files.updater)
        .env_remove("SMP_YTDLP_NEW")
        .args([&files.packaged, &files.store, &files.program])
        .arg(seconds.to_string())
        .output();
    let out = match run {
        Ok(out) => out,
        Err(e) => {
            log::error!("yt-dlp doesn't run: {e}");
            return Outcome::Failed;
        }
    };
    let text = String::from_utf8_lossy(&out.stdout);
    log::info!(
        "yt-dlp: {} {}",
        text.trim(),
        String::from_utf8_lossy(&out.stderr).trim()
    );
    match text.trim().split_once(' ') {
        Some(("using", version)) if out.status.success() => Outcome::Using(version.into()),
        Some(("updated", version)) if out.status.success() => Outcome::Updated(version.into()),
        _ => Outcome::Failed,
    }
}

/// The program that runs the JavaScript of YouTube's pages, as mpv's
/// `ytdl-raw-options`.
pub fn javascript(program: &Path) -> Option<String> {
    let file = program.with_file_name("libqjs.so");
    if !file.exists() {
        log::warn!("no JavaScript in this package");
        return None;
    }
    Some(online::javascript::raw_option(
        &online::javascript::quickjs(&file),
    ))
}

/// Set up what yt-dlp needs to run, and give the program for mpv. Call it
/// before mpv loads. The files may still be on their way. `auto`: look for a
/// newer version now and then.
pub fn set_up(
    app: &AndroidApp,
    data: &Path,
    certificates: Option<&Path>,
    auto: bool,
) -> Option<PathBuf> {
    let libraries = PathBuf::from(platform::program_folder(app)?);
    let program = libraries.join("libytdlp.so");
    if !program.exists() {
        log::info!("no yt-dlp in this package");
        return None;
    }
    let home = data.join("python");
    let tmp = data.join("tmp");
    if let Err(e) = std::fs::create_dir_all(&tmp) {
        log::warn!("yt-dlp tmpdir: {e}");
    }
    let mut environment = vec![
        ("PYTHONHOME", home.as_path()),
        ("LD_LIBRARY_PATH", libraries.as_path()),
        ("HOME", data),
        ("TMPDIR", tmp.as_path()),
    ];
    let yt_dlp = home.join("yt-dlp");
    environment.push(("SMP_YTDLP", yt_dlp.as_path()));
    let store = data.join("yt-dlp");
    let newer = store.join("current");
    environment.push(("SMP_YTDLP_NEW", newer.as_path()));
    if let Some(file) = certificates {
        environment.push(("SSL_CERT_FILE", file));
    }
    for (name, value) in environment {
        // SAFETY: as in platform::set_up_fonts.
        unsafe { std::env::set_var(name, value) };
    }

    let updater = data.join("update.py");
    if let Err(e) = std::fs::write(&updater, UPDATER) {
        log::error!("no updates of yt-dlp: {e}");
    }
    let files = FILES.get_or_init(|| Files {
        program: program.clone(),
        updater,
        packaged: yt_dlp.clone(),
        store,
    });
    let app = app.clone();
    std::thread::spawn(move || {
        let _busy = BUSY.lock();
        if !platform::unpack(&app, "python", &home) {
            return;
        }
        READY.store(true, Ordering::Release);
        // Which one is it? Without the internet, so that it is known soon.
        let outcome = update(files, -1);
        let _ = slint::invoke_from_event_loop(move || crate::app::ytdl_looked(Why::Time, outcome));
        if auto {
            run_updater(files, Why::Time);
        }
    });
    Some(program)
}
