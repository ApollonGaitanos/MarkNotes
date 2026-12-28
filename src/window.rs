//! The size of the window, kept between runs. Where it stands is left to the
//! desktop, which on Wayland does not tell.

use eframe::egui::{Vec2, ViewportBuilder, vec2};
use serde::{Deserialize, Serialize};

const LEAST: Vec2 = vec2(680.0, 420.0);
/// Larger than any screen; a size beyond this can only be a mistake.
const MOST: f32 = 8192.0;
/// A size counts once it has stayed the same for this long, in seconds.
const REST: f64 = 1.0;
/// Enough when the app closes or the window is maximized, as nothing more
/// will follow. A maximized window may report its size before its state.
const REST_AT_END: f64 = 0.25;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Window {
    /// When it is not maximized.
    pub width: f32,
    pub height: f32,
    pub maximized: bool,
}

impl Default for Window {
    fn default() -> Self {
        Self {
            width: 1180.0,
            height: 760.0,
            maximized: false,
        }
    }
}

impl std::fmt::Display for Window {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let state = if self.maximized {
            "maximized, else "
        } else {
            ""
        };
        write!(f, "{state}{}x{}", self.width, self.height)
    }
}

/// One line for the system's log. How a window comes up depends on the
/// desktop, and there is no other trace of it.
pub fn log(what: &str) {
    eprintln!("MarkNotes window: {what}");
}

impl Window {
    /// Keep numbers from the settings file within reason.
    pub fn sane(self) -> Self {
        Self {
            width: self.width.clamp(LEAST.x, MOST),
            height: self.height.clamp(LEAST.y, MOST),
            ..self
        }
    }

    fn with(self, size: Option<Vec2>, maximized: bool) -> Self {
        let size = size.unwrap_or(vec2(self.width, self.height));
        Self {
            width: size.x,
            height: size.y,
            maximized,
        }
        .sane()
    }

    pub fn builder(self) -> ViewportBuilder {
        ViewportBuilder::default()
            .with_inner_size([self.width, self.height])
            .with_min_inner_size(LEAST)
            .with_maximized(self.maximized)
            // It takes screens with a scale like 150% for smaller than they
            // are. `Watch::fit` does this with the true size.
            .with_clamp_size_to_monitor_size(false)
    }
}

/// A size of the window while it is neither maximized nor full screen.
#[derive(Debug, Clone, Copy)]
struct Held {
    size: Vec2,
    /// What to remember for it.
    keep: Vec2,
    since: f64,
}

/// Follows the window while the app runs.
#[derive(Debug, Default)]
pub struct Watch {
    /// A state that is not remembered yet, and since when it has lasted.
    seen: Option<(Window, f64)>,
    now: f64,
    /// The present size, unless the window is maximized or full screen.
    held: Option<Held>,
    /// The size it had before that, until another one shows that it was not
    /// the large size reported early.
    left: Option<Held>,
    /// The last size that lasted, not remembered yet.
    rested: Option<Vec2>,
    /// Whether the size at the start has been compared with the screen.
    compared: bool,
    /// The size given instead of one that did not fit.
    fitted: Option<Vec2>,
}

impl Watch {
    fn lasted(&self, held: &Held) -> bool {
        self.now - held.since >= REST_AT_END
    }

    /// The window has a size of its own.
    fn enter(&mut self, known: Window, size: Vec2) {
        self.left = None;
        if let Some(held) = self.held {
            if held.size == size {
                if self.now - held.since >= REST {
                    self.rested = None;
                }
                return;
            }
            if self.lasted(&held) {
                self.rested = Some(held.keep);
            }
        }
        // One that was made smaller for this screen keeps the size for the
        // larger one.
        let ours = self
            .fitted
            .is_some_and(|f| (f - size).abs().max_elem() <= 1.0);
        let keep = if ours {
            vec2(known.width, known.height)
        } else {
            size
        };
        self.held = Some(Held {
            size,
            keep,
            since: self.now,
        });
    }

    /// The window has the size that the desktop gives it.
    fn leave(&mut self, size: Vec2) {
        if let Some(held) = self.held.take() {
            self.left = self.lasted(&held).then_some(held);
        }
        if let Some(left) = self.left.take_if(|l| l.size != size) {
            self.rested = Some(left.keep);
        }
    }

    /// The window fills the screen, which says nothing about its own size.
    pub fn full_screen(&mut self, size: Vec2, now: f64) {
        self.now = now;
        self.leave(size.round());
        self.seen = None;
    }

    /// Returns what to remember, once the window has come to rest. `known` is
    /// what is remembered already.
    pub fn step(&mut self, known: Window, size: Vec2, maximized: bool, now: f64) -> Option<Window> {
        self.now = now;
        let size = size.round();
        if maximized {
            self.leave(size);
        } else {
            self.enter(known, size);
        }
        // A maximized window keeps the size it goes back to.
        let own = self.held.map(|h| h.keep).or(self.rested);
        let state = known.with(own, maximized);
        if state == known {
            self.seen = None;
            if maximized {
                self.rested = None;
            }
            return None;
        }
        match self.seen {
            Some((seen, since)) if seen == state => {
                if now - since < REST {
                    return None;
                }
                self.seen = None;
                self.rested = None;
                Some(state)
            }
            _ => {
                self.seen = Some((state, now));
                None
            }
        }
    }

    /// Whether time alone will change something.
    pub fn waiting(&self) -> bool {
        self.seen.is_some() || self.rested.is_some()
    }

    /// What to remember if the app closes now.
    pub fn last(&self, known: Window) -> Option<Window> {
        let held = self.held.filter(|h| self.lasted(h)).map(|h| h.keep);
        let seen = self.seen.filter(|s| self.now - s.1 >= REST_AT_END);
        let maximized = seen.map_or(known.maximized, |s| s.0.maximized);
        let state = known.with(held.or(self.rested), maximized);
        (state != known).then_some(state)
    }

    /// The first time the screen is known, a smaller size if the window does
    /// not fit in it. Later sizes are the user's own choice.
    pub fn fit(&mut self, size: Vec2, screen: Option<Vec2>) -> Option<Vec2> {
        let screen = screen.filter(|s| s.x >= 1.0 && s.y >= 1.0)?;
        if std::mem::replace(&mut self.compared, true) {
            return None;
        }
        // Wayland gives the size of a turned screen as if it were not turned.
        if size.x <= screen.y && size.y <= screen.x {
            return None;
        }
        let one = |size: f32, screen: f32, least: f32| {
            if size > screen {
                (screen * 0.9).max(least.min(screen)).round()
            } else {
                size
            }
        };
        let fitted = vec2(
            one(size.x, screen.x, LEAST.x),
            one(size.y, screen.y, LEAST.y),
        );
        self.fitted = (fitted != size).then_some(fitted);
        self.fitted
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FULL_HD: Vec2 = vec2(1920.0, 1080.0);

    fn window(width: f32, height: f32, maximized: bool) -> Window {
        Window {
            width,
            height,
            maximized,
        }
    }

    #[test]
    fn a_size_is_remembered_when_it_rests() {
        let mut w = Watch::default();
        let known = Window::default();
        assert_eq!(w.step(known, vec2(1180.0, 760.0), false, 0.0), None);
        // While it is being dragged nothing is stored.
        for i in 0..100 {
            let size = vec2(1200.0 + i as f32, 800.0);
            assert_eq!(w.step(known, size, false, 1.0 + i as f64 * 0.1), None);
        }
        let size = vec2(1299.0, 800.0);
        assert_eq!(w.step(known, size, false, 11.5), None);
        let new = w.step(known, size, false, 12.0);
        assert_eq!(new, Some(window(1299.0, 800.0, false)));
        assert_eq!(w.step(new.unwrap(), size, false, 20.0), None);
        assert!(!w.waiting());
    }

    #[test]
    fn a_maximized_window_keeps_the_size_it_goes_back_to() {
        let mut w = Watch::default();
        let known = window(1000.0, 700.0, false);
        // X11 may report the new size a moment before the state.
        assert_eq!(w.step(known, FULL_HD, false, 0.0), None);
        assert_eq!(w.step(known, FULL_HD, true, 0.02), None);
        let new = w.step(known, FULL_HD, true, 1.1).unwrap();
        assert_eq!(new, window(1000.0, 700.0, true));
        assert_eq!(w.step(new, FULL_HD, true, 5.0), None);
        // And back.
        let size = vec2(1000.0, 700.0);
        assert_eq!(w.step(new, size, false, 6.0), None);
        assert_eq!(w.step(new, size, false, 7.0), Some(known));
    }

    #[test]
    fn closing_right_after_a_change_still_counts() {
        let mut w = Watch::default();
        let known = Window::default();
        w.step(known, vec2(900.0, 600.0), false, 1.0);
        assert!(w.waiting());
        w.step(known, vec2(900.0, 600.0), false, 1.4);
        let small = window(900.0, 600.0, false);
        assert_eq!(w.last(known), Some(small));
        // But not a state that has only flashed by.
        w.step(known, vec2(950.0, 600.0), false, 2.0);
        assert_eq!(w.last(known), Some(small));
        let mut w = Watch::default();
        w.step(known, vec2(950.0, 600.0), false, 2.0);
        assert_eq!(w.last(known), None);
    }

    const SMALL: Vec2 = vec2(970.0, 620.0);
    const LARGE: Vec2 = vec2(2560.0, 1400.0);

    /// Steps of size, maximized and time, then a long rest.
    fn after(steps: &[(Vec2, bool, f64)]) -> Window {
        let mut w = Watch::default();
        let mut known = Window::default();
        let last = steps.last().unwrap();
        let rest = (1..=5).map(|i| (last.0, last.1, last.2 + f64::from(i)));
        for (size, maximized, now) in steps.iter().copied().chain(rest) {
            if let Some(new) = w.step(known, size, maximized, now) {
                known = new;
            }
        }
        assert!(!w.waiting());
        assert_eq!(w.last(known), None);
        known
    }

    #[test]
    fn a_recent_size_survives_maximizing() {
        let start = vec2(1180.0, 760.0);
        let want = window(970.0, 620.0, true);
        // The size and the state together, or either of them first.
        for steps in [
            &[(LARGE, true, 5.7)][..],
            &[(SMALL, true, 5.7), (LARGE, true, 5.72)],
            &[(LARGE, false, 5.7), (LARGE, true, 5.72)],
            &[(LARGE, false, 5.7), (LARGE, true, 6.2)],
        ] {
            let mut all = vec![(start, false, 0.0), (SMALL, false, 5.0)];
            all.extend(steps);
            assert_eq!(after(&all), want, "{steps:?}");
            // And back again.
            all.push((SMALL, false, 9.0));
            assert_eq!(after(&all), window(970.0, 620.0, false));
        }
    }

    #[test]
    fn sizes_on_the_way_are_not_kept() {
        let start = vec2(1180.0, 760.0);
        let mut steps = vec![(start, false, 0.0)];
        for i in 0..50 {
            let t = 5.0 + f64::from(i) * 0.02;
            steps.push((vec2(1100.0 - i as f32, 700.0), false, t));
        }
        steps.push((LARGE, true, 6.01));
        assert_eq!(after(&steps), window(1180.0, 760.0, true));
        // The one that lasted before the window grew step by step.
        let steps = [
            (start, false, 0.0),
            (SMALL, false, 5.0),
            (vec2(1500.0, 900.0), false, 5.7),
            (vec2(2200.0, 1200.0), false, 5.75),
            (LARGE, true, 5.8),
        ];
        assert_eq!(after(&steps), window(970.0, 620.0, true));
        // Back at the remembered size before maximizing.
        let steps = [
            (start, false, 0.0),
            (SMALL, false, 5.0),
            (start, false, 5.7),
            (LARGE, true, 9.0),
        ];
        assert_eq!(after(&steps), window(1180.0, 760.0, true));
    }

    #[test]
    fn a_recent_size_survives_maximizing_and_closing_at_once() {
        let mut w = Watch::default();
        let known = Window::default();
        w.step(known, vec2(1180.0, 760.0), false, 0.0);
        w.step(known, SMALL, false, 5.0);
        w.step(known, LARGE, true, 5.7);
        assert_eq!(w.last(known), Some(window(970.0, 620.0, false)));
        w.step(known, LARGE, true, 6.0);
        assert_eq!(w.last(known), Some(window(970.0, 620.0, true)));
    }

    #[test]
    fn full_screen_is_not_a_size() {
        let mut w = Watch::default();
        let known = Window::default();
        w.step(known, SMALL, false, 0.0);
        // The size arrives before the state.
        w.step(known, LARGE, false, 0.7);
        for i in 0..20 {
            w.full_screen(LARGE, 0.72 + f64::from(i));
        }
        assert_eq!(w.last(known), Some(window(970.0, 620.0, false)));
        w.step(known, LARGE, true, 30.0);
        let new = w.step(known, LARGE, true, 31.0);
        assert_eq!(new, Some(window(970.0, 620.0, true)));
    }

    #[test]
    fn a_window_from_a_larger_screen_is_made_to_fit() {
        let mut w = Watch::default();
        let known = window(2400.0, 1000.0, false);
        let size = vec2(2400.0, 1000.0);
        assert_eq!(w.fit(size, None), None);
        assert_eq!(w.fit(size, Some(Vec2::ZERO)), None);
        let fitted = w.fit(size, Some(FULL_HD)).unwrap();
        assert_eq!(fitted, vec2(1728.0, 1000.0));
        // The larger size is kept for the larger screen,
        assert_eq!(w.step(known, fitted, false, 1.0), None);
        assert_eq!(w.step(known, fitted, false, 9.0), None);
        assert!(!w.waiting());
        // until the user picks another. That one is not touched again.
        let chosen = vec2(2000.0, 900.0);
        assert_eq!(w.fit(chosen, Some(FULL_HD)), None);
        assert_eq!(w.step(known, chosen, false, 10.0), None);
        let new = w.step(known, chosen, false, 11.0);
        assert_eq!(new, Some(window(2000.0, 900.0, false)));
    }

    #[test]
    fn a_tall_window_on_a_turned_screen_is_left_alone() {
        let mut w = Watch::default();
        assert_eq!(w.fit(vec2(1000.0, 1800.0), Some(FULL_HD)), None);
        let mut w = Watch::default();
        let fitted = w.fit(vec2(1200.0, 1800.0), Some(FULL_HD));
        assert_eq!(fitted, Some(vec2(1200.0, 972.0)));
    }

    #[test]
    fn odd_numbers_make_a_usable_window() {
        for bad in [f32::MIN, -1.0, 0.0, 1e30, f32::INFINITY] {
            let w = window(bad, bad, false).sane();
            assert!(w.width >= LEAST.x && w.height >= LEAST.y);
            assert!(w.width <= MOST && w.height <= MOST);
        }
        let b = window(1500.0, 900.0, true).builder();
        assert_eq!(b.inner_size, Some(vec2(1500.0, 900.0)));
        assert_eq!(b.maximized, Some(true));
        assert_eq!(b.min_inner_size, Some(LEAST));
    }
}
