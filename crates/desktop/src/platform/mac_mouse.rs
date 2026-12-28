//! macOS winit has Locked but no Confined. While the native pointer is
//! stationary, drive the game's own cursor with relative mouse movement.
use super::App;
use crate::present::fit_for;
use std::sync::Arc;
use winit::dpi::PhysicalPosition;
use winit::window::{CursorGrabMode, Window};

type Point = (f64, f64);

#[derive(Default)]
enum Grab<T> {
    #[default]
    Free,
    Held(T),
    Releasing(T),
}

impl<T> Grab<T> {
    // Keep the handle until the window system confirms release. On retry
    // the original focus and pointer position can already be obsolete.
    fn unlock<E>(&mut self, release: impl FnOnce(&T) -> Result<(), E>) -> Result<Option<T>, E> {
        let (Self::Held(handle) | Self::Releasing(handle)) = self else {
            return Ok(None);
        };
        if let Err(err) = release(handle) {
            *self = match std::mem::take(self) {
                Self::Held(window) => Self::Releasing(window),
                pending => pending,
            };
            return Err(err);
        }
        match std::mem::take(self) {
            Self::Held(window) => Ok(Some(window)),
            _ => Ok(None),
        }
    }
}

#[derive(Default)]
pub(super) struct Mouse {
    grab: Grab<Arc<Window>>,
    disabled: bool,
}

impl Mouse {
    pub(super) fn locked(&self) -> bool {
        !matches!(self.grab, Grab::Free)
    }

    pub(super) fn releasing(&self) -> bool {
        matches!(self.grab, Grab::Releasing(_))
    }

    pub(super) fn toggle(&mut self) {
        self.disabled = !self.disabled;
    }

    fn acquire(&mut self, window: &Arc<Window>) {
        if self.locked() || self.disabled || !window.has_focus() {
            return;
        }
        match window.set_cursor_grab(CursorGrabMode::Locked) {
            Ok(()) => self.grab = Grab::Held(Arc::clone(window)),
            Err(err) => {
                // Fall back to normal window input. Cmd+G can retry.
                self.disabled = true;
                eprintln!("Mouse capture unavailable: {err}");
            }
        }
    }

    pub(super) fn release(&mut self, restore: Option<Point>) {
        let retry = self.releasing();
        let window = match self
            .grab
            .unlock(|w| w.set_cursor_grab(CursorGrabMode::None))
        {
            Ok(Some(window)) => window,
            Ok(None) => return,
            Err(err) => {
                if !retry {
                    eprintln!("Mouse release failed, will retry: {err}");
                }
                return;
            }
        };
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
        if self.mouse.releasing() {
            self.mouse.release(None);
            return;
        }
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
pub(super) fn advance(
    size: (u32, u32),
    canvas: (u32, u32),
    scale: f64,
    at: Point,
    delta: Point,
) -> Option<Point> {
    let (x, y, w, h) = fit_for(size.0, size.1, canvas)?;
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
        axis(x, w, canvas.0, at.0, delta.0)?,
        axis(y, h, canvas.1, at.1, delta.1)?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::present::logical;

    #[test]
    fn release_retries_keep_the_handle_without_restoring_a_stale_position() {
        let mut grab = Grab::Held(42);
        for _ in 0..2 {
            assert_eq!(grab.unlock(|_| Err("busy")), Err("busy"));
            assert!(matches!(grab, Grab::Releasing(42)));
        }
        assert_eq!(grab.unlock(|_| Ok::<_, ()>(())), Ok(None));
        assert!(matches!(grab, Grab::Free));
        assert_eq!(grab.unlock::<()>(|_| panic!("already free")), Ok(None));
        grab = Grab::Held(7);
        assert_eq!(grab.unlock(|_| Ok::<_, ()>(())), Ok(Some(7)));
        assert!(matches!(grab, Grab::Free));
    }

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
                    let (x, y) = advance((w, h), (1280, 960), scale, at, delta).unwrap();
                    let (lx, ly) = logical(w, h, x, y).unwrap();
                    assert_eq!(lx, [0, 640, 1279][(dx + 1) as usize]);
                    assert_eq!(ly, [0, 480, 959][(dy + 1) as usize]);
                }
            }
        }
    }

    #[test]
    fn retina_motion_keeps_fractional_points_and_discards_overshoot() {
        let mov = |at, delta| advance((2560, 1920), (1280, 960), 2., at, delta).unwrap();
        let near = mov((0., 0.), (0.25, 0.75));
        assert_eq!(near, (0.5, 1.5));
        let pushed = mov(near, (9000., 9000.));
        assert_eq!(pushed, (2559., 1919.));
        assert_eq!(mov(pushed, (-10., -12.)), (2539., 1895.));
    }

    #[test]
    fn confinement_reaches_the_right_edge_of_a_wide_battlefield() {
        let logical_size = (1707, 960);
        let (x, y) = advance((1920, 1080), logical_size, 2., (0., 0.), (9000., 9000.)).unwrap();
        assert_eq!(
            crate::present::logical_for(1920, 1080, x, y, logical_size),
            Some((1706, 959))
        );
    }

    #[test]
    fn invalid_inputs_are_ignored() {
        let p = (10., 10.);
        assert_eq!(advance((0, 600), (1280, 960), 2., p, p), None);
        assert_eq!(
            advance((800, 600), (1280, 960), 2., p, (f64::NAN, 0.)),
            None
        );
        assert_eq!(advance((800, 600), (1280, 960), 0., p, p), None);
    }
}
