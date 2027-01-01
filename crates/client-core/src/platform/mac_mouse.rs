//! macOS winit has Locked but no Confined. While the native pointer is
//! stationary, drive the game's own cursor with relative mouse movement.
use super::App;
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
            && crate::pointer::eligible(
                self.game.running(),
                self.cursor_hidden,
                self.pointer_logical.is_some(),
            )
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

#[cfg(test)]
mod tests {
    use super::*;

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
}
