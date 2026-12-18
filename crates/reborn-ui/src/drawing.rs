//! Drawing a frame: the screen slide and the visible rows.
use crate::*;

impl Ui {
    pub fn take_artwork_frame(&self) -> bool {
        self.artwork_frame.replace(false)
    }
    // The server does not report a byte count. Sweep below the status bar
    // without implying a percentage or covering the current selection.
    fn loading_bar(&self, m: &AppModel, frame: &mut Vec<Quad>) {
        let browsing = matches!(
            m.screen,
            Screen::SpotifyTracks
                | Screen::SpotifyAlbums
                | Screen::SpotifyPlaylists
                | Screen::SpotifySearch
        );
        let art = self.artwork_loading
            && (!self.wanted.borrow().is_empty() || !self.wanted_logos.borrow().is_empty());
        let visible = !m.screen_off
            && m.navigation.modal.is_none()
            && self.keyboard.is_none()
            && self.alert.is_none()
            && self.pairing.is_none()
            && !self.update_run
            && (art || (browsing && self.spotify_loading));
        self.loading_bar_drawn.set(visible);
        if visible {
            let phase = self.spin_phase();
            let width = theme::WIDTH;
            let segment = width * 0.24;
            let x = (width - segment) * (0.5 - 0.5 * (phase * std::f32::consts::TAU).cos());
            frame.push(Quad::rect(0., 35., width, 2., theme::color::RING_TRACK));
            frame.push(Quad::rect(x, 35., segment, 2., theme::color::ACCENT));
        }
    }
    pub fn draw(&self, m: &AppModel, tracks: &[Track], has_art: bool) -> Vec<Quad> {
        self.artwork_frame.set(true);
        self.wanted.borrow_mut().clear();
        self.wanted_logos.borrow_mut().clear();
        self.motion.begin_frame();
        self.spinner_drawn.set(false);
        glyph_cache::begin_frame();
        let mut frame = screens::draw(self, m, tracks, has_art);
        self.loading_bar(m, &mut frame);
        self.flow.borrow_mut().end_frame();
        // Each screen is recoloured before the slide keeps it, so a slide into or out of a film
        // recolours only the other screen.
        if self.light && self.skin.is_none() && !screens::film_playing(m) {
            crate::light::apply(&mut frame);
        }
        let frame = if self.ui_motion {
            self.slide_screens(m, frame)
        } else {
            frame
        };
        glyph_cache::end_frame(&frame);
        frame
    }

    /// A new screen slides in from the right over the last one (Back: the
    /// last one slides out to the right), 200 ms, eased out.
    pub(crate) fn slide_screens(&self, m: &AppModel, frame: Vec<Quad>) -> Vec<Quad> {
        let now = Instant::now();
        let here = (
            m.screen,
            m.navigation.filter.clone(),
            m.navigation.history.len(),
        );
        {
            let mut seen = self.seen.borrow_mut();
            // The buffer the last frame was kept in, for this one unless a slide takes it: a
            // frame is kept on every redraw and the screen changes only now and then.
            let mut kept = Vec::new();
            if let Some((screen, filter, depth, old)) = seen.take() {
                // Typing changes the search page's text, not the page; a
                // section shown alone (See All) is a page of its own.
                let section = |f: &str| catalog::search_parts(f).1;
                let moved = screen != here.0
                    || (filter != here.1 && screen != Screen::Search)
                    || (screen == Screen::Search && section(&filter) != section(&here.1));
                // Cover Flow's cover flight is its own transition.
                if moved && !m.screen_off && self.transition.get().is_none() && !old.is_empty() {
                    *self.slide.borrow_mut() = Some(Slide {
                        started: now,
                        push: here.2 >= depth,
                        old,
                    });
                } else {
                    kept = old;
                }
            }
            kept.clone_from(&frame);
            *seen = Some((here.0, here.1, here.2, kept));
        }
        let mut slide = self.slide.borrow_mut();
        let Some(s) = slide.as_ref() else {
            return frame;
        };
        let p = motion::ease_out(now.saturating_duration_since(s.started).as_secs_f32() / SLIDE_S);
        if p >= 1. || m.screen_off {
            *slide = None;
            return frame;
        }
        let mut old = s.old.clone();
        for q in &mut old {
            q.focus_target = false;
        }
        let mut new = frame;
        let w = theme::WIDTH;
        let mut out = Vec::with_capacity(old.len() + new.len());
        if s.push {
            motion::shift(&mut old, -w * 0.3 * p);
            motion::shift(&mut new, w * (1. - p));
            out.extend(old);
            out.extend(new);
        } else {
            motion::shift(&mut new, -w * 0.3 * (1. - p));
            motion::shift(&mut old, w * p);
            out.extend(new);
            out.extend(old);
        }
        out
    }

    /// List rows one screen shows: the skin's list, else Reborn's own.
    pub(crate) fn visible_count(&self, m: &AppModel, tracks: &[Track]) -> usize {
        self.skin
            .as_deref()
            .and_then(|skin| {
                let (key, _, _) = screens::skin_layout(skin, self, m, tracks)?;
                skin.list_rows(key)
            })
            .unwrap_or_else(|| screens::visible_rows_for(m.screen))
    }
}
