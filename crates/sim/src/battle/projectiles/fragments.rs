//! Thrown parts occupy ordinary slots in the projectile and animation pass.
//! Keep the large flight state out of the much more numerous animation clocks.
use super::Battle;
use crate::combat::debris::{Effect, Flight, Material};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FragmentSample {
    pub position: [i32; 3],
    pub floor: i32,
    pub age: u32,
    pub angle: i32,
    pub delay: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FragmentEffect {
    pub target: u32,
    pub tick: u32,
    pub position: [i32; 3],
    pub animation_id: u64,
    pub name: [u8; 16],
    pub on_ground: bool,
}

#[derive(Clone, Copy)]
pub(super) struct Fragment {
    pub id: u64,
    target: u32,
    side: u8,
    age: u32,
    flight: Flight,
    floor: i32,
    material: Material,
}

impl Fragment {
    fn sample(self) -> FragmentSample {
        let (x, y, z) = self.flight.position();
        FragmentSample {
            position: [x, y, z],
            floor: self.floor,
            age: self.age,
            angle: self.flight.angle,
            delay: self.flight.delay,
        }
    }

    fn emit(&self, battle: &mut Battle, effect: Effect, on_ground: bool) {
        if effect.name[0] == 0 {
            return;
        }
        let animation_id = battle.queue_animation(effect.ticks);
        battle.projectiles.fragment_effects.push(FragmentEffect {
            target: self.target,
            tick: battle.tick,
            position: self.sample().position,
            animation_id,
            name: effect.name,
            on_ground,
        });
    }

    /// Returns true when this visit removes the object.
    pub(super) fn visit(&mut self, battle: &mut Battle) -> bool {
        let config = self.material;
        self.age = self.age.saturating_add(1);
        let expired = config.duration != 0 && self.age > config.duration;
        let previous = self.flight.position().2;
        if !expired {
            self.flight.step();
        }
        let (wx, wy, _) = self.flight.position();
        let (x, y) = ((wx + 128).div_euclid(256), (wy + 128).div_euclid(256));
        if !battle.in_bounds(x, y) {
            return true;
        }
        // A part thrown below a span can travel underneath it. Test the
        // live deck on each crossing, including after a bridge collapses.
        let mut deck = false;
        self.floor = if let Some(grid) = battle.terrain_grid() {
            let Some(cell) = grid.get(x, y) else {
                return true;
            };
            let (dx, dy) = (wx - x * 256, wy - y * 256);
            deck = cell.has_bridge() && previous >= cell.surface_z(true, dx, dy);
            cell.surface_z(deck, dx, dy)
        } else {
            0
        };
        let wet = !deck && battle.cell_is_water(x, y);
        if expired || self.flight.below(self.floor) {
            // Lossless rebounds without an expiry can cycle forever on a
            // flat surface. Resolve that material at its first contact.
            let lossless = config.elasticity >= crate::combat::debris::SCALE;
            let elasticity = if wet || (lossless && config.duration == 0) {
                0
            } else {
                config.elasticity
            };
            if !expired && self.flight.land(self.floor, elasticity) {
                return false;
            }
            if !expired && let Some(blast) = config.blast {
                let flight = super::Flight {
                    from_id: self.target,
                    firer_side: self.side,
                    from_x: x,
                    from_y: y,
                    aim_x: x,
                    aim_y: y,
                    contact_point: Some(self.sample().position),
                    collision: if deck {
                        super::ImpactCollision::OnBridge
                    } else {
                        super::ImpactCollision::Ground
                    },
                    targets: super::TARGETS_ALL,
                    damage: blast.damage,
                    verses: blast.verses,
                    spread_256: blast.spread_256,
                    edge_1000: blast.edge_1000,
                    infantry_death: blast.infantry_death,
                    affects_allies: blast.affects_allies,
                    wall: blast.wall,
                    wall_absolute: blast.wall_absolute,
                    wood: blast.wood,
                    ..super::Flight::default()
                };
                battle.resolve_blast(&flight, (x, y), false, false, None);
            }
            self.emit(
                battle,
                if wet { config.splash } else { config.expire },
                !expired && !deck && !wet,
            );
            return true;
        }
        if battle.tick.is_multiple_of(config.interval.max(1)) {
            self.emit(battle, config.trailer, false);
        }
        false
    }
}

impl Battle {
    pub fn fragment_sample(&self, id: u64) -> Option<FragmentSample> {
        let rows = &self.projectiles.fragments;
        let index = rows.binary_search_by_key(&id, |row| row.id).ok()?;
        Some(rows[index].sample())
    }

    pub fn fragment_effects(&self) -> &[FragmentEffect] {
        &self.projectiles.fragment_effects
    }

    pub(in crate::battle) fn admit_combat_loss(&mut self, ui: usize) {
        let Some(key) = self.abilities.rows.get(ui).map(|row| row.type_key) else {
            return;
        };
        let Some(profile) = self.loss_profiles.get(&key) else {
            return;
        };
        let mut loss = profile.roll(&mut || self.scenario_rng.next_u32());
        let explosion = loss
            .explosion
            .and_then(|i| profile.explosions_ticks.get(i))
            .copied();
        let target = self.units[ui].id;
        let (mut origin, _) = self.surface_position_at(ui);
        // Projectiles and ground effects share the same origin in leptons.
        // Even dimensions have their center between two cell centers.
        if self.units[ui].kind == crate::battle::KIND_BASE
            && let Some(fp) = self.footprint(target)
        {
            origin[0] += (fp.w - 1) * 128;
            origin[1] += (fp.h - 1) * 128;
        }
        loss.origin = origin;
        let [x, y, z] = origin;
        for &(index, motion) in &loss.pieces {
            let material = self.loss_profiles[&key]
                .materials
                .get(index)
                .copied()
                .unwrap_or_default();
            let id = self.queue_animation(u32::MAX);
            if loss.first_piece_id == 0 {
                loss.first_piece_id = id;
            }
            self.projectiles.fragments.push(Fragment {
                id,
                target,
                side: self.units[ui].side,
                age: 0,
                flight: Flight::new(motion, x, y, z),
                floor: z,
                material,
            });
        }
        if let Some(duration) = explosion {
            loss.explosion_id = self.queue_animation(duration);
        }
        self.losses.insert(target, loss);
    }
}

#[cfg(test)]
mod tests;
