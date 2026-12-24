//! macOS winit has Locked but no Confined. While the native pointer is
//! stationary, drive the game's own cursor with relative mouse movement.
use super::{App, CONTENT_HEIGHT, CONTENT_WIDTH};
use crate::present::fit;
use std::sync::Arc;
use winit::dpi::PhysicalPosition;
use winit::window::{CursorGrabMode, Window};

type Point = (f64, f64);

#[derive(Default)]
pub(super) struct Mouse {
    grab: Option<Arc<Window>>,
    disabled: bool,
}

impl Mouse {
    pub(super) fn locked(&self) -> bool {
        self.grab.is_some()
    }

    pub(super) fn toggle(&mut self) {
        self.disabled = !self.disabled;
    }

    fn acquire(&mut self, window: &Arc<Window>) {
        if self.locked() || self.disabled || !window.has_focus() {
            return;
        }
        match window.set_cursor_grab(CursorGrabMode::Locked) {
            Ok(()) => self.grab = Some(Arc::clone(window)),
            Err(err) => {
                // Fall back to normal window input. Cmd+G can retry.
                self.disabled = true;
                eprintln!("Mouse capture unavailable: {err}");
            }
        }
    }

    pub(super) fn release(&mut self, restore: Option<Point>) {
        let Some(window) = self.grab.take() else {
            return;
        };
        if let Err(err) = window.set_cursor_grab(CursorGrabMode::None) {
            eprintln!("Mouse release failed: {err}");
        }
        // Only transfer the software pointer back to the OS in this window.
        // A focus change must never move the pointer in another application.
        if let Some((x, y)) = restore
            && window.has_focus()
        {
            let _ = window.set_cursor_position(PhysicalPosition::new(x, y));
        }
    }
}

impl Drop for Mouse {
    fn drop(&mut self) {
        self.release(None);
    }
}

impl App {
    pub(super) fn sync_mouse(&mut self) {
        let live = self.live_input() && !self.measuring() && !self.finished;
        // cursor_hidden means an in-game sprite was actually painted. Never
        // capture a pointer we can't display, including under missing assets.
        if live
            && self.game.running()
            && self.cursor_hidden
            && self.pointer_logical.is_some()
            && !self.modifiers.super_key()
            && !self.mouse.disabled
            && let Some(window) = &self.window
        {
            self.mouse.acquire(window);
        } else {
            self.mouse
                .release(if live { self.cursor_physical } else { None });
        }
    }
}

/// NSEvent deltas are in points, but the renderer and input share a physical
/// (possibly letterboxed) viewport. Discard overshoot so reversing at a map
/// edge moves the cursor immediately, even after a long push against it.
pub(super) fn advance(size: (u32, u32), scale: f64, at: Point, delta: Point) -> Option<Point> {
    let (x, y, w, h) = fit(size.0, size.1)?;
    if w == 0 || h == 0 || !scale.is_finite() || scale <= 0.0 {
        return None;
    }
    let axis = |origin: u32, length: u32, pixels: u32, p: f64, d: f64| {
        let pos = d.mul_add(scale, p);
        let min = f64::from(origin);
        // Center of the last canvas pixel, even in a scaled-down window.
        let max = min + f64::from(length) * (1.0 - 0.5 / f64::from(pixels));
        pos.is_finite().then(|| pos.clamp(min, max))
    };
    Some((
        axis(x, w, CONTENT_WIDTH, at.0, delta.0)?,
        axis(y, h, CONTENT_HEIGHT, at.1, delta.1)?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::present::logical;

    #[test]
    fn fast_push_hits_every_edge_and_corner_on_different_surfaces() {
        for (w, h, scale) in [
            (1280, 960, 1.),
            (2560, 1920, 2.),
            (800, 600, 1.),
            (3200, 1800, 2.),
            (1024, 1440, 2.),
        ] {
            let at = (f64::from(w) / 2., f64::from(h) / 2.);
            for dx in [-1, 0, 1] {
                for dy in [-1, 0, 1] {
                    let delta = (f64::from(dx) * 5000., f64::from(dy) * 5000.);
                    let (x, y) = advance((w, h), scale, at, delta).unwrap();
                    let (lx, ly) = logical(w, h, x, y).unwrap();
                    assert_eq!(lx, [0, 640, 1279][(dx + 1) as usize]);
                    assert_eq!(ly, [0, 480, 959][(dy + 1) as usize]);
                }
            }
        }
    }

    #[test]
    fn retina_motion_keeps_fractional_points_and_discards_overshoot() {
        let mov = |at, delta| advance((2560, 1920), 2., at, delta).unwrap();
        let near = mov((0., 0.), (0.25, 0.75));
        assert_eq!(near, (0.5, 1.5));
        let pushed = mov(near, (9000., 9000.));
        assert_eq!(pushed, (2559., 1919.));
        assert_eq!(mov(pushed, (-10., -12.)), (2539., 1895.));
    }

    #[test]
    fn invalid_inputs_are_ignored() {
        let p = (10., 10.);
        assert_eq!(advance((0, 600), 2., p, p), None);
        assert_eq!(advance((800, 600), 2., p, (f64::NAN, 0.)), None);
        assert_eq!(advance((800, 600), 0., p, p), None);
    }
}
