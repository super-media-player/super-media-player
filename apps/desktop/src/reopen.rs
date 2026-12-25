//! Opens an online video again when the site refused its sound or picture
//! (see [`player_core::refused`]).

use std::cell::RefCell;
use std::time::{Duration, Instant};

use player_core::refused::{
    LASTED, MAX_TRIES, MAX_TRIES_PIECES, SETTLE, in_pieces, is_refusal, missing, nothing_played,
};
use player_core::{Player, Seek};
use slint::{ComponentHandle, Timer};

use crate::{AppWindow, cast, with_player};

/// Lets mpv finish with a file that failed as a whole.
const AFTER_FAILURE: Duration = Duration::from_millis(300);

#[derive(Default)]
struct State {
    /// The playlist entry being played (mpv's `id` for it).
    entry: i64,
    /// It is a link, not a file or a disc.
    online: bool,
    /// One of its streams was refused; which one isn't known yet.
    refused: bool,
    /// It has started to play.
    playing: bool,
    /// It comes in many pieces, open since then.
    pieces: Option<Instant>,
    /// Where it is.
    at: f64,
    /// Times it was opened again.
    tries: u32,
    /// The entry on its way to be opened again, and where to go on in it.
    reopening: Option<(i64, f64)>,
    /// Where to go on once the file is open (0: at the start).
    go_on_at: f64,
}

impl State {
    fn started(&mut self, entry: i64, online: bool) {
        self.go_on_at = 0.0;
        if let Some((_, at)) = self.reopening.take_if(|(e, _)| *e == entry) {
            self.go_on_at = at;
        } else if self.reopening.is_none() {
            // Not when mpv starts the next file before the failed one is
            // opened again.
            self.tries = 0;
        }
        self.entry = entry;
        self.online = online;
        self.refused = false;
        self.playing = false;
        self.pieces = None;
        self.at = self.go_on_at;
    }

    /// One of the many pieces was refused, and so will be all others. False
    /// when it was opened often enough.
    fn piece_refused(&mut self, since: Instant) -> bool {
        if since.elapsed() > LASTED {
            self.tries = 0;
        }
        self.try_up_to(MAX_TRIES_PIECES, self.at)
    }

    /// Count one more try; false when there were enough.
    fn try_again(&mut self, at: f64) -> bool {
        self.try_up_to(MAX_TRIES, at)
    }

    fn try_up_to(&mut self, most: u32, at: f64) -> bool {
        self.refused = false;
        if self.tries >= most {
            return false;
        }
        self.tries += 1;
        self.reopening = Some((self.entry, at));
        true
    }
}

thread_local! {
    static STATE: RefCell<State> = RefCell::default();
}

fn online(path: &str) -> bool {
    path.starts_with("https://") || path.starts_with("http://")
}

/// A file starts to open.
pub fn file_started(player: &Player, entry: i64) {
    let link = place(player, entry)
        .and_then(|i| player.get_string(&format!("playlist/{i}/filename")))
        .is_some_and(|f| online(&f));
    STATE.with_borrow_mut(|s| s.started(entry, link));
}

/// Where in the playlist an entry is now.
fn place(player: &Player, entry: i64) -> Option<usize> {
    let count = player.get_double("playlist-count").unwrap_or(0.0) as usize;
    (0..count).find(|i| player.get_double(&format!("playlist/{i}/id")) == Some(entry as f64))
}

/// The file is open: go on where the refused one was.
pub fn file_loaded(player: &Player) {
    let pieces = STATE.with_borrow(|s| s.online) && in_pieces(player);
    let at = STATE.with_borrow_mut(|s| {
        s.pieces = pieces.then(Instant::now);
        std::mem::take(&mut s.go_on_at)
    });
    if at > 0.0 {
        let _ = player.seek(Seek::Absolute(at));
    }
}

/// Playback is at `at`, or on its way there.
pub fn position(at: f64) {
    STATE.with_borrow_mut(|s| s.at = at);
}

/// Playback began, or went on after a seek.
pub fn playback_started(ui: &AppWindow) {
    let look = STATE.with_borrow_mut(|s| {
        s.playing = true;
        s.refused
    });
    if look {
        look_soon(ui);
    }
}

/// One line of mpv's log.
pub fn log_line(ui: &AppWindow, prefix: &str, text: &str) {
    if !is_refusal(prefix, text) {
        return;
    }
    if let Some(since) = STATE.with_borrow(|s| s.pieces) {
        if !cast::active() {
            piece_refused(ui, since);
        }
        return;
    }
    let look = STATE.with_borrow_mut(|s| {
        s.refused = s.online;
        s.refused && s.playing
    });
    // While it still opens, playback_started looks.
    if look {
        look_soon(ui);
    }
}

fn piece_refused(ui: &AppWindow, since: Instant) {
    let again = STATE.with_borrow_mut(|s| {
        s.pieces = None; // The others don't count.
        s.piece_refused(since)
    });
    if again {
        log::warn!("the site refused a piece: opening the link again");
        ui.set_toast("The site stopped sending the video. Opening it again…".into());
        reopen_after(Duration::ZERO);
    } else {
        log::warn!("the site keeps refusing the pieces");
        ui.set_toast("The site stopped sending this video. Try again later.".into());
    }
}

/// The file ended with an error. True when it is opened again.
pub fn file_failed(ui: &AppWindow, error: Option<&str>) -> bool {
    let nothing = nothing_played(error);
    let again = STATE.with_borrow_mut(|s| nothing && s.online && s.try_again(0.0));
    if again {
        log::warn!("the site refused the video: opening the link again");
        ui.set_toast("The site refused the video. Opening it again…".into());
        reopen_after(AFTER_FAILURE);
    }
    again
}

fn look_soon(ui: &AppWindow) {
    let weak = ui.as_weak();
    let entry = STATE.with_borrow(|s| s.entry);
    // Also longer than resume.rs takes to go to the saved position.
    Timer::single_shot(SETTLE, move || {
        let current = STATE.with_borrow(|s| s.refused && s.playing && s.entry == entry);
        if let Some(ui) = weak.upgrade()
            && current
        {
            with_player(|p| look(&ui, p));
        }
    });
}

fn look(ui: &AppWindow, player: &Player) {
    let what = missing(player).filter(|_| !cast::active());
    let Some(what) = what else {
        STATE.with_borrow_mut(|s| s.refused = false);
        return;
    };
    let at = player.get_double("time-pos").unwrap_or(0.0);
    if STATE.with_borrow_mut(|s| s.try_again(at)) {
        log::warn!("the site refused the {what}: opening the link again");
        ui.set_toast(format!("The site refused the {what}. Opening it again…").into());
        reopen_after(Duration::ZERO);
    } else {
        log::warn!("the site keeps refusing the {what}");
        ui.set_toast(
            format!("The site doesn't send the {what} of this video. Try again later.").into(),
        );
    }
}

fn reopen_after(delay: Duration) {
    Timer::single_shot(delay, || {
        let Some((entry, _)) = STATE.with_borrow(|s| s.reopening) else {
            return;
        };
        with_player(|p| {
            // Not in the list any more: the user chose something else.
            let opened = place(p, entry).is_some_and(|i| p.play_index(i).is_ok());
            if !opened {
                STATE.with_borrow_mut(|s| s.reopening = None);
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_a_link() {
        assert!(online("https://a.example/watch?v=1"));
        assert!(!online("edl://%7%cdda://,start=0,length=1"));
        assert!(!online("/home/me/film.mkv"));
    }

    #[test]
    fn gives_up_after_enough_tries() {
        let mut s = State::default();
        s.started(1, true);
        for _ in 0..MAX_TRIES {
            assert!(s.try_again(12.0));
            s.started(1, true);
            assert_eq!(s.go_on_at, 12.0);
        }
        assert!(!s.try_again(12.0));
        // Opened by the user: counted anew, from the start.
        s.started(1, true);
        assert_eq!(s.go_on_at, 0.0);
        assert!(s.try_again(0.0));
    }

    #[test]
    fn pieces_go_on_where_they_were() {
        let mut s = State::default();
        s.started(1, true);
        for n in 0..MAX_TRIES_PIECES {
            s.at = f64::from(n) * 30.0;
            assert!(s.piece_refused(Instant::now()));
            s.started(1, true);
            assert_eq!(s.go_on_at, f64::from(n) * 30.0);
        }
        assert!(!s.piece_refused(Instant::now()));
        // It played for long: these are new troubles.
        if let Some(long_ago) = Instant::now().checked_sub(LASTED * 2) {
            assert!(s.piece_refused(long_ago));
        }
    }

    #[test]
    fn next_file_in_between_keeps_the_count() {
        let mut s = State::default();
        s.started(1, true);
        for _ in 0..MAX_TRIES {
            assert!(s.try_again(0.0));
            s.started(2, true); // mpv went on by itself
            s.started(1, true);
        }
        assert!(!s.try_again(0.0));
    }
}
