//! Sponsors in YouTube videos, as viewers marked them (SponsorBlock): a button
//! to skip them, or they are skipped by themselves.

use online::sponsor::{self, Segment, Skip};

use super::*;

#[derive(Default)]
pub(super) struct Sponsors {
    /// The video that was asked about.
    id: String,
    segments: Vec<Segment>,
    /// What to skip of them, worked out for these kinds and this length.
    skips: Vec<Skip>,
    made_for: (&'static str, f64),
    /// Where those that were skipped by themselves began. Who goes back into
    /// one wants to see it.
    done: Vec<f64>,
    /// The position at the last look.
    last: f64,
}

impl App {
    /// Something else plays.
    pub(super) fn forget_sponsors(&self) {
        self.sponsors.take();
        self.ui.set_marks(ModelRc::default());
        self.ui.set_sponsor("".into());
    }

    /// The file is open: ask what is marked in it.
    pub(super) fn ask_about_sponsors(&self) {
        if self.settings.borrow().sponsors == "off" || self.ui.get_live() {
            return;
        }
        let Some(id) = self.youtube_id() else { return };
        {
            let mut now = self.sponsors.borrow_mut();
            if now.id == id {
                return;
            }
            now.id.clone_from(&id);
        }
        let android = self.android.clone();
        std::thread::spawn(move || {
            let found = match platform::fetch(&android, &sponsor::address(&id)) {
                Ok(answer) => sponsor::parse(answer.as_bytes(), &id),
                Err(e) if e == "status 404" => Vec::new(),
                Err(e) => {
                    log::info!("SponsorBlock: {e}");
                    return;
                }
            };
            log::info!("SponsorBlock: {} parts", found.len());
            let _ = slint::invoke_from_event_loop(move || {
                with_app(|app| {
                    let mut now = app.sponsors.borrow_mut();
                    if now.id == id {
                        now.segments = found;
                        now.made_for = Default::default();
                    }
                });
            });
        });
    }

    /// The YouTube video that plays, or that the file was downloaded from.
    fn youtube_id(&self) -> Option<String> {
        if let Some(stream) = &*self.stream.borrow() {
            return sponsor::id_in_link(&stream.station.url).map(str::to_owned);
        }
        if let Some(id) = sponsor::id_in_name(&self.ui.get_video_title()) {
            return Some(id.to_owned());
        }
        // yt-dlp can keep the link in the file.
        ["purl", "comment"].iter().find_map(|tag| {
            let text = self
                .player
                .get_string(&format!("metadata/by-key/{tag}"))
                .unwrap_or_default();
            sponsor::id_in_link(&text).map(str::to_owned)
        })
    }

    /// The settings changed.
    pub(super) fn sponsors_changed(&self) {
        self.sponsors.borrow_mut().done.clear();
        self.ask_about_sponsors();
        self.look_for_sponsors(self.ui.get_position().into());
    }

    /// Several times a second while something plays, here or on a TV.
    pub(super) fn look_for_sponsors(&self, pos: f64) {
        let (how, kinds) = {
            let settings = self.settings.borrow();
            (settings.sponsors, settings.sponsor_kinds)
        };
        let duration = f64::from(self.ui.get_duration());
        let mut button = String::new();
        let mut skip = None;
        {
            let mut s = self.sponsors.borrow_mut();
            let last = std::mem::replace(&mut s.last, pos);
            if s.segments.is_empty() {
                return;
            }
            let kinds = if how == "off" { "" } else { kinds };
            if s.made_for != (kinds, duration) {
                s.made_for = (kinds, duration);
                s.skips = if kinds.is_empty() || duration <= 0.0 {
                    Vec::new()
                } else {
                    sponsor::skips(&s.segments, kinds, duration)
                };
                let part = |t: f64| (t / duration) as f32;
                let marks: Vec<Mark> = s
                    .skips
                    .iter()
                    .map(|k| Mark {
                        from: part(k.start),
                        to: part(k.end),
                    })
                    .collect();
                self.ui.set_marks(ModelRc::new(VecModel::from(marks)));
            }
            if let Some(now) = sponsor::at(&s.skips, pos).map(|i| s.skips[i]) {
                // By itself only when playing runs into it, not while the user
                // looks around.
                if how == "auto"
                    && !s.done.contains(&now.start)
                    && self.ui.get_playing()
                    && sponsor::flowed(last, pos, self.speed.get())
                {
                    s.done.push(now.start);
                    s.last = now.end;
                    skip = Some(now);
                } else {
                    button = format!("Skip {}", now.kind.name());
                }
            }
        }
        if self.ui.get_sponsor() != button.as_str() {
            self.ui.set_sponsor(button.into());
        }
        if let Some(part) = skip {
            self.seek_to(part.end);
            let (first, rest) = part.kind.name().split_at(1);
            let text = format!(
                "{}{rest} skipped ({})",
                first.to_uppercase(),
                clock((part.end - pos).round())
            );
            self.message(&text, 2500);
        }
    }

    /// The button.
    pub(super) fn skip_sponsor(&self) {
        let pos = f64::from(self.ui.get_position());
        let part = {
            let s = self.sponsors.borrow();
            sponsor::at(&s.skips, pos).map(|i| s.skips[i])
        };
        self.ui.set_sponsor("".into());
        if let Some(part) = part {
            self.seek_to(part.end);
        }
    }
}
