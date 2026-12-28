//! While the window is being resized by hand, mpv scales the picture the
//! cheap way and without Smooth motion: every new size makes it set up its
//! scalers and buffers again, and Smooth motion starts over. Both come back
//! once the window rests.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use player_core::Player;

/// What mpv uses while the window is being resized.
const FAST: &[(&str, &str)] = &[
    ("scale", "bilinear"),
    ("dscale", "bilinear"),
    ("cscale", "bilinear"),
    ("interpolation", "no"),
];
/// Sizes closer together than this are a drag, not one change (maximizing,
/// full screen, a view change), which keeps full quality.
const DRAG: Duration = Duration::from_millis(150);
/// How long the window rests before full quality comes back.
const REST: Duration = Duration::from_millis(250);

#[derive(Default)]
struct State {
    last: Option<Instant>,
    /// The values `FAST` replaced, while it is on.
    saved: Option<Vec<(&'static str, String)>>,
    timer: slint::Timer,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::default();
}

/// The main window changed size.
pub fn resized(player: &Rc<Player>) {
    let now = Instant::now();
    let start = STATE.with_borrow_mut(|s| {
        let drag = s.last.is_some_and(|t| now - t < DRAG);
        s.last = Some(now);
        drag && s.saved.is_none()
    });
    if start {
        let mut saved = Vec::new();
        for &(k, v) in FAST {
            let Some(prev) = player.get_string(k) else {
                continue;
            };
            if prev == v {
                continue;
            }
            if let Err(e) = player.set_string(k, v) {
                log::debug!("{k}: {e}");
            } else {
                saved.push((k, prev));
            }
        }
        log::debug!("window resizing: fast scaling, was {saved:?}");
        if !saved.is_empty() {
            STATE.with_borrow_mut(|s| s.saved = Some(saved));
        }
    }
    STATE.with_borrow(|s| {
        if s.saved.is_some() {
            let player = player.clone();
            s.timer
                .start(slint::TimerMode::SingleShot, REST, move || rest(&player));
        }
    });
}

/// The user set `key` while the window was being resized: keep their value
/// when the window rests.
pub fn forget(key: &str) {
    STATE.with_borrow_mut(|s| {
        if let Some(saved) = s.saved.as_mut() {
            saved.retain(|(k, _)| *k != key);
        }
    });
}

/// Full quality again. A value changed meanwhile (another scaler chosen) is
/// left as it is now; see also `forget`.
fn rest(player: &Player) {
    let Some(saved) = STATE.with_borrow_mut(|s| s.saved.take()) else {
        return;
    };
    for (k, v) in saved {
        let fast = FAST.iter().find(|(f, _)| *f == k).map(|(_, f)| *f);
        if player.get_string(k).as_deref() != fast {
            continue;
        }
        if let Err(e) = player.set_string(k, &v) {
            log::debug!("{k}: {e}");
        }
    }
    log::debug!("window resized: full quality");
}
