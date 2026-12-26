//! Infantry displacement shared by spontaneous movement and sabotage.
use super::Battle;

/// Convert the engine's counterclockwise body angle into a clockwise compass step.
pub(super) fn scatter_octant(yaw: u16) -> usize {
    let circle = super::turret::YAW_CIRCLE;
    let step = circle / 8;
    usize::from((circle - yaw % circle + step / 2) / step) % 8
}

pub(super) fn scatter_delta(start: usize, offset: usize) -> (i32, i32) {
    const STEPS: [(i32, i32); 8] = [
        (0, -1),
        (1, -1),
        (1, 0),
        (1, 1),
        (0, 1),
        (-1, 1),
        (-1, 0),
        (-1, -1),
    ];
    STEPS[(start + offset) % STEPS.len()]
}

impl Battle {
    pub(super) fn open_scatter_step(&self, ui: usize, x: i32, y: i32) -> bool {
        let u = self.units[ui];
        let Some(from) = self.cell_index(u.x, u.y) else {
            return false;
        };
        let Some(to) = self.cell_index(x, y) else {
            return false;
        };
        let mode = self.agents[ui].mobility;
        self.cell_playable(x, y)
            && self.terrain_passable(x, y, mode)
            && self.layer_mark(to, mode) == 0
            && self.ground_edge_ok(from, to, mode, u.id)
            && self.rad_level_at(x, y) <= self.rad_level_at(u.x, u.y)
    }

    pub(super) fn scatter_neighbor(
        &self,
        ui: usize,
        building: Option<usize>,
        start: usize,
    ) -> Option<(i32, i32)> {
        self.scatter_neighbor_outside(ui, start, |x, y| {
            building.is_some_and(|ti| self.cell_on_shelter(ti, x, y))
        })
    }

    fn scatter_neighbor_outside(
        &self,
        ui: usize,
        start: usize,
        excluded: impl Fn(i32, i32) -> bool,
    ) -> Option<(i32, i32)> {
        let u = self.units[ui];
        for offset in 0..8 {
            let (dx, dy) = scatter_delta(start, offset);
            let (x, y) = (u.x + dx, u.y + dy);
            if excluded(x, y) {
                continue;
            }
            if self.open_scatter_step(ui, x, y) {
                return Some((x, y));
            }
        }
        None
    }

    pub(super) fn scatter_jitter(&mut self, heading: usize) -> usize {
        (heading + 8 + self.scenario_rng.range(0..=4) as usize - 2) % 8
    }

    /// Sample the alternative direction even when the ring search succeeds.
    /// The nearby order preserves the current mission. Only the fallback
    /// needs to schedule an ordinary movement mission.
    pub(super) fn undirected_scatter(
        &mut self,
        ui: usize,
        building: Option<usize>,
    ) -> Option<Scatter> {
        let draw = self.scenario_rng.range(0..=4) as u8;
        self.scatter_with_roll(ui, draw, |world, x, y| {
            building.is_some_and(|ti| world.cell_on_shelter(ti, x, y))
        })
    }

    pub(super) fn scatter_with_roll(
        &mut self,
        ui: usize,
        draw: u8,
        excluded: impl Fn(&Self, i32, i32) -> bool,
    ) -> Option<Scatter> {
        self.ensure_occupancy();
        let yaw = match self.walk_spot_offset(ui) {
            (0, 0) => self.body_yaw32(self.units[ui].id).unwrap_or_default(),
            (ox, oy) => super::turret::yaw32_from_delta(ox, oy),
        };
        let start = (scatter_octant(yaw) + 6 + usize::from(draw)) % 8;
        let frame = self.tick.saturating_sub(1);
        let nearby = self.nearby_ground_destination(ui, frame, |x, y| {
            !excluded(self, x, y)
                && self
                    .cell_index(x, y)
                    .is_some_and(|cell| self.layer_mark(cell, self.agents[ui].mobility) == 0)
        });
        if let Some((x, y)) = nearby {
            Some(Scatter::Nearby(x, y))
        } else {
            self.scatter_neighbor_outside(ui, start, |x, y| excluded(self, x, y))
                .map(|(x, y)| Scatter::Move(x, y))
        }
    }
}

pub(super) enum Scatter {
    Nearby(i32, i32),
    Move(i32, i32),
}
