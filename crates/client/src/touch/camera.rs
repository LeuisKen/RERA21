//! The two contacts describe a translation and a change in scale. Keep
//! both independent so an anchored pinch can move the camera as it zooms.
use super::{Action, Phase, Point, SLOP, Single, Zone};

const PAIR_TAP_MS: u64 = 280;
const MIN_SPAN: f64 = 20.;
// Use a change in separation, not a ratio that amplifies close contacts.
const CARD_STEP: f64 = 3. * SLOP as f64;

struct Finger {
    id: u64,
    start: Point,
    pos: Point,
    up: bool,
}

impl Finger {
    fn new(id: u64, pos: Point) -> Self {
        Self {
            id,
            start: pos,
            pos,
            up: false,
        }
    }
}

pub(super) struct Pair {
    fingers: [Finger; 2],
    since: u64,
    anchor: Point,
    span: f64,
    production: bool,
    moved: bool,
    pub(super) can_tap: bool,
    dirty: bool,
}

fn measure(a: Point, b: Point) -> (Point, f64) {
    let center = (a.0.midpoint(b.0), a.1.midpoint(b.1));
    let span = f64::from(a.0.abs_diff(b.0)).hypot(f64::from(a.1.abs_diff(b.1)));
    (center, span)
}

impl Pair {
    pub(super) fn new(first: &Single, id: u64, pos: Point, can_tap: bool) -> Self {
        let (anchor, span) = measure(first.pos, pos);
        Self {
            fingers: [Finger::new(first.id, first.pos), Finger::new(id, pos)],
            since: first.since,
            anchor,
            span,
            production: first.zone == Zone::Production,
            moved: false,
            can_tap,
            dirty: false,
        }
    }

    pub(super) fn production(&self) -> bool {
        self.production
    }

    pub(super) fn owns(&self, id: u64) -> bool {
        self.fingers.iter().any(|f| !f.up && f.id == id)
    }

    /// Discard motion not yet applied. As after a release, the other contact
    /// stays owned until it ends, and true means that neither remains.
    pub(super) fn cancel(&mut self, id: u64) -> bool {
        let Some(idx) = self.fingers.iter().position(|f| !f.up && f.id == id) else {
            return false;
        };
        self.fingers[idx].up = true;
        self.can_tap = false;
        self.dirty = false;
        self.fingers[1 - idx].up
    }

    /// After one release, retain the other contact until its own lift.
    /// It can neither start a new selection nor activate a covered button.
    pub(super) fn handle(
        &mut self,
        id: u64,
        phase: Phase,
        pos: Point,
        zone: Zone,
        now: u64,
        emit: &mut impl FnMut(Action),
    ) -> bool {
        let Some(idx) = self.fingers.iter().position(|f| !f.up && f.id == id) else {
            return false;
        };
        let finishing = self.fingers[1 - idx].up;
        let finger = &mut self.fingers[idx];
        let (x, y) = finger.start;
        if !zone.world() || x.abs_diff(pos.0).max(y.abs_diff(pos.1)) > SLOP {
            self.can_tap = false;
        }
        if !finishing && finger.pos != pos {
            finger.pos = pos;
            self.dirty = true;
        }
        if phase != Phase::End {
            return false;
        }
        self.flush(emit);
        self.fingers[idx].up = true;
        if finishing && self.can_tap && now.saturating_sub(self.since) <= PAIR_TAP_MS {
            emit(Action::Right(self.fingers[0].start));
        }
        finishing
    }

    pub(super) fn flush(&mut self, emit: &mut impl FnMut(Action)) {
        if !std::mem::take(&mut self.dirty) {
            return;
        }
        let (center, span) = measure(self.fingers[0].pos, self.fingers[1].pos);
        if self.production {
            // Keep both fingers captured after a step, even outside the grid.
            // A relayout under either finger must not issue a second action.
            if !self.moved && (span - self.span).abs() >= CARD_STEP {
                self.moved = true;
                emit(Action::ResizeCards {
                    enlarge: span > self.span,
                });
            }
            return;
        }
        // A pinch can start with nearly coincident contacts, or cross
        // through them. Bound the ratio without waiting for both spans.
        let can_zoom = self.span.max(span) >= MIN_SPAN;
        if !self.moved {
            let x = self.anchor.0.abs_diff(center.0);
            let y = self.anchor.1.abs_diff(center.1);
            if x.max(y) <= SLOP && (!can_zoom || (span - self.span).abs() <= f64::from(SLOP)) {
                return;
            }
            self.moved = true;
            self.can_tap = false;
        }
        if center != self.anchor {
            emit(Action::Pan(self.anchor, center));
            self.anchor = center;
        }
        if can_zoom {
            let ratio = span.max(MIN_SPAN) / self.span.max(MIN_SPAN);
            if (ratio - 1.).abs() < 0.005 {
                return;
            }
            emit(Action::Zoom(center, ratio));
        }
        self.span = span;
    }
}
