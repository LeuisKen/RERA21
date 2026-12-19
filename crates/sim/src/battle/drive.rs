//! Subcell progress for fixed-speed ground vehicles. The two legs of a
//! planned bend share a track. Replacing the order cannot reshape it.
use super::{Battle, Order, turret::yaw32_from_delta};

type Step = (i8, i8);

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Track {
    // Budget before the first sample of this leg. A negative value is debt.
    start: i16,
    speed: u16,
    bend: Option<Bend>,
}

#[derive(Clone, Copy, Debug)]
struct Bend {
    entry: Step,
    exit: Step,
    second: bool,
}

#[derive(Clone, Copy)]
struct Profile {
    samples: i32,
    handoff: i32,
    adjustment: i32,
    start: i32,
    end: i32,
    arc: i32,
}

fn diagonal((dx, dy): Step) -> bool {
    dx != 0 && dy != 0
}

impl Bend {
    fn profile(self) -> Profile {
        // Paid samples up to the occupancy handoff and through the exit,
        // terminal budget adjustment, and bounds of the steering interval.
        let (samples, handoff, adjustment, start, end, arc) =
            match (diagonal(self.entry), diagonal(self.exit)) {
                (false, false) => (39, 20, 0, 5, 29, 64),
                (false, true) => (55, 23, -3, 13, 37, 32),
                (true, true) => (62, 32, -3, 20, 41, 64),
                (true, false) => (57, 28, 0, 22, 34, 32),
            };
        Profile {
            samples,
            handoff,
            adjustment,
            start,
            end,
            arc,
        }
    }

    fn yaw(self, budget: i32) -> u16 {
        let p = self.profile();
        let i = (budget - 1).max(0) / 7 - 1;
        // Steering changes on a paid sample. The axial right-angle turn
        // eases in and out, while mixed and diagonal turns have constant ROT.
        let angle = if p.samples == 39 {
            let points = [
                (5, 0),
                (11, 5),
                (14, 16),
                (18, 32),
                (22, 47),
                (26, 60),
                (29, 64),
            ];
            points
                .windows(2)
                .find_map(|pair| {
                    let [(a, u), (b, v)] = [pair[0], pair[1]];
                    (i <= b).then(|| u + ((v - u) * (i - a).max(0) + (b - a) / 2) / (b - a))
                })
                .unwrap_or(64)
        } else {
            let len = p.end - p.start;
            ((i - p.start).clamp(0, len) * p.arc + len / 2) / len
        };
        let (dx, dy) = self.entry;
        let sense = (dx * self.exit.1 - dy * self.exit.0).signum();
        let initial = yaw32_from_delta(i32::from(dx), i32::from(dy));
        (i32::from(initial) - i32::from(sense) * angle * 45).rem_euclid(11520) as u16
    }

    fn offset(self, budget: i32) -> (i16, i16) {
        // Integrate the incoming and outgoing tangents over the steering
        // interval. Both legs sample the same curve across the cell handoff.
        let p = self.profile();
        let (a, b, end) = ((p.start + 1) * 7, (p.end + 1) * 7, p.samples * 7);
        let t = budget.clamp(0, end);
        let ramp = (t - a).clamp(0, b - a);
        let out = ramp * ramp + 2 * (b - a) * (t - b).max(0);
        let incoming = 2 * t * (b - a) - out;
        let normalize = |area, width| (area * 256 + width / 2) / width;
        let u = normalize(incoming, (b - a) * (a + b)) - 256;
        let v = normalize(out, (b - a) * (2 * end - a - b)) - if self.second { 256 } else { 0 };
        let axis = |i, j| (i32::from(i) * u + i32::from(j) * v) as i16;
        (
            axis(self.entry.0, self.exit.0),
            axis(self.entry.1, self.exit.1),
        )
    }
}

impl Track {
    pub(super) fn start_leg(&mut self, carry: i16, pace: u16, diagonal: bool) -> (u16, i16) {
        self.start = carry;
        self.speed = pace;
        let Some(bend) = self.bend else {
            return super::motion::drive_track_stride(carry, pace, diagonal);
        };
        let p = bend.profile();
        let (points, adjustment) = if bend.second {
            self.start += (p.handoff * 7) as i16;
            (p.samples - p.handoff, p.adjustment)
        } else {
            (p.handoff, 0)
        };
        super::motion::track_budget(carry, pace, points * 7, adjustment)
    }

    fn budget(self, elapsed: u16) -> i32 {
        i32::from(self.start) + i32::from(elapsed) * i32::from(self.speed)
    }

    fn offset(self, step: Step, elapsed: u16) -> (i16, i16) {
        let amount = self.budget(elapsed).max(0);
        if let Some(bend) = self.bend {
            return bend.offset(amount);
        }
        let spacing = if diagonal(step) { 8 } else { 11 };
        let paid = (amount / 7 * spacing).min(256);
        // The final axial interval is only three subunits long.
        let distance = paid + (amount % 7) * spacing.min(256 - paid) / 7;
        let behind = (distance - 256) as i16;
        (i16::from(step.0) * behind, i16::from(step.1) * behind)
    }

    pub(super) fn exiting(self) -> bool {
        self.bend.is_some_and(|b| b.second)
    }

    pub(super) fn bending(self) -> bool {
        self.bend.is_some()
    }
}

impl Battle {
    pub(super) fn admit_drive_bend(&mut self, ui: usize, at: (i32, i32)) {
        if !self.fixed_ground_drive(ui) || !matches!(self.agents[ui].order, Order::Move { .. }) {
            return;
        }
        let Some(next) = self.following_ground_step() else {
            return;
        };
        let u = &self.units[ui];
        let entry = ((at.0 - u.x) as i8, (at.1 - u.y) as i8);
        let exit = ((next.0 - at.0) as i8, (next.1 - at.1) as i8);
        if self.agents[ui].body.is_some_and(|body| {
            body.yaw32 == yaw32_from_delta(i32::from(entry.0), i32::from(entry.1))
        }) {
            self.agents[ui].motion.track.bend = Some(Bend {
                entry,
                exit,
                second: false,
            });
        }
    }

    /// Advance the curve while a cell is already committed. A new obstruction
    /// can invalidate its exit. In that case resume ordinary route selection.
    pub(super) fn advance_drive_path(&mut self, ui: usize) -> Option<(i32, i32)> {
        let agent = &self.agents[ui];
        let track = agent.motion.track;
        let mut bend = track.bend?;
        let elapsed = agent.motion.stride.saturating_sub(agent.move_cooldown);
        let finished = agent.move_cooldown == 0;
        let yaw = bend.yaw(track.budget(elapsed));
        self.set_rolling_heading(ui, yaw);
        if !finished {
            return None;
        }
        self.agents[ui].motion.track.bend = None;
        if bend.second {
            self.set_rolling_heading(
                ui,
                yaw32_from_delta(i32::from(bend.exit.0), i32::from(bend.exit.1)),
            );
            return None;
        }
        let u = &self.units[ui];
        let next = (u.x + i32::from(bend.exit.0), u.y + i32::from(bend.exit.1));
        if !self.ground_drive_edge_open(ui, next) {
            self.agents[ui].motion.carry = 0;
            self.agents[ui].motion.pace = 0;
            return None;
        }
        bend.second = true;
        self.agents[ui].motion.track.bend = Some(bend);
        Some(next)
    }

    /// Subcell offsets relative to the reserved cell, now and one tick ahead.
    /// Only a real ground-drive stride supplies samples.
    pub fn drive_offsets_256(&self, id: u32) -> Option<[(i16, i16); 2]> {
        let i = self.index_of(id)?;
        let u = self.units[i];
        let a = &self.agents[i];
        let m = &a.motion;
        if !m.track_clock
            || m.track.speed == 0
            || a.move_cooldown == 0
            || !self.fixed_ground_drive(i)
        {
            return None;
        }
        let (dx, dy) = (u.x - i32::from(m.from_x), u.y - i32::from(m.from_y));
        if dx.abs().max(dy.abs()) != 1 {
            return None;
        }
        let step = (dx as i8, dy as i8);
        let age = m.stride.saturating_sub(a.move_cooldown);
        Some([
            m.track.offset(step, age),
            m.track.offset(step, age.saturating_add(1)),
        ])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn straight_progress_includes_carry_and_short_terminal_interval() {
        let mut track = Track::default();
        assert_eq!(track.start_leg(0, 17, false), (10, 7));
        assert_eq!(track.offset((0, -1), 0), (0, 256));
        assert_eq!(track.offset((0, -1), 1), (0, 230));
        assert_eq!(track.start_leg(7, 17, false), (10, 14));
        assert_eq!(track.offset((0, -1), 0), (0, 245));
        assert_eq!(track.start_leg(14, 17, false), (10, 21));
        assert_eq!(track.offset((0, -1), 9), (0, 1));
    }

    #[test]
    fn bends_share_budget_and_position_at_the_handoff() {
        for (entry, exit, split, duration) in [
            ((1, 0), (1, 1), 10, 23),
            ((1, 0), (0, 1), 9, 17),
            ((1, 1), (-1, 1), 14, 26),
            ((1, 1), (1, 0), 12, 24),
        ] {
            let mut bend = Bend {
                entry,
                exit,
                second: false,
            };
            let mut track = Track {
                bend: Some(bend),
                ..Default::default()
            };
            let (first, carry) = track.start_leg(0, 17, diagonal(entry));
            assert_eq!(first, split);
            let (x, y) = track.offset(entry, first);
            bend.second = true;
            track.bend = Some(bend);
            let (last, _) = track.start_leg(carry, 17, diagonal(exit));
            assert_eq!(first + last, duration);
            assert_eq!(
                track.offset(exit, 0),
                (x - 256 * i16::from(exit.0), y - 256 * i16::from(exit.1))
            );
            assert_eq!(track.offset(exit, last), (0, 0));
        }
    }
}
