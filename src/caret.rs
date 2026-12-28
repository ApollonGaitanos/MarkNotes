//! The editor's visible caret. While typing it glides to its new place.
//!
//! This is only a drawing. The real cursor has already moved, and clicks,
//! selection and the input method never look at the values here.

use eframe::egui::{Pos2, Rect};

use crate::theme::ease_out;

const GLIDE: f64 = 0.08;
/// The first frame already shows this much of the motion, so that the caret
/// never seems to wait after a key.
const HEAD_START: f64 = 1.0 / 60.0;
/// Longer steps, such as a paste, would sweep over the text. They snap.
const FARTHEST: f32 = 48.0;

/// Where the caret belongs, as laid out in this frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Target {
    pub doc: u64,
    /// Position inside the laid out text, which scrolling does not change.
    pub at: Pos2,
    /// Both ends of the selection.
    pub sel: (usize, usize),
    /// Where the text starts on screen, and the part of it that is visible.
    pub origin: Pos2,
    pub area: Rect,
}

#[derive(Debug, Default)]
pub struct Caret {
    last: Option<Target>,
    /// Where the glide began, and when.
    glide: Option<(f32, f64)>,
    /// Start of the current blink cycle.
    since: f64,
}

impl Caret {
    /// Forget the past, so that the caret next appears right in its place.
    pub fn reset(&mut self) {
        self.last = None;
        self.glide = None;
    }

    /// Take in this frame's target. `typed` says that the user has just
    /// changed the text here. Returns the horizontal position to draw at.
    pub fn step(&mut self, now: Target, typed: bool, time: f64, smooth: bool) -> f32 {
        let last = self.last.replace(now);
        if last != Some(now) || typed {
            self.since = time;
        }
        let Some(last) = last.filter(|_| smooth) else {
            self.glide = None;
            return now.at.x;
        };
        let still = (last.doc, last.origin, last.area) == (now.doc, now.origin, now.area);
        let shown = self.place(last.at.x, time);
        if !still || (last.sel != now.sel && !typed) {
            self.glide = None;
        } else if last.at != now.at {
            let plain = last.sel.0 == last.sel.1 && now.sel.0 == now.sel.1;
            let near = last.at.y == now.at.y && (now.at.x - shown).abs() <= FARTHEST;
            self.glide = (typed && plain && near).then_some((shown, time - HEAD_START));
        }
        self.place(now.at.x, time)
    }

    fn place(&mut self, target: f32, time: f64) -> f32 {
        let Some((from, start)) = self.glide else {
            return target;
        };
        let t = ((time - start) / GLIDE) as f32;
        if t >= 1.0 {
            self.glide = None;
            return target;
        }
        from + (target - from) * ease_out(t.max(0.0))
    }

    pub fn gliding(&self) -> bool {
        self.glide.is_some()
    }

    /// Whether the blinking caret is lit, and the seconds until that changes.
    pub fn blink(&self, time: f64, on: f32, off: f32) -> (bool, f32) {
        let at = ((time - self.since).max(0.0) % f64::from(on + off)) as f32;
        if at < on {
            (true, on - at)
        } else {
            (false, on + off - at)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::{pos2, vec2};

    const FRAME: f64 = 1.0 / 60.0;

    fn at(x: f32, cursor: usize) -> Target {
        Target {
            doc: 1,
            at: pos2(x, 10.0),
            sel: (cursor, cursor),
            origin: pos2(28.0, 20.0),
            area: Rect::from_min_size(pos2(0.0, 0.0), vec2(500.0, 400.0)),
        }
    }

    /// A caret at rest at x = 100.
    fn resting() -> Caret {
        let mut c = Caret::default();
        assert_eq!(c.step(at(100.0, 5), false, 0.0, true), 100.0);
        c
    }

    #[test]
    fn typing_glides_there_without_overshoot_and_stops() {
        for (to, cursor) in [(109.0, 6), (91.0, 4)] {
            let mut c = resting();
            let mut last = 100.0;
            let mut frames = 0;
            let mut x = c.step(at(to, cursor), true, 1.0, true);
            assert!(x != 100.0 && x != to, "starts at once: {x}");
            while c.gliding() {
                assert!((to - x).abs() < (to - last).abs());
                assert!((x - 100.0) * (x - to) <= 0.0, "{x} is out of bounds");
                last = x;
                frames += 1;
                x = c.step(at(to, cursor), false, 1.0 + f64::from(frames) * FRAME, true);
            }
            assert_eq!(x, to);
            assert!((3..=6).contains(&frames), "{frames} frames");
        }
    }

    #[test]
    fn fast_typing_goes_on_from_the_visible_place() {
        let mut c = resting();
        let mut shown = 100.0;
        for i in 1..=40 {
            let target = 100.0 + 9.0 * i as f32;
            let x = c.step(at(target, 5 + i), true, f64::from(i as u32) * FRAME, true);
            assert!(x > shown && x < target);
            assert!(target - x < 20.0, "lags behind by {}", target - x);
            shown = x;
        }
    }

    #[test]
    fn everything_else_snaps() {
        let base = at(109.0, 6);
        let other = |change: fn(&mut Target)| {
            let mut t = base;
            change(&mut t);
            t
        };
        for (what, target, typed, smooth) in [
            ("arrow key or click", base, false, true),
            ("animations off", base, true, false),
            ("another note", other(|t| t.doc = 2), true, true),
            ("another row", other(|t| t.at.y = 33.0), true, true),
            ("scrolling", other(|t| t.origin.y = -5.0), true, true),
            ("resizing", other(|t| t.area.max.x = 300.0), true, true),
            ("a selection", other(|t| t.sel = (2, 6)), true, true),
            ("a long paste", other(|t| t.at.x = 400.0), true, true),
        ] {
            let mut c = resting();
            assert_eq!(c.step(target, typed, 1.0, smooth), target.at.x, "{what}");
            assert!(!c.gliding(), "{what}");
        }
        // Also in the middle of a glide.
        let mut c = resting();
        c.step(base, true, 1.0, true);
        assert!(c.gliding());
        assert_eq!(c.step(at(100.0, 5), false, 1.0 + FRAME, true), 100.0);
        c.step(base, true, 2.0, true);
        c.reset();
        assert_eq!(c.step(at(105.0, 6), true, 2.0 + FRAME, true), 105.0);
    }

    #[test]
    fn blinking_starts_over_with_every_change() {
        let mut c = resting();
        c.step(at(109.0, 6), true, 10.0, true);
        assert_eq!(c.blink(10.25, 0.5, 0.5), (true, 0.25));
        assert_eq!(c.blink(10.75, 0.5, 0.5), (false, 0.25));
        assert_eq!(c.blink(11.25, 0.5, 0.5), (true, 0.25));
        // Standing still does not restart it, moving does.
        c.step(at(109.0, 6), false, 10.7, true);
        assert!(!c.blink(10.75, 0.5, 0.5).0);
        c.step(at(100.0, 5), false, 10.7, true);
        assert!(c.blink(10.75, 0.5, 0.5).0);
    }
}
