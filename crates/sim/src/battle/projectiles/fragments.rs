//! Thrown parts occupy ordinary slots in the projectile and animation pass.
//! Keep the large flight state out of the much more numerous animation clocks.
use super::Battle;
use crate::battle::{CombatVisual, CombatVisualKind};
use crate::combat::debris::{Effect, Flight, Material};
use crate::combat::debris::{Loss, Profile, Source};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FragmentSample {
    pub stationary: bool,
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
            stationary: self.material.stationary,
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
        if config.stationary {
            return self.age > config.duration.max(1);
        }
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
        let Some((floor, deck)) = battle.fall_surface(wx, wy, previous) else {
            return true;
        };
        self.floor = floor;
        let wet = !deck && battle.cell_is_water(x, y);
        // A solid foundation catches tumbling parts within 150 leptons of
        // local terrain. Resolve the burst at the floor, independent of the
        // displayed roof, the camera, and any intervening ground vehicles.
        const CONTACT_HEIGHT: i32 = 150;
        let contact = self.flight.below(self.floor)
            || (!expired
                && !deck
                && self.flight.below(self.floor.saturating_add(CONTACT_HEIGHT))
                && battle.fragment_structure_at(x, y));
        if expired || contact {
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
            // Open water consumes a falling part as a splash. A bridge
            // above the same cell is still a solid surface for its warhead.
            if !expired
                && !wet
                && let Some(blast) = config.blast
            {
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
                battle.resolve_blast(&flight, (x, y), false, None);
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
    fn fragment_structure_at(&mut self, x: i32, y: i32) -> bool {
        let Some(cell) = self.cell_index(x, y) else {
            return false;
        };
        self.ensure_occupancy();
        let solid = |mark: u32| {
            let Some(i) = mark.checked_sub(1).map(|index| index as usize) else {
                return false;
            };
            let unit = &self.units[i];
            if unit.kind != crate::battle::KIND_BASE || unit.hp <= 0 {
                return false;
            }
            // A deployed one-cell vehicle remains a low obstacle.
            !(self.agents[i]
                .quarters
                .as_deref()
                .is_some_and(|q| q.undeploys_to_vehicle)
                && self.structure_size(unit.id).unwrap_or((1, 1)) == (1, 1))
        };
        solid(self.occ[cell]) || self.occ_covered.get(&cell).copied().is_some_and(solid)
    }

    pub(in crate::battle) fn fall_surface(
        &self,
        wx: i32,
        wy: i32,
        previous: i32,
    ) -> Option<(i32, bool)> {
        let (x, y) = ((wx + 128).div_euclid(256), (wy + 128).div_euclid(256));
        if !self.in_bounds(x, y) {
            return None;
        }
        let Some(grid) = self.terrain_grid() else {
            return Some((0, false));
        };
        let cell = grid.get(x, y)?;
        let (dx, dy) = (wx - x * 256, wy - y * 256);
        let deck = cell.has_bridge() && previous >= cell.surface_z(true, dx, dy);
        Some((cell.surface_z(deck, dx, dy), deck))
    }

    pub fn fragment_sample(&self, id: u64) -> Option<FragmentSample> {
        let rows = &self.projectiles.fragments;
        let index = rows.binary_search_by_key(&id, |row| row.id).ok()?;
        Some(rows[index].sample())
    }

    pub fn fragment_effects(&self) -> &[FragmentEffect] {
        &self.projectiles.fragment_effects
    }

    pub fn set_impact_debris(&mut self, profiles: alloc::collections::BTreeMap<u32, Profile>) {
        self.projectiles.debris_profiles = profiles;
    }

    pub fn drain_impact_debris(
        &mut self,
    ) -> impl Iterator<Item = (CombatVisual, Source, Loss)> + '_ {
        self.projectiles.debris_bursts.drain(..)
    }

    /// One independent burst per detonation. A target may take several hits
    /// and a lethal wreck in one step, so a unit-keyed loss would overwrite it.
    pub(super) fn admit_impact_debris(
        &mut self,
        shell: &super::Flight,
        point: Option<[i32; 3]>,
        x: i32,
        y: i32,
    ) {
        let Some(profile) = self.projectiles.debris_profiles.get(&shell.impact_id) else {
            return;
        };
        let mut burst = profile.roll_pieces(&mut || self.scenario_rng.next_u32());
        if burst.pieces.is_empty() {
            return;
        }
        let origin = point.unwrap_or_else(|| self.missile_target(self.index_of(shell.to_id), x, y));
        burst.origin = origin;
        let event = CombatVisual {
            tick: self.tick,
            target: shell.to_id,
            x,
            y,
            deck: 0,
            side: shell.firer_side,
            footprint: (1, 1),
            kind: CombatVisualKind::ImpactDebris,
        };
        for &(index, motion) in &burst.pieces {
            let material = self.projectiles.debris_profiles[&shell.impact_id]
                .materials
                .get(index)
                .copied()
                .unwrap_or_default();
            let id = self.launch_fragment(event.target, event.side, origin, motion, material);
            if burst.first_piece_id == 0 {
                burst.first_piece_id = id;
            }
        }
        self.projectiles
            .debris_bursts
            .push((event, Source::Weapon(shell.impact_id), burst));
    }

    pub fn strike_site(&mut self, x: i32, y: i32) -> crate::combat::debris::StrikeSite {
        use crate::map::terrain::LandKind;
        self.ensure_occupancy();
        let unit = self
            .cell_index(x, y)
            .and_then(|cell| self.deck_mark(cell, self.high_deck_at(cell)).checked_sub(1))
            .and_then(|index| self.units.get(index as usize))
            .filter(|unit| unit.hp > 0);
        let cell = self.terrain_grid().and_then(|grid| grid.get(x, y));
        crate::combat::debris::StrikeSite {
            occupant: unit.map(|u| u.id),
            height: cell.map_or(0, |c| c.z),
            deck: cell.map_or(0, |c| c.bridge_elev),
            infantry: unit.is_some_and(|u| u.kind == crate::battle::KIND_INFANTRY),
            loose_material: cell.is_some_and(|c| {
                matches!(
                    c.bridge_land.unwrap_or(c.land),
                    LandKind::Road | LandKind::Rock | LandKind::Wall | LandKind::Weeds
                )
            }),
        }
    }

    pub fn finish_lightning(
        &mut self,
        side: u8,
        x: i32,
        y: i32,
        before: crate::combat::debris::StrikeSite,
        metallic: &Profile,
    ) {
        if before.infantry || metallic.pieces.is_empty() {
            return;
        }
        let after = self.strike_site(x, y);
        let changed = before.height != after.height || before.occupant != after.occupant;
        if !changed && (before.occupant.is_some() || !before.loose_material) {
            return;
        }
        let count = self.scenario_rng.range(2..=4);
        let mut burst = metallic.roll_surface(count, &mut || self.scenario_rng.next_u32());
        // A strike may already have taken the roadway away. Launch its
        // fragments at the original height and let each find a live surface.
        let mut origin = self.missile_target(None, x, y);
        origin[2] += i32::from(before.deck) * super::super::LEVEL_HEIGHT as i32;
        burst.origin = origin;
        let event = CombatVisual {
            tick: self.tick,
            target: 0,
            x,
            y,
            deck: before.deck,
            side,
            footprint: (1, 1),
            kind: CombatVisualKind::ImpactDebris,
        };
        for &(index, motion) in &burst.pieces {
            let material = metallic.materials.get(index).copied().unwrap_or_default();
            let id = self.launch_fragment(0, side, origin, motion, material);
            if burst.first_piece_id == 0 {
                burst.first_piece_id = id;
            }
        }
        self.projectiles
            .debris_bursts
            .push((event, Source::Metallic, burst));
    }

    fn launch_fragment(
        &mut self,
        target: u32,
        side: u8,
        [x, y, z]: [i32; 3],
        motion: crate::combat::debris::Motion,
        material: Material,
    ) -> u64 {
        let id = self.queue_animation(u32::MAX);
        self.projectiles.fragments.push(Fragment {
            id,
            target,
            side,
            age: 0,
            flight: Flight::new(motion, x, y, z),
            floor: z,
            material,
        });
        id
    }

    /// A ground vehicle throws its pieces before its payload detonates.
    /// Aircraft and sinking ships have separate wreck and landing paths.
    pub(super) fn launch_vehicle_pieces(&mut self, ui: usize) -> Option<Loss> {
        let unit = self.units[ui];
        let agent = &self.agents[ui];
        if unit.kind != crate::battle::KIND_TANK
            || agent.mobility == crate::battle::MOBILITY_FLY
            || agent.naval.sinks_on_water
        {
            return None;
        }
        let key = self.abilities.rows.get(ui)?.type_key;
        let profile = self
            .loss_profiles
            .get(&key)
            .filter(|p| p.max != 0 || p.min != 0)?;
        let mut loss = profile.roll_pieces(&mut || self.scenario_rng.next_u32());
        loss.origin = self.surface_position_at(ui).0;
        self.launch_loss_pieces(key, unit, &mut loss);
        Some(loss)
    }

    pub(in crate::battle) fn admit_combat_loss(&mut self, ui: usize) {
        self.admit_loss_with_pieces(ui, None);
    }

    pub(in crate::battle) fn admit_loss_with_pieces(&mut self, ui: usize, pieces: Option<Loss>) {
        let Some(row) = self.abilities.rows.get(ui) else {
            return;
        };
        self.complete_loss(
            row.type_key,
            self.units[ui],
            self.surface_position_at(ui).0,
            pieces,
        );
    }

    pub(in crate::battle) fn admit_loss_at(
        &mut self,
        key: u16,
        unit: crate::battle::Unit,
        origin: [i32; 3],
    ) {
        self.complete_loss(key, unit, origin, None);
    }

    fn complete_loss(
        &mut self,
        key: u16,
        unit: crate::battle::Unit,
        mut origin: [i32; 3],
        pieces: Option<Loss>,
    ) {
        let Some(profile) = self.loss_profiles.get(&key) else {
            return;
        };
        let target = unit.id;
        let structure = unit.kind == crate::battle::KIND_BASE;
        let mut next = || self.scenario_rng.next_u32();
        let launched = pieces.is_some();
        let mut loss = pieces.unwrap_or_else(|| profile.roll_pieces(&mut next));
        if !structure {
            loss.explosion = crate::combat::debris::pick_explosion(
                profile.explosions,
                profile.force_last,
                &mut next,
            );
        }
        let explosion = loss
            .explosion
            .and_then(|i| profile.explosions_ticks.get(i))
            .copied();
        if structure {
            let variants = profile.explosions;
            let (w, h) = self.footprint(target).map_or((1, 1), |fp| (fp.w, fp.h));
            if w >= 2 && h >= 2 {
                // The location cell anchors the mark. Both dimensions still
                // advance the shared stream before the burn/crater choice.
                self.scenario_rng.range(0..=(w as u32 - 2));
                self.scenario_rng.range(0..=(h as u32 - 2));
                let burn = self.scenario_rng.range(0..=99) < 50;
                // The foundation claims its cells and selects the variant
                // before any of the per-cell blast positions are rolled.
                if !self.unit_on_bridge(target) {
                    self.field_resolve_mark(unit.x, unit.y, burn, true, true);
                }
            }
            if variants > 0 {
                // Resolve all draws in foundation order before any art lookup.
                // The open refinery berth has no foundation, even under a bib.
                let berth = self.has_refinery_dock(target);
                loss.bursts.reserve((w * h) as usize);
                for y in 0..h {
                    for x in 0..w {
                        if berth && x == w - 1 && y == h / 2 {
                            continue;
                        }
                        let byte = self.scenario_rng.next_u32() as u8;
                        let center = [origin[0] + x * 256, origin[1] + y * 256, origin[2]];
                        let position = self.radial_point(center, 64, byte);
                        let delay = self.scenario_rng.range(0..=3);
                        let index = self.scenario_rng.next_u32() as usize % variants;
                        loss.bursts.push(crate::combat::debris::BuildingBurst {
                            position,
                            index,
                            delay,
                            animation_id: 0,
                        });
                    }
                }
            }
            // Debris is thrown from the common center, between cell centers
            // on even-sized foundations.
            origin[0] += (w - 1) * 128;
            origin[1] += (h - 1) * 128;
        }
        if !launched {
            loss.origin = origin;
            self.launch_loss_pieces(key, unit, &mut loss);
        }
        if let Some(duration) = explosion {
            loss.explosion_id = self.queue_animation(duration);
        }
        for burst in &mut loss.bursts {
            if let Some(&duration) = self.loss_profiles[&key].explosions_ticks.get(burst.index) {
                burst.animation_id = self.queue_animation(duration.saturating_add(burst.delay));
            }
        }
        if let Some(first) = loss.bursts.first() {
            loss.explosion = Some(first.index);
            loss.explosion_id = first.animation_id;
        }
        self.losses.insert(target, loss);
    }

    fn launch_loss_pieces(&mut self, key: u16, unit: crate::battle::Unit, loss: &mut Loss) {
        for &(index, motion) in &loss.pieces {
            let material = self.loss_profiles[&key]
                .materials
                .get(index)
                .copied()
                .unwrap_or_default();
            let id = self.launch_fragment(unit.id, unit.side, loss.origin, motion, material);
            if loss.first_piece_id == 0 {
                loss.first_piece_id = id;
            }
        }
    }
}

#[cfg(test)]
mod tests;
