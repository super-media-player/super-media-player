//! What taps and swipes on the picture mean, and how times are written.

use std::time::{Duration, Instant};

/// A second tap within this time makes a double tap.
pub const DOUBLE_TAP: Duration = Duration::from_millis(280);
/// How far one double tap skips, in seconds.
pub const SKIP: f64 = 10.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Tap {
    /// Maybe the first of two: show or hide the controls unless another tap
    /// comes within [`DOUBLE_TAP`].
    First,
    /// Skip by this many seconds.
    Skip(f64),
    /// Double tap in the middle.
    PlayPause,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Zone {
    Left,
    Middle,
    Right,
}

#[derive(Default)]
pub struct Taps {
    last: Option<(Instant, Zone)>,
}

impl Taps {
    /// A tap at `x`, a fraction of the width.
    pub fn tap(&mut self, x: f32, now: Instant) -> Tap {
        let zone = match x {
            x if x < 0.35 => Zone::Left,
            x if x > 0.65 => Zone::Right,
            _ => Zone::Middle,
        };
        let double = self
            .last
            .is_some_and(|(t, z)| z == zone && now.duration_since(t) <= DOUBLE_TAP);
        // Skipping goes on with every further quick tap; play/pause doesn't.
        self.last = (!(double && zone == Zone::Middle)).then_some((now, zone));
        match (double, zone) {
            (false, _) => Tap::First,
            (true, Zone::Left) => Tap::Skip(-SKIP),
            (true, Zone::Right) => Tap::Skip(SKIP),
            (true, Zone::Middle) => Tap::PlayPause,
        }
    }
}

/// What a swipe on the picture does.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Move {
    /// Up or down: the new level, 0 to 1.
    Level(Dial, f32),
    /// Left or right: how far from where it began, as a part of the width.
    Along(f32),
}

/// How many seconds a swipe over the whole width goes: more in a long film,
/// but the finger can still find a place in it.
pub fn swipe_span(duration: f64) -> f64 {
    (duration / 15.0).clamp(60.0, 360.0).min(duration)
}

/// What a swipe up or down on the picture changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dial {
    Brightness,
    Volume,
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
enum Swipe {
    /// No finger, or one that does something else.
    #[default]
    None,
    /// The finger is down here; it has not moved far enough to tell.
    Maybe(f32, f32),
    On {
        dial: Dial,
        /// Where the finger was when it began.
        y: f32,
        /// The level then.
        from: f32,
    },
    /// Left or right, from here.
    Along(f32),
}

/// Swipes on the picture. Lengths are in Slint's pixels, levels 0 to 1.
#[derive(Default)]
pub struct Swipes {
    swipe: Swipe,
}

impl Swipes {
    /// Less is a tap.
    const START: f32 = 16.0;
    /// Swipes from the screen's edge are Android's: they bring its bars back,
    /// or go back to the app before.
    const EDGE: f32 = 40.0;
    const SIDE: f32 = 24.0;

    pub fn pressed(&mut self, (x, y): (f32, f32), (width, height): (f32, f32)) {
        let inside =
            y > Self::EDGE && y < height - Self::EDGE && x > Self::SIDE && x < width - Self::SIDE;
        self.swipe = if inside {
            Swipe::Maybe(x, y)
        } else {
            Swipe::None
        };
    }

    /// What the finger does, when it is swiping. `level` tells what it was.
    pub fn moved(
        &mut self,
        (x, y): (f32, f32),
        (width, height): (f32, f32),
        level: impl FnOnce(Dial) -> f32,
    ) -> Option<Move> {
        if let Swipe::Maybe(x0, y0) = self.swipe {
            let (dx, dy) = ((x - x0).abs(), (y - y0).abs());
            if dx.max(dy) < Self::START {
                return None;
            }
            self.swipe = if dy > dx * 1.5 {
                let dial = if x0 < width / 2.0 {
                    Dial::Brightness
                } else {
                    Dial::Volume
                };
                let from = level(dial);
                Swipe::On { dial, y, from }
            } else if dx > dy * 1.5 {
                Swipe::Along(x)
            } else {
                Swipe::None
            };
        }
        let (dial, start, from) = match &mut self.swipe {
            Swipe::On { dial, y, from } => (dial, y, from),
            Swipe::Along(start) => return Some(Move::Along((x - *start) / width.max(1.0))),
            _ => return None,
        };
        // From nothing to all: a comfortable way for a thumb.
        let way = (height * 0.7).min(320.0);
        let to = *from + (*start - y) / way;
        // Past the end: turning back works at once.
        if !(0.0..=1.0).contains(&to) {
            *from = to.clamp(0.0, 1.0);
            *start = y;
        }
        Some(Move::Level(*dial, to.clamp(0.0, 1.0)))
    }

    /// Until the next press: this was not a tap.
    pub fn swiping(&self) -> bool {
        matches!(self.swipe, Swipe::On { .. } | Swipe::Along(_))
    }
}

/// `1:02:03` or `2:03`.
pub fn clock(seconds: f64) -> String {
    let s = if seconds.is_finite() {
        seconds.max(0.0) as u64
    } else {
        0
    };
    let (h, m, s) = (s / 3600, s / 60 % 60, s % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_quick_taps_skip() {
        let t = Instant::now();
        let ms = |n| t + Duration::from_millis(n);
        let mut taps = Taps::default();
        assert_eq!(taps.tap(0.9, ms(0)), Tap::First);
        assert_eq!(taps.tap(0.9, ms(200)), Tap::Skip(SKIP));
        // A third quick tap skips again.
        assert_eq!(taps.tap(0.8, ms(400)), Tap::Skip(SKIP));
        assert_eq!(taps.tap(0.1, ms(500)), Tap::First);
        assert_eq!(taps.tap(0.1, ms(600)), Tap::Skip(-SKIP));
    }

    #[test]
    fn slow_taps_are_single() {
        let t = Instant::now();
        let mut taps = Taps::default();
        assert_eq!(taps.tap(0.1, t), Tap::First);
        assert_eq!(taps.tap(0.1, t + Duration::from_millis(400)), Tap::First);
    }

    #[test]
    fn double_tap_in_the_middle_is_play_pause_once() {
        let t = Instant::now();
        let ms = |n| t + Duration::from_millis(n);
        let mut taps = Taps::default();
        assert_eq!(taps.tap(0.5, ms(0)), Tap::First);
        assert_eq!(taps.tap(0.5, ms(100)), Tap::PlayPause);
        assert_eq!(taps.tap(0.5, ms(200)), Tap::First);
    }

    const SCREEN: (f32, f32) = (900.0, 400.0); // 280 from nothing to all

    fn level(m: Option<Move>) -> f32 {
        match m {
            Some(Move::Level(_, l)) => l,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn swipes_change_the_side_they_are_on() {
        let mut s = Swipes::default();
        s.pressed((100.0, 300.0), SCREEN);
        assert_eq!(s.moved((101.0, 290.0), SCREEN, |_| panic!()), None);
        assert!(!s.swiping());
        // Begins where the finger is now: no jump.
        let half = |_| 0.5;
        let begun = s.moved((101.0, 280.0), SCREEN, half);
        assert_eq!(begun, Some(Move::Level(Dial::Brightness, 0.5)));
        let up = level(s.moved((300.0, 210.0), SCREEN, half));
        assert!((up - 0.75).abs() < 0.001);
        assert!(s.swiping());

        s.pressed((800.0, 100.0), SCREEN);
        assert!(!s.swiping());
        let begun = s.moved((800.0, 120.0), SCREEN, half);
        assert_eq!(begun, Some(Move::Level(Dial::Volume, 0.5)));
        assert_eq!(level(s.moved((800.0, 399.0), SCREEN, half)), 0.0);
        // Back up from there at once.
        let up = level(s.moved((800.0, 371.0), SCREEN, half));
        assert!((up - 0.1).abs() < 0.001);
    }

    #[test]
    fn swipes_to_the_side_go_along() {
        let mut s = Swipes::default();
        s.pressed((400.0, 200.0), SCREEN);
        assert_eq!(s.moved((410.0, 202.0), SCREEN, |_| panic!()), None);
        assert_eq!(
            s.moved((420.0, 205.0), SCREEN, |_| panic!()),
            Some(Move::Along(0.0))
        );
        // Also when the finger then wanders up.
        assert_eq!(
            s.moved((510.0, 50.0), SCREEN, |_| panic!()),
            Some(Move::Along(0.1))
        );
        assert_eq!(
            s.moved((330.0, 200.0), SCREEN, |_| panic!()),
            Some(Move::Along(-0.1))
        );
        assert!(s.swiping());
        assert_eq!(swipe_span(30.0), 30.0);
        assert_eq!(swipe_span(600.0), 60.0);
        assert_eq!(swipe_span(3000.0), 200.0);
        assert_eq!(swipe_span(9000.0), 360.0);
    }

    #[test]
    fn other_moves_are_not_swipes() {
        let mut s = Swipes::default();
        for (from, to) in [
            ((400.0, 200.0), (440.0, 235.0)),
            ((400.0, 10.0), (400.0, 200.0)),
            ((400.0, 390.0), (400.0, 200.0)),
            ((10.0, 200.0), (300.0, 200.0)),
            ((890.0, 200.0), (600.0, 200.0)),
        ] {
            s.pressed(from, SCREEN);
            assert_eq!(s.moved(to, SCREEN, |_| 0.5), None);
            assert_eq!(s.moved((400.0, 100.0), SCREEN, |_| 0.5), None);
            assert!(!s.swiping());
        }
    }

    #[test]
    fn times() {
        assert_eq!(clock(0.0), "0:00");
        assert_eq!(clock(63.9), "1:03");
        assert_eq!(clock(3723.0), "1:02:03");
        assert_eq!(clock(-1.0), "0:00");
        assert_eq!(clock(f64::NAN), "0:00");
    }
}
