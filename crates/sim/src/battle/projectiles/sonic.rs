//! An expanding wave revisits the cells swept by its front. The presenting
//! client uses the same progress counter; a wave never creates a direct hit.
use super::{Battle, Flight, MOBILITY_LAND};

const FRONT_STEPS: i32 = 20;
const TAIL_STEPS: i32 = 2;

#[derive(Clone, Copy)]
pub(super) struct Wave {
    pub(super) round: Flight,
    pub(super) age: u8,
    // A rescued target ends sustained fire. Keep the actual age so the
    // front and the displayed wave never jump forward on first contact.
    pub(super) released_at: Option<u8>,
}

fn surface_cell([x, y, _]: [i32; 3]) -> (i32, i32) {
    ((x + 128).div_euclid(256), (y + 128).div_euclid(256))
}

impl Battle {
    pub fn sonic_waves(&self) -> impl Iterator<Item = (u32, u32, u8)> + '_ {
        self.projectiles
            .waves
            .iter()
            .map(|w| (w.round.from_id, w.round.to_id, w.age))
    }

    pub fn sonic_rescue(&self, id: u32, target: u32) -> bool {
        if !self.parasite_attached(target) {
            return false;
        }
        let (Some(i), Some(t)) = (self.index_of(id), self.index_of(target)) else {
            return false;
        };
        self.allied(self.units[i].side, self.units[t].side)
            && self.select_engage_weapon(i, t).is_some_and(|(slot, _)| {
                self.agents[i].ballistics[usize::from(slot)].sonic_damage > 0
            })
    }

    pub(super) fn advance_sonic(&mut self) {
        if self.projectiles.waves.is_empty() {
            return;
        }
        self.ensure_occupancy();
        let mut keep = 0;
        for i in 0..self.projectiles.waves.len() {
            let mut wave = self.projectiles.waves[i];
            let round = &mut wave.round;
            let (Some(ai), Some(ti)) = (self.index_of(round.from_id), self.index_of(round.to_id))
            else {
                continue;
            };
            if self.units[ai].hp <= 0 || self.units[ti].hp <= 0 {
                continue;
            }
            let a = self.surface_position_at(ai).0;
            let t = self.surface_position_at(ti).0;
            if (i64::from(a[0]) - i64::from(t[0])).pow(2)
                + (i64::from(a[1]) - i64::from(t[1])).pow(2)
                > 2172_i64.pow(2)
            {
                continue;
            }
            wave.age += 1;
            let front = i32::from(wave.age).min(FRONT_STEPS);
            let mut previous = surface_cell(a);
            for j in 1..=front {
                let point =
                    |axis: usize| a[axis] + ((t[axis] - a[axis]) * j).div_euclid(FRONT_STEPS);
                let cell = surface_cell([point(0), point(1), 0]);
                if cell == previous {
                    continue;
                }
                previous = cell;
                // A hull reserves its next cell before it physically crosses
                // the boundary. Probe the neighbouring reservations in stable
                // lattice order without mutating pathfinding occupancy.
                for dy in -1..=1 {
                    for dx in -1..=1 {
                        let Some(index) = self.cell_index(cell.0 + dx, cell.1 + dy) else {
                            continue;
                        };
                        let Some(victim) = self.layer_mark(index, MOBILITY_LAND).checked_sub(1)
                        else {
                            continue;
                        };
                        let vi = victim as usize;
                        if vi == ai || vi >= self.units.len() || self.units[vi].hp <= 0 {
                            continue;
                        }
                        // A structure can own many marks. Its foundation
                        // reacts only at the swept cell, not every neighbour.
                        if self.units[vi].kind == super::super::KIND_BASE {
                            if dx == 0 && dy == 0 {
                                round.contact_point = None;
                                self.resolve_blast(round, cell, false, false, None);
                            }
                            continue;
                        }
                        let contact = self.surface_position_at(vi).0;
                        if surface_cell(contact) != cell {
                            continue;
                        }
                        if self.status_sonic_hit(ai, vi) && round.to_id == self.units[vi].id {
                            // An explicit rescue ends at the third contact with
                            // the hull. The released swimmer is not the target.
                            wave.released_at.get_or_insert(wave.age);
                        }
                        round.contact_point = Some(contact);
                        self.resolve_blast(round, cell, false, false, None);
                    }
                }
            }
            let end = wave.released_at.map_or(FRONT_STEPS, i32::from);
            if i32::from(wave.age) < end + TAIL_STEPS {
                self.projectiles.waves[keep] = wave;
                keep += 1;
            }
        }
        self.projectiles.waves.truncate(keep);
    }
}
