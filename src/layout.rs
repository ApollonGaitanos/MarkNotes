//! How the window is shared between the sidebar, the editor and the preview.
//!
//! The settings keep what the user asked for. What is shown is worked out from
//! that and the present window, so a small window never overwrites the wish.

pub const SIDE: f32 = 260.0;
pub const HALF: f32 = 0.5;

const SIDE_MIN: f32 = 190.0;
const SIDE_MAX: f32 = 460.0;
/// What the sidebar always leaves for the note.
const MAIN_MIN: f32 = 320.0;
/// The least for the editor and for the preview, where there is room for it.
const PANE_MIN: f32 = 200.0;

/// Width of the sidebar in a window with `total` room.
pub fn side_width(wanted: f32, total: f32) -> f32 {
    let total = total.max(0.0);
    let least = SIDE_MIN.min(total * 0.5);
    let most = SIDE_MAX.min(total - MAIN_MIN).max(least);
    wanted.clamp(least, most)
}

/// The editor's part of `total` when it stands beside the preview. There is
/// always some room to move the divider, however narrow the window is.
pub fn split(wanted: f32, total: f32) -> f32 {
    let least = (PANE_MIN / total.max(1.0)).min(0.3);
    wanted.clamp(least, 1.0 - least)
}

/// The editor's part while the view changes from preview only (0) through both
/// (1) to editor only (2).
pub fn editor_share(split: f32, view: f32) -> f32 {
    if view <= 1.0 {
        split * view.max(0.0)
    } else {
        split + (1.0 - split) * (view.min(2.0) - 1.0)
    }
}

/// A divider held by the pointer.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Grab<K> {
    key: K,
    /// From the divider to the point where it was taken hold of.
    offset: f32,
}

impl<K: Copy + PartialEq> Grab<K> {
    /// Where the divider `key`, now at `edge`, should go for a pointer at `at`
    /// that was pressed at `press`. Nothing moves until the pointer does.
    pub fn follow(held: &mut Option<Self>, key: K, edge: f32, press: f32, at: f32) -> f32 {
        let grab = match held {
            Some(grab) if grab.key == key => *grab,
            _ => *held.insert(Self {
                key,
                offset: press - edge,
            }),
        };
        at - grab.offset
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WISHES: [f32; 8] = [f32::MIN, -5.0, 0.0, 0.3, 0.5, 250.0, 900.0, f32::MAX];

    #[test]
    fn every_window_gets_sound_widths() {
        for step in 0..4000 {
            let total = step as f32 * 0.7 - 20.0;
            let room = total.max(0.0);
            for wish in WISHES {
                let side = side_width(wish, total);
                assert!(side >= 0.0 && side <= room * 0.5 + 0.01 || side <= room - MAIN_MIN);
                assert!(side <= SIDE_MAX);
                assert!(room < 510.0 || side >= SIDE_MIN);
                let part = split(wish, total);
                assert!((0.3..=0.7).contains(&part) || part * room >= PANE_MIN - 0.01);
                assert!((0.3..=0.7).contains(&part) || (1.0 - part) * room >= PANE_MIN - 0.01);
            }
            // The divider between the panes can always be moved.
            assert!(split(1.0, total) - split(0.0, total) >= 0.39);
        }
    }

    #[test]
    fn a_wish_that_fits_is_kept_exactly() {
        assert_eq!(side_width(333.0, 1100.0), 333.0);
        assert_eq!(side_width(460.0, 680.0), 360.0);
        assert_eq!(split(0.62, 900.0), 0.62);
        assert_eq!(split(HALF, 0.0), HALF);
    }

    #[test]
    fn views_blend_without_jumps() {
        for split in [0.2, 0.5, 0.8] {
            assert_eq!(editor_share(split, 0.0), 0.0);
            assert_eq!(editor_share(split, 1.0), split);
            assert_eq!(editor_share(split, 2.0), 1.0);
            let mut last = 0.0;
            for i in 0..=200 {
                let now = editor_share(split, i as f32 / 100.0);
                assert!(now >= last && now - last < 0.011);
                last = now;
            }
        }
    }

    #[test]
    fn a_divider_keeps_its_distance_from_the_pointer() {
        let mut held = None;
        // Taken 3 points to its right: it does not jump under the pointer.
        assert_eq!(Grab::follow(&mut held, 1, 260.0, 263.0, 263.0), 260.0);
        assert_eq!(Grab::follow(&mut held, 1, 260.0, 263.0, 264.0), 261.0);
        // Past the limit and back: it follows from where it was left.
        assert_eq!(Grab::follow(&mut held, 1, 460.0, 263.0, 903.0), 900.0);
        assert_eq!(Grab::follow(&mut held, 1, 460.0, 263.0, 453.0), 450.0);
        // Another divider starts afresh.
        assert_eq!(Grab::follow(&mut held, 2, 500.0, 499.0, 510.0), 511.0);
    }
}
