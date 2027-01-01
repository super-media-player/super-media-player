//! While the window is being resized by hand, the picture has to keep moving.
//!
//! mpv waits for this thread to draw each frame. If this thread asks mpv
//! something at that moment, the two wait for each other and the picture
//! stops for 0.2 s, until mpv gives the frame up. A resize makes that likely,
//! as mpv then has more to settle between frames. So while one is going on:
//! - the regular looks at what is playing skip their turn (`moving`);
//! - options are changed without waiting for mpv.
//!
//! Smooth motion is off meanwhile: it starts over at every new size. It comes
//! back once the window rests.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use player_core::Player;

const SMOOTH: &str = "interpolation";
/// Sizes closer together than this are a drag, not one change (maximizing,
/// full screen, a view change), which keeps Smooth motion.
const DRAG: Duration = Duration::from_millis(150);
/// How long the window rests before everything goes on as usual.
const REST: Duration = Duration::from_millis(250);

#[derive(Default)]
struct State {
    last: Option<Instant>,
    /// A video's window changes size, or just did.
    moving: bool,
    /// The user has Smooth motion on.
    smooth: bool,
    /// It is off for this drag, and comes back.
    paused: bool,
    timer: slint::Timer,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::default();
}

/// A window showing a video is changing size: don't ask mpv anything that
/// can wait.
pub fn moving() -> bool {
    STATE.with_borrow(|s| s.moving)
}

/// The main window changed size; `video` while it shows one.
pub fn resized(player: &Rc<Player>, video: bool) {
    let now = Instant::now();
    let start = STATE.with_borrow_mut(|s| {
        let drag = s.last.replace(now).is_some_and(|t| now - t < DRAG);
        // From the first change on: that one already has mpv busy.
        s.moving |= video;
        let start = drag && s.moving && s.smooth && !s.paused;
        s.paused |= start;
        start
    });
    if start {
        set_smooth(player, "no");
    }
    STATE.with_borrow(|s| {
        if s.moving {
            let player = player.clone();
            s.timer
                .start(slint::TimerMode::SingleShot, REST, move || rest(&player));
        }
    });
}

/// Smooth motion was switched on or off (and mpv told): this is how it stays
/// when the window rests.
pub fn smooth_switched(on: bool) {
    STATE.with_borrow_mut(|s| {
        s.smooth = on;
        s.paused = false;
    });
}

fn rest(player: &Player) {
    let smooth = STATE.with_borrow_mut(|s| {
        s.moving = false;
        std::mem::take(&mut s.paused)
    });
    if smooth {
        set_smooth(player, "yes");
    }
}

fn set_smooth(player: &Player, value: &str) {
    if let Err(e) = player.command_async(&["set", SMOOTH, value]) {
        log::debug!("{SMOOTH}: {e}");
    }
}
