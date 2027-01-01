//! Map host input using exactly the same letterbox edges as rendering.

use crate::touch::{Phase, Point};

/// Return the centered content rectangle `(left, top, width, height)` in
/// physical pixels. The limiting axis is chosen before rounding either edge.
pub fn fit_for(width: u32, height: u32, canvas: (u32, u32)) -> Option<(u32, u32, u32, u32)> {
    if width == 0 || height == 0 || canvas.0 == 0 || canvas.1 == 0 {
        return None;
    }
    let cw = u64::from(canvas.0);
    let ch = u64::from(canvas.1);
    let by_width = u64::from(width) * ch;
    let by_height = u64::from(height) * cw;
    let (w, h) = if by_width <= by_height {
        (width, ((by_width + cw / 2) / cw) as u32)
    } else {
        (((by_height + ch / 2) / ch) as u32, height)
    };
    Some(((width - w) / 2, (height - h) / 2, w, h))
}

/// Map a point in backing pixels to the logical canvas. The right and
/// bottom edges are exclusive. Letterbox bars and non-finite points miss.
pub fn logical_for(width: u32, height: u32, x: f64, y: f64, canvas: (u32, u32)) -> Option<Point> {
    let (ox, oy, dw, dh) = fit_for(width, height, canvas)?;
    let [ox, oy, dw, dh] = [ox, oy, dw, dh].map(f64::from);
    if !(ox..ox + dw).contains(&x) || !(oy..oy + dh).contains(&y) {
        return None;
    }
    let lx = ((x - ox) / dw) * f64::from(canvas.0);
    let ly = ((y - oy) / dh) * f64::from(canvas.1);
    let ix = lx.floor() as i32;
    let iy = ly.floor() as i32;
    if ix < 0 || iy < 0 || ix >= canvas.0 as i32 || iy >= canvas.1 as i32 {
        None
    } else {
        Some((ix, iy))
    }
}

/// A host contact projected into the current logical canvas.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Contact {
    pub id: u64,
    pub phase: Phase,
    pub pos: Point,
}

impl Contact {
    /// Supply a stable finger ID, position and surface size in backing pixels,
    /// and the logical size used to draw the current frame. Forward cancellations
    /// to the gesture recognizer so a drag cannot leave a contact captured.
    ///
    /// ```
    /// use rera21_client::{surface::Contact, touch::{Phase, Touch, Zone}};
    ///
    /// let surface = (1920, 1080);
    /// let canvas = (1280, 960);
    /// let mut touch = Touch::default();
    /// let event = Contact::from_surface(7, Phase::Start, (960., 540.), surface, canvas);
    /// assert_eq!(event.pos, (640, 480));
    /// touch.handle(event.id, event.phase, event.pos, Zone::Field, 0, |_| {});
    /// let exit = Contact::from_surface(7, Phase::End, (100., 540.), surface, canvas);
    /// assert_eq!(exit.phase, Phase::Cancel);
    /// touch.handle(exit.id, exit.phase, exit.pos, Zone::Ignore, 25, |_| {});
    /// ```
    pub fn from_surface(
        id: u64,
        phase: Phase,
        position: (f64, f64),
        surface: (u32, u32),
        canvas: (u32, u32),
    ) -> Self {
        match logical_for(surface.0, surface.1, position.0, position.1, canvas) {
            Some(pos) => Self { id, phase, pos },
            None => Self::cancelled(id),
        }
    }

    /// A system cancellation with no usable coordinates.
    pub fn cancelled(id: u64) -> Self {
        Self {
            id,
            phase: Phase::Cancel,
            pos: (0, 0),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn active_canvas_controls_the_right_edge() {
        let surface = (1920, 1080);
        let point = (1919.99, 1079.99);
        let contact = |canvas| Contact::from_surface(u64::MAX, Phase::End, point, surface, canvas);
        assert_eq!(contact((1280, 960)), Contact::cancelled(u64::MAX));
        assert_eq!(
            contact(surface),
            Contact {
                id: u64::MAX,
                phase: Phase::End,
                pos: (1919, 1079)
            }
        );
    }

    #[test]
    fn invalid_contacts_cancel_without_changing_identity() {
        let size = (1280, 960);
        for (point, surface, canvas) in [
            ((f64::NAN, 0.), size, size),
            ((0., f64::INFINITY), size, size),
            ((0., 0.), (0, 960), size),
            ((0., 0.), size, (1280, 0)),
            ((1280., 0.), size, size),
            ((0., 960.), size, size),
        ] {
            for phase in [Phase::Start, Phase::Move, Phase::End, Phase::Cancel] {
                assert_eq!(
                    Contact::from_surface(5, phase, point, surface, canvas),
                    Contact::cancelled(5)
                );
            }
        }
    }
}
