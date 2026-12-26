//! Spatial candidate search for auto-aggro and retaliation. Bound vehicles
//! measure weapon reach from their physical positions after the grid query.
//! Builds one reusable [`SpatialIndex`] before the auto-target phase; falls back
//! to a full scan on overflow, out-of-bounds, or dirty index data.
//!
//! Both scan and spatial paths gate candidates with
//! [`Battle::auto_target_visible`] (cloak / disguise) so auto-acquire matches
//! combat visibility from [`super::detection`]. Limbo / OpenTopped passive
//! acquire uses [`Battle::nearest_hostile_from_cell`] with the same cloak gate.

mod approach;
mod area;
mod candidates;
mod passive;
mod reach;
pub use candidates::SearchTraits;
pub(super) use passive::{GroundGuard, PassiveScan};

use alloc::vec::Vec;

use crate::spatial::{Point, SpatialIndex};

use super::{Battle, Unit, chebyshev, kind_stats};

/// Stable traversal across index buckets: air first, then expanding ground
/// rings. Each row pair is interleaved north/south, then west/east columns.
#[derive(Clone, Copy, Eq, PartialEq, Ord, PartialOrd)]
struct CellKey {
    ground: bool,
    ring: i32,
    column: bool,
    offset: i32,
    far_edge: bool,
}

#[derive(Clone, Copy)]
struct Contact {
    cell: CellKey,
    below_deck: bool,
    entered: u32,
    index: usize,
}

enum ContactSource<'a> {
    Spatial,
    Roster,
    /// The team interpreter runs outside the shared spatial-index pass.
    Patrol(&'a mut Vec<u32>),
}

/// Reusable spatial targeting buffers owned by [`Battle`].
pub(super) struct TargetingState {
    grid: SpatialIndex,
    points: Vec<Point>,
    contacts: Vec<Contact>,
    /// True only after a successful rebuild in the current auto-target phase.
    ready: bool,
    /// Maximum reservation change since the current point table was built.
    walk_margin: u16,
    /// Largest offset from a building's indexed anchor to its far side.
    structure_span: u16,
}

impl TargetingState {
    pub(super) fn try_new(width: i32, height: i32) -> Option<Self> {
        let w = u16::try_from(width).ok()?;
        let h = u16::try_from(height).ok()?;
        let grid = SpatialIndex::new(w, h).ok()?;
        Some(Self {
            grid,
            points: Vec::new(),
            contacts: Vec::new(),
            ready: false,
            walk_margin: 0,
            structure_span: 0,
        })
    }

    pub(super) fn invalidate(&mut self) {
        self.ready = false;
    }
}

impl Battle {
    /// Rebuild living-unit points once before enemy aggro / player retaliation.
    /// Cloak / disguise gates use [`Battle::auto_target_visible`] from `detection`.
    pub(super) fn prepare_targeting_index(&mut self) {
        let Some(state) = self.targeting.as_mut() else {
            return;
        };
        state.ready = false;
        state.walk_margin = 0;
        state.points.clear();
        state.structure_span = self
            .structures
            .iter()
            .map(|f| f.w.max(f.h).clamp(0, i32::from(u16::MAX)) as u16)
            .max()
            .unwrap_or(0);
        let width = self.width;
        let height = self.height;
        for (i, u) in self.units.iter().enumerate() {
            if u.hp <= 0 || u.in_parasite_limbo() {
                continue;
            }
            if u.x < 0 || u.y < 0 || u.x >= width || u.y >= height {
                // Real positions outside the grid can still be in range.
                return;
            }
            state.points.push(Point {
                id: i as u32,
                x: u.x as u16,
                y: u.y as u16,
            });
        }
        if state.grid.rebuild(&state.points).is_ok() {
            state.ready = true;
        }
    }

    pub(super) fn invalidate_targeting_index(&mut self) {
        if let Some(state) = self.targeting.as_mut() {
            state.invalidate();
        }
    }

    /// A walker reserves at most one adjacent cell in its turn. Keep the
    /// existing buckets conservative for subsequent searches instead of
    /// rebuilding or rescanning the entire roster after each reservation.
    pub(super) fn note_walker_reservation(&mut self, ui: usize, before: Unit) {
        let after = self.units[ui];
        if (before.x, before.y) == (after.x, after.y) {
            return;
        }
        if let Some(state) = self.targeting.as_mut() {
            if before.id == after.id && chebyshev(before.x, before.y, after.x, after.y) == 1 {
                state.walk_margin = 1;
            } else {
                state.invalidate();
            }
        }
    }

    /// `CanPassiveAquire=no`: refuse picking a new auto-acquire target.
    /// Berserk overrides the passive gate (baseline AttackTrait).
    fn refuses_passive_acquire(&self, attacker: usize) -> bool {
        let unit = &self.units[attacker];
        unit.in_parasite_limbo() || (self.agents[attacker].no_passive && !self.is_berserk(unit.id))
    }

    /// Side filter for auto-acquire. Configured skirmish uses attacker↔candidate
    /// [`Battle::hostile`] and ignores `side_filter`; otherwise keep exact-side match.
    fn targeting_side_ok(&self, attacker: usize, candidate_side: u8, side_filter: u8) -> bool {
        if self.skirmish_configured() {
            self.hostile(self.units[attacker].side, candidate_side)
        } else {
            candidate_side == side_filter
        }
    }

    /// Auto-acquire candidate gate including berserk / AttackFriendlies.
    fn targeting_candidate_ok(&self, attacker: usize, candidate: usize, side_filter: u8) -> bool {
        if attacker == candidate || candidate >= self.units.len() {
            return false;
        }
        if self.units[candidate].hp <= 0 {
            return false;
        }
        if self.is_berserk(self.units[attacker].id) {
            return candidate < self.abilities.rows.len()
                && !self.abilities.rows[candidate].berserk_friendly;
        }
        if attacker < self.abilities.rows.len() && self.abilities.rows[attacker].attack_friendlies {
            return true;
        }
        if self.campaign || self.units[attacker].side == super::SIDE_NEUTRAL {
            // Display-side hints cannot identify a scenario house, a map owner
            // or their current treaties. Unbound actors use the side relation.
            return self.hostile_contact(attacker, candidate);
        }
        self.targeting_side_ok(attacker, self.units[candidate].side, side_filter)
    }

    /// The engine reserves the next cell while the body is still crossing.
    /// Use the body's location for the walk and keep the index conservative.
    fn guard_cell(&self, i: usize) -> (i32, i32) {
        let u = self.units[i];
        if self.agents[i].move_cooldown == 0 {
            return (u.x, u.y);
        }
        let ([x, y, _], _) = self.surface_position_at(i);
        ((x + 128).div_euclid(256), (y + 128).div_euclid(256))
    }

    fn scan_guard_contacts(
        &self,
        attacker: usize,
        side: u8,
        contacts: &mut Vec<Contact>,
        source: ContactSource<'_>,
        area: Option<area::Search>,
    ) -> Option<Option<u32>> {
        if self.refuses_passive_acquire(attacker) {
            return Some(None);
        }
        contacts.clear();
        let mends = self.mends(attacker);
        let origin = self.units[attacker];
        let (ax, ay) = area.map_or_else(|| self.guard_cell(attacker), |s| s.post);
        let radius = match area {
            Some(search) => Some(search.rings()),
            None => self.attack_range_query_radius(attacker),
        };
        let guard = self.agents[attacker].guard_range_256;
        let rings = if let Some(search) = area {
            i32::from(search.rings())
        } else if guard == 0 {
            i32::from(radius.unwrap_or(u16::MAX)) + 1
        } else {
            guard / 256
        };
        let mut collect = |i: usize| {
            let u = self.units[i];
            let sought = if mends {
                self.repair_weapon(attacker, i).is_some()
            } else {
                self.targeting_candidate_ok(attacker, i, side)
            };
            if u.in_parasite_limbo() || !sought {
                return;
            }
            // Acquisition order follows cell or aircraft membership, whereas
            // weapon selection below always tests the live height.
            let ground = self.agents[i].motion.descent == Some(super::motion::Descent::Cell)
                || !self.air_target(i);
            // A foundation is present in every occupied cell. Its near
            // edge can enter the search before the anchor cell does.
            let (x, y) = if ground
                && u.kind == super::KIND_BASE
                && let Some(fp) = self.footprint(u.id)
            {
                (
                    ax.clamp(u.x, u.x + fp.w.max(1) - 1),
                    ay.clamp(u.y, u.y + fp.h.max(1) - 1),
                )
            } else {
                self.guard_cell(i)
            };
            let (dx, dy) = (x - ax, y - ay);
            let ring = dx.abs().max(dy.abs());
            // Ground search walks whole cell rings below the configured
            // limit. The airborne pass has no cell-ring cutoff.
            if ground && ring >= rings {
                return;
            }
            let column = dy.abs() != ring;
            contacts.push(Contact {
                cell: CellKey {
                    ground,
                    ring: if ground { ring } else { 0 },
                    column: ground && column,
                    offset: if !ground {
                        0
                    } else if column {
                        dy
                    } else {
                        dx
                    },
                    far_edge: ground && if column { dx > 0 } else { dy > 0 },
                },
                below_deck: self.agents[i].motion.flags & super::FLAG_ON_BRIDGE == 0,
                entered: self.abilities.rows[i].entered_cell_at,
                index: i,
            });
        };
        if let ContactSource::Patrol(cell) = source {
            // Occupancy includes foundations, sub-cells and air traffic. Allow
            // for the reserved cell of a vehicle crossing a cell boundary.
            let r = i32::from(radius?) + 1;
            for y in ay.saturating_sub(r).max(0)..=ay.saturating_add(r).min(self.height - 1) {
                for x in ax.saturating_sub(r).max(0)..=ax.saturating_add(r).min(self.width - 1) {
                    self.collect_layers_at_cell(x, y, cell);
                    if let Some(deck) = self
                        .cell_index(x, y)
                        .and_then(|c| self.deck_traffic.get(&c))
                    {
                        cell.push(deck.id);
                        cell.push(deck.covered);
                        cell.extend_from_slice(deck.slots.slots());
                    }
                    for &id in cell.iter() {
                        if id != 0
                            && let Some(i) = self.index_of(id)
                        {
                            collect(i);
                        }
                    }
                }
            }
        } else if matches!(source, ContactSource::Spatial) {
            let state = self.targeting.as_ref().filter(|s| s.ready)?;
            if origin.x < 0 || origin.y < 0 || origin.x >= self.width || origin.y >= self.height {
                return None;
            }
            let mut bound = radius?.saturating_add(state.walk_margin);
            if self.is_ground_drive(attacker) {
                bound = bound
                    .saturating_add(1)
                    .saturating_add(state.structure_span.max(1));
            }
            let (gx, gy) = area.map_or((origin.x, origin.y), |s| s.post);
            if !self.in_bounds(gx, gy) {
                return None;
            }
            for p in state.grid.candidates(gx as u16, gy as u16, bound) {
                let i = p.id as usize;
                let u = self.units.get(i)?;
                if (u.x != i32::from(p.x) || u.y != i32::from(p.y))
                    && (!self.agents[i].walk_visited
                        || state.walk_margin == 0
                        || chebyshev(u.x, u.y, i32::from(p.x), i32::from(p.y)) > 1)
                {
                    return None;
                }
                collect(i);
            }
        } else {
            for i in 0..self.units.len() {
                collect(i);
            }
        }
        if contacts.is_empty() {
            return Some(None);
        }
        // Ground-cell stacks are newest first. The airborne list traverses
        // in insertion order, so the first of two equally scored flights wins.
        contacts.sort_unstable_by_key(|c| {
            let order = if c.cell.ground {
                (!c.entered, !c.index)
            } else {
                (c.entered, c.index)
            };
            (c.cell, c.cell.ground && c.below_deck, order)
        });
        let center = self.object_center_256(attacker);
        let mut best = None;
        let mut previous = None;
        let mut boundary = rings / 4;
        for contact in contacts.iter() {
            let cell = contact.cell;
            if cell.ring > boundary {
                if best.is_some() {
                    break;
                }
                boundary = if cell.ring <= rings / 2 {
                    rings / 2
                } else {
                    i32::MAX
                };
            }
            // Each ground cell offers its most recent non-allied occupant.
            // Airborne objects are searched individually even when stacked.
            if cell.ground && previous.replace(cell) == Some(cell) {
                continue;
            }
            let i = contact.index;
            let u = self.units[i];
            let island = area.and_then(|search| search.island);
            if cell.ground && island.is_some() && self.selected_island(i) != island {
                continue;
            }
            let d = chebyshev(origin.x, origin.y, u.x, u.y);
            if (!mends
                && (!self.acquisition_candidate(attacker, i)
                    || !self.can_engage_target(attacker, i)
                    || !self.worth_firing_at(attacker, i)))
                || !self.auto_target_visible(attacker, i)
            {
                continue;
            }
            let distance = if let Some(search) = area {
                let distance = self.threat_distance(center, i);
                if distance > i128::from(search.radius)
                    || search
                        .explored
                        .is_some_and(|seen| !seen(origin.side, u.x, u.y))
                {
                    continue;
                }
                distance
            } else {
                let reached = if mends {
                    self.mends_from_here(attacker, i)
                } else {
                    self.in_attack_range(attacker, i, d)
                };
                if !reached {
                    continue;
                }
                let distance = self.threat_distance(center, i);
                if guard > 0
                    && if cell.ground {
                        distance > i128::from(guard)
                    } else {
                        !self
                            .vehicle_reach(attacker, i)
                            .within_horizontal(guard as u64)
                    }
                {
                    continue;
                }
                distance
            };
            let score = self.threat_score(attacker, i, distance / 256);
            if best.is_none_or(|(s, _)| score > s) {
                best = Some((score, u.id));
            }
        }
        Some(best.map(|(_, id)| id))
    }

    /// A patrol takes one representative's in-range contact for the whole
    /// group. Members arrive in stable order, which also breaks rating ties.
    pub fn script_patrol_target(
        &mut self,
        side: u8,
        members: &[u32],
        ratings: &[i32],
        cell: &mut Vec<u32>,
    ) -> Option<u32> {
        if !self.campaign || self.winner.is_some() {
            return None;
        }
        let mut leader = None;
        let mut best = -1;
        for &id in members {
            let Some(i) = self.index_of(id) else { continue };
            let u = self.units[i];
            if u.hp <= 0 || u.side != side || u.in_parasite_limbo() {
                continue;
            }
            let rating = self.agents[i]
                .catalog_index
                .and_then(|k| ratings.get(usize::from(k)))
                .copied()
                .unwrap_or(5);
            if rating > best {
                leader = Some(i);
                best = rating;
            }
        }
        let leader = leader?;
        self.ensure_occupancy();
        let mut contacts = self
            .targeting
            .as_mut()
            .map(|s| core::mem::take(&mut s.contacts))
            .unwrap_or_default();
        let target = self
            .scan_guard_contacts(
                leader,
                side,
                &mut contacts,
                ContactSource::Patrol(cell),
                None,
            )
            .flatten();
        if let Some(state) = self.targeting.as_mut() {
            state.contacts = contacts;
        }
        target
    }

    #[cfg(test)]
    fn nearest_living_in_weapon_range_scan(&self, attacker: usize, side: u8) -> Option<u32> {
        self.scan_guard_contacts(attacker, side, &mut Vec::new(), ContactSource::Roster, None)
            .flatten()
    }

    #[cfg(test)]
    fn try_nearest_living_in_weapon_range_spatial(
        &self,
        attacker: usize,
        side: u8,
    ) -> Option<Option<u32>> {
        self.scan_guard_contacts(
            attacker,
            side,
            &mut Vec::new(),
            ContactSource::Spatial,
            None,
        )
    }

    /// Keep the best eligible contact, including its chosen weapon. Indexed
    /// and linear searches break distance ties by stable unit id.
    pub(super) fn nearest_hostile_from_cell<T>(
        &self,
        observer: usize,
        radius: i32,
        select: impl Fn(usize) -> Option<T>,
    ) -> Option<(usize, T)> {
        let origin = self.units[observer];
        let mut best = None;
        let mut key = (i32::MAX, u32::MAX);
        let mut visit = |ui: usize| {
            let u = self.units[ui];
            if ui == observer
                || u.hp <= 0
                || !self.hostile_contact(observer, ui)
                || !self.acquisition_candidate(observer, ui)
                || !self.auto_target_visible(observer, ui)
            {
                return;
            }
            let score = (chebyshev(origin.x, origin.y, u.x, u.y), u.id);
            if score < key
                && let Some(payload) = select(ui)
            {
                best = Some((ui, payload));
                key = score;
            }
        };
        if let Some(state) = self.targeting.as_ref().filter(|s| s.ready)
            && let Ok(r) = u16::try_from(radius)
        {
            let r = r
                .saturating_add(1)
                .saturating_add(state.structure_span.max(1))
                .saturating_add(state.walk_margin);
            for p in state.grid.candidates(origin.x as u16, origin.y as u16, r) {
                visit(p.id as usize);
            }
        } else {
            for i in 0..self.units.len() {
                visit(i);
            }
        }
        best
    }

    /// Guard considers nearby foundations in the ordinary spatial index.
    /// Hunt can acquire beyond scanner range and visits registered structures
    /// only. Both paths rank from the walker's actual position, not its next
    /// reserved cell, and use the stable building id to break ties.
    fn engineer_contact(&self, ui: usize, hunt: bool) -> Option<usize> {
        let mut best = None;
        let mut consider = |ti: usize, limit: Option<i32>| {
            if !self.engineer_can_claim(ui, ti) || !self.auto_target_visible(ui, ti) {
                return;
            }
            let reach = self.vehicle_reach(ui, ti);
            if limit.is_some_and(|range| !reach.allows(range, 0, false)) {
                return;
            }
            let candidate = (reach.planar_squared(), self.units[ti].id, ti);
            if best.is_none_or(|current| candidate < current) {
                best = Some(candidate);
            }
        };
        if hunt {
            for building in &self.structures {
                if let Some(ti) = self.index_of(building.id) {
                    consider(ti, None);
                }
            }
        } else {
            let spec = self.agents[ui].spec?;
            let range = spec
                .range_256
                .max(spec.secondary.map_or(0, |s| s.range_256));
            if range <= 0 {
                return None;
            }
            let state = self.targeting.as_ref().filter(|s| s.ready)?;
            let radius = u16::try_from(range / 256)
                .unwrap_or(u16::MAX)
                .saturating_add(state.structure_span)
                .saturating_add(1);
            let from = self.units[ui];
            for point in state.grid.candidates(from.x as u16, from.y as u16, radius) {
                consider(point.id as usize, Some(range));
            }
        }
        best.map(|(_, _, ti)| ti)
    }

    /// Inclusive Chebyshev query radius in cells for the spatial candidate square.
    /// Covers the larger of primary and secondary weapon ranges.
    /// When `guard_range_256 != 0`, tightens to `min(weapon, guard)`; `0` leaves weapon radius unchanged.
    /// `None` → caller must fall back (overflow / unusable range encoding).
    fn attack_range_query_radius(&self, ui: usize) -> Option<u16> {
        let weapon = match self.agents[ui].spec {
            Some(spec) => {
                let mut max_range = spec.range_256;
                if let Some(sec) = spec.secondary {
                    if sec.range_256 == i32::MAX || max_range == i32::MAX {
                        max_range = i32::MAX;
                    } else if sec.range_256 > max_range {
                        max_range = sec.range_256;
                    }
                }
                if max_range == i32::MAX {
                    // Unlimited primary or secondary: cover the whole map span.
                    let span = self.width.max(self.height).max(0);
                    u16::try_from(span).ok().or(Some(u16::MAX))
                } else if max_range <= 0 {
                    Some(0)
                } else {
                    // Search both classes. Floor only after combining fractional
                    // cells. The selected slot and actual height decide the hit.
                    let air = self.agents[ui].target_range(max_range, true);
                    u16::try_from(max_range.max(air).saturating_add(self.bunker_range(ui)) / 256)
                        .ok()
                }
            }
            None => u16::try_from(kind_stats(self.units[ui].kind).range).ok(),
        }?;
        let guard = self.agents[ui].guard_range_256;
        if guard == 0 {
            Some(weapon)
        } else {
            Some(i32::from(weapon).min(guard / 256) as u16)
        }
    }
}

/// Reuse the allocation across attackers, including on a stale index retry.
pub(super) fn acquire_in_range(battle: &mut Battle, attacker: usize, side: u8) -> Option<u32> {
    acquire(battle, attacker, side, None)
}

fn acquire(
    battle: &mut Battle,
    attacker: usize,
    side: u8,
    area: Option<area::Search>,
) -> Option<u32> {
    let mut contacts = battle
        .targeting
        .as_mut()
        .map(|s| core::mem::take(&mut s.contacts))
        .unwrap_or_default();
    let found = battle
        .scan_guard_contacts(attacker, side, &mut contacts, ContactSource::Spatial, area)
        .or_else(|| {
            battle.scan_guard_contacts(attacker, side, &mut contacts, ContactSource::Roster, area)
        });
    if let Some(state) = battle.targeting.as_mut() {
        state.contacts = contacts;
    }
    found.flatten()
}

#[cfg(test)]
pub(super) fn nearest_living_in_weapon_range(
    battle: &Battle,
    attacker: usize,
    side: u8,
) -> Option<u32> {
    if let Some(answer) = battle.try_nearest_living_in_weapon_range_spatial(attacker, side) {
        return answer;
    }
    battle.nearest_living_in_weapon_range_scan(attacker, side)
}

#[cfg(test)]
impl Battle {
    fn test_set_unit_xy(&mut self, id: u32, x: i32, y: i32) {
        if let Some(i) = self.index_of(id) {
            self.units[i].x = x;
            self.units[i].y = y;
        }
    }

    fn test_set_unit_hp(&mut self, id: u32, hp: i32) {
        if let Some(i) = self.index_of(id) {
            self.units[i].hp = hp;
        }
    }

    fn test_insert_unit(&mut self, unit: Unit) {
        let pos = self.units.partition_point(|u| u.id < unit.id);
        self.agents.insert(pos, super::idle_agent());
        self.abilities.rows.insert(pos, Default::default());
        self.units.insert(pos, unit);
    }

    fn test_order_is_attack(&self, id: u32, target: u32) -> bool {
        match self.index_of(id) {
            Some(i) => {
                matches!(self.agents[i].order, super::Order::Attack { target: t } if t == target)
            }
            None => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::battle::{
        Ballistics, KIND_BASE, KIND_INFANTRY, KIND_TANK, MOBILITY_FLY, SIDE_ENEMY, SIDE_PLAYER,
        UnitSpec, WeaponSpec, default_hp,
    };
    use alloc::vec;

    fn u(id: u32, side: u8, kind: u8, x: i32, y: i32) -> Unit {
        Unit {
            id,
            side,
            x,
            y,
            hp: default_hp(kind),
            kind,
        }
    }

    fn open_map(w: i32, h: i32) -> alloc::vec::Vec<bool> {
        vec![false; (w * h) as usize]
    }

    fn range_spec(cells: i32) -> UnitSpec {
        UnitSpec {
            max_hp: 100,
            range_256: cells.saturating_mul(256),
            damage: 12,
            rof: 8,
            speed: 4,
            armor: 0,
            verses: [1000; 11],
            targets: 3,
            secondary: None,
        }
    }

    fn ground_primary_air_secondary(primary_cells: i32, secondary_cells: i32) -> UnitSpec {
        UnitSpec {
            max_hp: 100,
            range_256: primary_cells.saturating_mul(256),
            damage: 12,
            rof: 8,
            speed: 4,
            armor: 0,
            verses: [1000; 11],
            targets: 1,
            secondary: Some(WeaponSpec {
                targets: 2,
                range_256: secondary_cells.saturating_mul(256),
                damage: 10,
                rof: 8,
                verses: [1000; 11],
            }),
        }
    }

    fn min_ballistics(minimum_cells: u32) -> Ballistics {
        Ballistics {
            arm: 0,
            turn: 0,
            gravity: 0,
            instant: Default::default(),
            mount: Default::default(),
            laser_id: 0,
            impact_id: 0,
            style: 0,
            speed_256: 0,
            spread_256: 0,
            edge_1000: 1000,
            affects_allies: false,
            anim: [0; 16],
            burst: 1,
            burst_delays: [0; 7],
            minimum_256: minimum_cells.saturating_mul(256),
            launch_ticks: 0,
            acceleration_q8: 0,
            beam: None,
            ..Default::default()
        }
    }

    #[test]
    fn paratrooper_and_aircraft_reach_uses_slant_distance_for_ground_shooters() {
        for kind in [KIND_INFANTRY, KIND_TANK, KIND_BASE] {
            let mut b = Battle::new(
                16,
                12,
                vec![
                    u(1, SIDE_PLAYER, kind, 3, 4),
                    u(2, SIDE_ENEMY, KIND_TANK, 9, 4),
                ],
                open_map(16, 12),
            );
            assert!(b.set_mobility(2, MOBILITY_FLY));
            assert!(b.configure(1, ground_primary_air_secondary(4, 8)));
            assert!(b.set_air_height(2, 6 * 256));
            b.prepare_targeting_index();
            assert!(!b.in_attack_range(0, 1, 6));
            assert_eq!(b.nearest_living_in_weapon_range_scan(0, SIDE_ENEMY), None);
            assert_eq!(
                b.try_nearest_living_in_weapon_range_spatial(0, SIDE_ENEMY),
                Some(None)
            );
            assert!(b.set_air_height(2, 4 * 256));
            assert!(b.in_attack_range(0, 1, 6));
            assert_eq!(
                b.nearest_living_in_weapon_range_scan(0, SIDE_ENEMY),
                Some(2)
            );
            assert_eq!(
                b.try_nearest_living_in_weapon_range_spatial(0, SIDE_ENEMY),
                Some(Some(2))
            );
            assert!(b.configure_ballistics(1, Ballistics::default(), min_ballistics(7)));
            assert!(!b.below_weapon_minimum(0, 1, 6));
            assert!(b.set_air_height(2, 2 * 256));
            assert!(b.below_weapon_minimum(0, 1, 6));
            assert!(!b.in_attack_range(0, 1, 6));
        }
    }

    #[test]
    fn paratrooper_death_uses_the_airborne_contact_instead_of_a_ground_sequence() {
        use crate::battle::{CombatVisualKind, MOBILITY_LAND};

        let mut b = Battle::new(5, 5, vec![], open_map(5, 5));
        let mut reports = b.board_airlift(1);
        assert!(
            b.release_paratrooper(
                u(1, SIDE_ENEMY, KIND_INFANTRY, 2, 2),
                MOBILITY_LAND,
                3,
                631,
                false,
                &mut reports,
            )
            .is_some()
        );
        b.units[0].hp = 0;
        b.combat_fell(0, 1);
        match b.combat_visuals()[0].kind {
            CombatVisualKind::InfantryDeath { code: 3, position }
            | CombatVisualKind::InfantryDeathClip {
                code: 3, position, ..
            } => assert_eq!(position[2], 631),
            _ => panic!("missing airborne explosion"),
        }
        assert!(!b.advance_paratrooper(1, 0));
    }

    #[test]
    fn paratrooper_is_a_live_air_target_with_a_ground_slot_until_touchdown() {
        use crate::battle::{AIR_TARGET_HEIGHT, MOBILITY_LAND};

        let mut b = Battle::new(
            16,
            12,
            vec![u(1, SIDE_PLAYER, KIND_INFANTRY, 3, 4)],
            open_map(16, 12),
        );
        b.set_campaign(true);
        b.start_object_visits(&[]);
        assert!(b.configure(1, ground_primary_air_secondary(4, 8)));
        let mut reports = b.board_airlift(1);
        let serial = b
            .release_paratrooper(
                u(2, SIDE_ENEMY, KIND_INFANTRY, 9, 4),
                MOBILITY_LAND,
                4,
                AIR_TARGET_HEIGHT,
                false,
                &mut reports,
            )
            .unwrap();
        assert_ne!(serial, 0);
        assert_eq!(b.unit_sub_cell(2), Some(4));
        assert!(!b.spawn_cell_open(9, 4, MOBILITY_LAND));
        assert!(b.spawn_cell_open(9, 4, MOBILITY_FLY));
        assert!(b.air_target(1));
        assert!(!b.unit_mobile(1));
        assert!(!b.can_engage_target(1, 0));
        b.prepare_targeting_index();
        assert_eq!(
            b.nearest_living_in_weapon_range_scan(0, SIDE_ENEMY),
            Some(2)
        );
        assert_eq!(
            b.try_nearest_living_in_weapon_range_spatial(0, SIDE_ENEMY),
            Some(Some(2))
        );
        assert_eq!(b.select_engage_weapon(0, 1).unwrap().0, 1);
        assert!(b.can_player_attack(&[1], 2));
        let hp = b.units[1].hp;
        b.attack(&[1], 2);
        for _ in 0..20 {
            b.tick();
            if b.units[1].hp < hp {
                break;
            }
        }
        let injured = b.units[1].hp;
        assert!(injured > 0 && injured < hp);

        assert!(b.advance_paratrooper(2, AIR_TARGET_HEIGHT - 1));
        assert!(!b.air_target(1));
        assert!(!b.unit_mobile(1));
        assert_eq!(b.select_engage_weapon(0, 1).unwrap().0, 0);
        assert!(!b.in_attack_range(0, 1, 6));
        assert!(!b.advance_paratrooper(2, 0));
        assert!(b.unit_mobile(1));
        assert!(b.can_engage_target(1, 0));
        assert_eq!(b.units.len(), 2);
        assert_eq!(b.agents[1].activation, serial);
        assert_eq!((b.units[1].hp, b.unit_sub_cell(2)), (injured, Some(4)));
    }

    #[test]
    fn airborne_reach_drives_scan_pursuit_and_fire_without_changing_ground_reach() {
        let mut b = Battle::new(
            40,
            20,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 20, 10),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 11, 9),
            ],
            open_map(40, 20),
        );
        assert!(b.configure(1, range_spec(6)));
        assert!(b.configure_motion(1, 65));
        assert!(b.configure_locomotor(1, crate::battle::LocomotorKind::Drive));
        assert!(b.configure_air_range_bonus(1, 4 * 256));
        let check = |b: &mut Battle, hit: bool| {
            b.prepare_targeting_index();
            let wanted = hit.then_some(2);
            assert_eq!(b.in_attack_range(0, 1, 9), hit);
            assert_eq!(b.nearest_living_in_weapon_range_scan(0, SIDE_ENEMY), wanted);
            assert_eq!(
                b.try_nearest_living_in_weapon_range_spatial(0, SIDE_ENEMY),
                Some(wanted)
            );
        };
        check(&mut b, false);
        assert!(b.set_mobility(2, MOBILITY_FLY));
        b.agents[1].motion.jet = 1;
        b.agents[1].motion.air_height = crate::battle::AIR_TARGET_HEIGHT - 1;
        check(&mut b, false);
        b.agents[1].motion.air_height = 500;
        check(&mut b, true);
        b.agents[1].motion.air_height = 5 * 256;
        check(&mut b, false);
        b.agents[1].motion.air_height = 500;
        assert!(b.configure_air_range_bonus(1, 0));
        check(&mut b, false);
        assert!(b.configure_air_range_bonus(1, 4 * 256));
        assert!(b.configure_guard(1, 5, false));
        b.prepare_targeting_index();
        assert_eq!(nearest_living_in_weapon_range(&b, 0, SIDE_ENEMY), None);
        assert!(b.in_attack_range(0, 1, 9));
        assert_eq!(b.agents[0].spec.unwrap().range_256, 6 * 256);
        assert_eq!(b.select_base_weapon(0, 1).unwrap().1.range_256, 6 * 256);
        // A normal airborne unit can be fired on before the vehicle has
        // driven a single step. No scripted jumpjet movement is needed.
        b.agents[1].motion.jet = 0;
        b.attack(&[1], 2);
        let before = b.units[1].hp;
        b.tick();
        assert_eq!((b.units[0].x, b.units[0].y), (20, 10));
        assert!(b.units[1].hp < before);
    }

    #[test]
    fn air_reach_respects_slot_minimum_and_unlimited_range_on_weapon_changes() {
        let mut b = Battle::new(
            32,
            10,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 10, 4),
                u(2, SIDE_ENEMY, KIND_TANK, 17, 4),
            ],
            open_map(32, 10),
        );
        assert!(b.set_mobility(2, MOBILITY_FLY));
        let mut spec = ground_primary_air_secondary(4, 5);
        spec.secondary.as_mut().unwrap().range_256 += 192;
        assert!(b.configure(1, spec));
        assert!(b.configure_air_range_bonus(1, 320));
        b.prepare_targeting_index();
        assert_eq!(b.select_engage_weapon(0, 1).unwrap().0, 1);
        assert_eq!(
            b.try_nearest_living_in_weapon_range_spatial(0, SIDE_ENEMY),
            Some(Some(2))
        );
        assert!(b.configure_ballistics(1, Ballistics::default(), min_ballistics(8)));
        assert!(!b.in_attack_range(0, 1, 7));
        spec.secondary = None;
        assert!(b.configure(1, spec));
        assert!(!b.in_attack_range(0, 1, 7));
        spec.targets = 3;
        spec.range_256 = i32::MAX;
        assert!(b.configure(1, spec));
        assert_eq!(b.select_engage_weapon(0, 1).unwrap().1.range_256, i32::MAX);
        spec.range_256 = 0;
        assert!(b.configure(1, spec));
        assert!(!b.in_attack_range(0, 1, 7));
    }

    #[test]
    fn ground_gunner_checks_diagonal_distance_in_both_search_paths() {
        let mut b = Battle::new(
            64,
            32,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 27, 11),
                u(2, SIDE_ENEMY, KIND_TANK, 32, 14),
            ],
            open_map(64, 32),
        );
        assert!(b.configure(2, range_spec(5)));
        assert!(b.configure_motion(2, 65));
        assert!(b.configure_locomotor(2, crate::battle::LocomotorKind::Drive));
        let gun = Ballistics {
            style: 1,
            gravity: 6,
            ..min_ballistics(0)
        };
        assert!(b.configure_ballistics(2, gun, Ballistics::default()));
        for (x, expected) in [(27, None), (28, Some(1)), (29, Some(1))] {
            b.test_set_unit_xy(1, x, 11);
            b.prepare_targeting_index();
            assert_eq!(
                b.try_nearest_living_in_weapon_range_spatial(1, SIDE_PLAYER),
                Some(expected)
            );
            assert_eq!(
                b.nearest_living_in_weapon_range_scan(1, SIDE_PLAYER),
                expected
            );
        }
    }

    #[test]
    fn search_includes_a_foundation_when_only_its_near_edge_is_in_range() {
        let mut b = Battle::new(
            64,
            32,
            vec![
                u(1, SIDE_PLAYER, KIND_BASE, 31, 10),
                u(2, SIDE_ENEMY, KIND_TANK, 37, 11),
            ],
            open_map(64, 32),
        );
        assert!(b.reserve_structure(1, 4, 4));
        assert!(b.configure(2, range_spec(3)));
        assert!(b.configure_motion(2, 65));
        assert!(b.configure_locomotor(2, crate::battle::LocomotorKind::Drive));
        b.prepare_targeting_index();
        assert_eq!(
            b.try_nearest_living_in_weapon_range_spatial(1, SIDE_PLAYER),
            Some(Some(1))
        );
        assert_eq!(
            b.nearest_living_in_weapon_range_scan(1, SIDE_PLAYER),
            Some(1)
        );
    }

    #[test]
    fn cross_bucket_boundary_matches_scan() {
        // Spatial buckets are 32×32; (31,0) and (32,0) sit in adjacent columns.
        let w = 64;
        let h = 4;
        let mut b = Battle::new(
            w,
            h,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 32, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 31, 0),
                u(3, SIDE_PLAYER, KIND_INFANTRY, 60, 0),
            ],
            open_map(w, h),
        );
        assert!(b.configure(2, range_spec(2)));
        b.prepare_targeting_index();
        let spatial = nearest_living_in_weapon_range(&b, b.index_of(2).unwrap(), SIDE_PLAYER);
        let scan = b.nearest_living_in_weapon_range_scan(b.index_of(2).unwrap(), SIDE_PLAYER);
        assert_eq!(spatial, Some(1));
        assert_eq!(spatial, scan);
    }

    #[test]
    fn guard_offers_one_ground_unit_per_cell_in_entry_order() {
        let mut b = Battle::new(
            12,
            9,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 2, 4),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 7, 4),
                u(3, SIDE_ENEMY, KIND_INFANTRY, 7, 4),
                u(4, SIDE_ENEMY, KIND_INFANTRY, 7, 4),
            ],
            open_map(12, 9),
        );
        assert!(b.configure(1, range_spec(9)));
        b.prepare_targeting_index();
        for (arrived, expected) in [(None, 4), (Some(1), 2)] {
            if let Some(i) = arrived {
                b.abilities.rows[i].entered_cell_at = 10;
            }
            assert_eq!(acquire_in_range(&mut b, 0, SIDE_ENEMY), Some(expected));
            assert_eq!(
                b.nearest_living_in_weapon_range_scan(0, SIDE_ENEMY),
                Some(expected)
            );
        }
    }

    #[test]
    fn guard_scores_health_inside_a_band_and_stops_after_a_near_contact() {
        let mut b = Battle::new(
            12,
            9,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 2, 4),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 6, 4),
                u(3, SIDE_ENEMY, KIND_INFANTRY, 7, 4),
            ],
            open_map(12, 9),
        );
        assert!(b.configure(1, range_spec(9)));
        b.abilities.globals.threat.target_strength_q16 = -200 << 16;
        b.units[2].hp = 1;
        for (x, expected) in [(6, 3), (3, 2)] {
            b.test_set_unit_xy(2, x, 4);
            b.prepare_targeting_index();
            assert_eq!(acquire_in_range(&mut b, 0, SIDE_ENEMY), Some(expected));
            assert_eq!(
                b.nearest_living_in_weapon_range_scan(0, SIDE_ENEMY),
                Some(expected)
            );
        }
    }

    #[test]
    fn tied_side_contacts_offer_west_before_east() {
        let mut b = Battle::new(
            7,
            3,
            vec![
                u(10, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
                u(3, SIDE_PLAYER, KIND_INFANTRY, 4, 1),
                u(7, SIDE_ENEMY, KIND_TANK, 2, 1),
            ],
            open_map(7, 3),
        );
        // Both players at Chebyshev distance 2 from the enemy.
        assert!(b.configure(7, range_spec(3)));
        b.prepare_targeting_index();
        let ei = b.index_of(7).unwrap();
        let spatial = nearest_living_in_weapon_range(&b, ei, SIDE_PLAYER);
        let scan = b.nearest_living_in_weapon_range_scan(ei, SIDE_PLAYER);
        assert_eq!(spatial, Some(10));
        assert_eq!(spatial, scan);
    }

    #[test]
    fn dead_units_are_ignored() {
        let mut b = Battle::new(
            5,
            1,
            vec![
                Unit {
                    id: 1,
                    side: SIDE_PLAYER,
                    x: 1,
                    y: 0,
                    hp: 0,
                    kind: KIND_INFANTRY,
                },
                u(2, SIDE_PLAYER, KIND_INFANTRY, 2, 0),
                u(9, SIDE_ENEMY, KIND_INFANTRY, 0, 0),
            ],
            open_map(5, 1),
        );
        assert!(b.configure(9, range_spec(3)));
        b.prepare_targeting_index();
        let ei = b.index_of(9).unwrap();
        assert_eq!(nearest_living_in_weapon_range(&b, ei, SIDE_PLAYER), Some(2));
        assert_eq!(
            b.nearest_living_in_weapon_range_scan(ei, SIDE_PLAYER),
            Some(2)
        );
    }

    #[test]
    fn guard_index_includes_a_walk_reservation_but_rejects_a_jump() {
        let mut b = Battle::new(
            40,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 5, 0),
            ],
            open_map(40, 4),
        );
        assert!(b.configure(2, range_spec(4)));
        b.prepare_targeting_index();
        let before = b.units[0];
        b.test_set_unit_xy(1, 1, 0);
        b.agents[0].walk_visited = true;
        b.note_walker_reservation(0, before);
        let scan = b.nearest_living_in_weapon_range_scan(1, SIDE_PLAYER);
        assert_eq!(scan, Some(1));
        assert_eq!(
            b.try_nearest_living_in_weapon_range_spatial(1, SIDE_PLAYER),
            Some(scan)
        );

        let prior = b.units[0];
        b.test_set_unit_xy(1, 10, 0);
        b.note_walker_reservation(0, prior);
        assert_eq!(
            b.try_nearest_living_in_weapon_range_spatial(1, SIDE_PLAYER),
            None
        );
    }

    #[test]
    fn spawn_and_move_rebuild_stay_consistent_with_scan() {
        let mut b = Battle::new(
            40,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 5, 0),
            ],
            open_map(40, 4),
        );
        assert!(b.configure(2, range_spec(4)));
        b.prepare_targeting_index();
        let ei = b.index_of(2).unwrap();
        assert_eq!(
            nearest_living_in_weapon_range(&b, ei, SIDE_PLAYER),
            b.nearest_living_in_weapon_range_scan(ei, SIDE_PLAYER)
        );

        // Move player across a bucket edge, then rebuild — must track the new cell.
        b.test_set_unit_xy(1, 33, 0);
        b.invalidate_targeting_index();
        b.prepare_targeting_index();
        let after_move = nearest_living_in_weapon_range(&b, ei, SIDE_PLAYER);
        assert_eq!(
            after_move,
            b.nearest_living_in_weapon_range_scan(ei, SIDE_PLAYER)
        );
        assert_eq!(after_move, None, "moved out of configured range");

        // Birth into the index: insert dead, rebuild, revive, rebuild.
        b.test_insert_unit(Unit {
            id: 4,
            side: SIDE_PLAYER,
            x: 6,
            y: 0,
            hp: 0,
            kind: KIND_INFANTRY,
        });
        b.invalidate_targeting_index();
        b.prepare_targeting_index();
        let ei = b.index_of(2).unwrap();
        assert_eq!(
            nearest_living_in_weapon_range(&b, ei, SIDE_PLAYER),
            b.nearest_living_in_weapon_range_scan(ei, SIDE_PLAYER)
        );
        b.test_set_unit_hp(4, default_hp(KIND_INFANTRY));
        b.invalidate_targeting_index();
        b.prepare_targeting_index();
        let after_birth = nearest_living_in_weapon_range(&b, ei, SIDE_PLAYER);
        assert_eq!(
            after_birth,
            b.nearest_living_in_weapon_range_scan(ei, SIDE_PLAYER)
        );
        assert_eq!(after_birth, Some(4));
    }

    #[test]
    fn parasite_leaves_the_index_and_returns_after_its_host_dies() {
        let mut b = Battle::new(
            64,
            8,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 34, 3),
                u(2, SIDE_PLAYER, KIND_TANK, 28, 3),
                u(3, SIDE_ENEMY, KIND_TANK, 31, 3),
                u(4, SIDE_PLAYER, KIND_TANK, 30, 3),
                u(5, SIDE_ENEMY, KIND_TANK, 32, 4),
            ],
            open_map(64, 8),
        );
        for id in 3..=5 {
            assert!(b.configure(id, range_spec(5)));
        }
        let hit = crate::battle::WarheadEffects {
            parasite: true,
            ..Default::default()
        };
        b.warhead_hit(3, 2, 300, 0, Some(hit));
        assert!(b.is_infested(3));
        b.prepare_targeting_index();
        // Equal distances across a bucket boundary. West comes first
        // regardless of entity id. Require a successful indexed answer.
        assert_eq!(
            b.try_nearest_living_in_weapon_range_spatial(2, SIDE_PLAYER),
            Some(Some(2))
        );
        assert_eq!(
            b.nearest_living_in_weapon_range_scan(2, SIDE_PLAYER),
            Some(2)
        );
        assert_eq!(b.nearest_living_in_weapon_range_scan(3, SIDE_ENEMY), None);
        assert_eq!(
            b.try_nearest_living_in_weapon_range_spatial(3, SIDE_ENEMY),
            Some(None)
        );
        for _ in 0..=range_spec(5).rof {
            b.tick_status();
        }
        assert!(!b.is_infested(3));
        b.prepare_targeting_index();
        assert_eq!(
            b.try_nearest_living_in_weapon_range_spatial(4, SIDE_PLAYER),
            Some(Some(4))
        );
        assert_eq!(
            b.nearest_living_in_weapon_range_scan(4, SIDE_PLAYER),
            Some(4)
        );
    }

    #[test]
    fn off_map_flight_can_still_be_in_weapon_range() {
        let mut b = Battle::new(
            64,
            8,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 62, 3),
                u(2, SIDE_ENEMY, KIND_TANK, 61, 3),
            ],
            open_map(64, 8),
        );
        assert!(b.set_mobility(1, MOBILITY_FLY));
        assert!(b.configure(2, ground_primary_air_secondary(2, 3)));
        for (x, expected) in [(65, None), (64, Some(1)), (63, Some(1))] {
            b.test_set_unit_xy(1, x, 3);
            b.prepare_targeting_index();
            assert_eq!(nearest_living_in_weapon_range(&b, 1, SIDE_PLAYER), expected);
        }
    }

    #[test]
    fn infested_battle_matches_full_scan_including_guard_draws() {
        let scene = || {
            let mut b = Battle::new(
                64,
                8,
                vec![
                    u(1, SIDE_PLAYER, KIND_TANK, 31, 3),
                    u(2, SIDE_ENEMY, KIND_TANK, 34, 3),
                    u(3, SIDE_ENEMY, KIND_TANK, 32, 3),
                ],
                open_map(64, 8),
            );
            b.set_base_ai(true);
            b.set_passive_search(5, None);
            assert!(b.set_skirmish_teams(&[(SIDE_PLAYER, 0), (SIDE_ENEMY, 0)]));
            for id in 1..=3 {
                assert!(b.configure(id, range_spec(5)));
            }
            let hit = crate::battle::WarheadEffects {
                parasite: true,
                ..Default::default()
            };
            b.warhead_hit(2, 0, 1, 0, Some(hit));
            assert!(b.is_infested(1));
            b
        };
        let mut indexed = scene();
        let mut scan = scene();
        scan.targeting = None;
        let initial = indexed.scenario_rng.clone();
        for _ in 0..48 {
            indexed.tick();
            scan.tick();
            assert_eq!(indexed.units(), scan.units());
            assert_eq!(indexed.scenario_rng, scan.scenario_rng);
            for (a, b) in indexed.agents.iter().zip(&scan.agents) {
                assert_eq!(a.order, b.order);
                assert_eq!(a.scan, b.scan);
            }
        }
        assert_ne!(indexed.scenario_rng, initial);
        assert!(indexed.units()[1].hp < default_hp(KIND_TANK));
    }

    #[test]
    fn stale_index_after_move_falls_back_to_scan() {
        let mut b = Battle::new(
            40,
            2,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 4, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 5, 0),
            ],
            open_map(40, 2),
        );
        assert!(b.configure(2, range_spec(3)));
        b.prepare_targeting_index();
        // Mutate without rebuild: spatial must detect dirty coords and scan.
        b.test_set_unit_xy(1, 20, 0);
        let ei = b.index_of(2).unwrap();
        let got = nearest_living_in_weapon_range(&b, ei, SIDE_PLAYER);
        assert_eq!(got, b.nearest_living_in_weapon_range_scan(ei, SIDE_PLAYER));
        assert_eq!(got, None);
    }

    #[test]
    fn campaign_idle_enemy_acquires_across_bucket() {
        let w = 64;
        let h = 2;
        let mut b = Battle::new(
            w,
            h,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 32, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 31, 0),
            ],
            open_map(w, h),
        );
        b.set_campaign(true);
        assert!(b.configure(2, range_spec(2)));
        b.tick();
        assert!(b.test_order_is_attack(2, 1));
    }

    #[test]
    fn nearest_invalid_target_skips_to_farther_valid() {
        // Ground-only primary: flyer at dist 1 is illegal; land unit at dist 3 is legal.
        let mut b = Battle::new(
            16,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 0),
                u(2, SIDE_PLAYER, KIND_INFANTRY, 3, 0),
                u(9, SIDE_ENEMY, KIND_INFANTRY, 0, 0),
            ],
            open_map(16, 4),
        );
        assert!(b.set_mobility(1, MOBILITY_FLY));
        assert!(b.configure(
            9,
            UnitSpec {
                max_hp: 100,
                range_256: 5 * 256,
                damage: 12,
                rof: 8,
                speed: 4,
                armor: 0,
                verses: [1000; 11],
                targets: 1,
                secondary: None,
            },
        ));
        b.prepare_targeting_index();
        let ei = b.index_of(9).unwrap();
        let spatial = nearest_living_in_weapon_range(&b, ei, SIDE_PLAYER);
        let scan = b.nearest_living_in_weapon_range_scan(ei, SIDE_PLAYER);
        assert_eq!(spatial, Some(2));
        assert_eq!(spatial, scan);
    }

    #[test]
    fn secondary_only_range_covers_air_target() {
        // Primary ground reach 2; secondary AA reach 5. Flyer at dist 4 needs secondary.
        let mut b = Battle::new(
            16,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 4, 0),
                u(9, SIDE_ENEMY, KIND_INFANTRY, 0, 0),
            ],
            open_map(16, 4),
        );
        assert!(b.set_mobility(1, MOBILITY_FLY));
        assert!(b.configure(9, ground_primary_air_secondary(2, 5)));
        b.prepare_targeting_index();
        let ei = b.index_of(9).unwrap();
        let spatial = nearest_living_in_weapon_range(&b, ei, SIDE_PLAYER);
        let scan = b.nearest_living_in_weapon_range_scan(ei, SIDE_PLAYER);
        assert_eq!(spatial, Some(1));
        assert_eq!(spatial, scan);
    }

    #[test]
    fn grid_and_scan_agree_with_secondary_max_radius() {
        // Secondary outranges primary across a 32-cell bucket seam; both paths must match.
        let w = 64;
        let h = 4;
        let mut b = Battle::new(
            w,
            h,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 35, 0),
                u(2, SIDE_PLAYER, KIND_INFANTRY, 33, 0),
                u(9, SIDE_ENEMY, KIND_INFANTRY, 31, 0),
            ],
            open_map(w, h),
        );
        assert!(b.set_mobility(1, MOBILITY_FLY));
        assert!(b.set_mobility(2, MOBILITY_FLY));
        // Primary reach 1 (too short for either flyer); secondary AA reach 4 covers both.
        assert!(b.configure(9, ground_primary_air_secondary(1, 4)));
        b.prepare_targeting_index();
        let ei = b.index_of(9).unwrap();
        let spatial = nearest_living_in_weapon_range(&b, ei, SIDE_PLAYER);
        let scan = b.nearest_living_in_weapon_range_scan(ei, SIDE_PLAYER);
        assert_eq!(spatial, scan);
        assert_eq!(spatial, Some(2));
    }

    #[test]
    fn utility_building_is_a_computer_target_but_forbidden_targets_stay_excluded() {
        for (source, target) in [(SIDE_ENEMY, SIDE_PLAYER), (SIDE_PLAYER, SIDE_ENEMY)] {
            let mut b = Battle::new(
                16,
                4,
                vec![
                    u(1, source, KIND_TANK, 0, 0),
                    u(2, target, KIND_BASE, 1, 0),
                    u(3, target, KIND_BASE, 2, 0),
                ],
                open_map(16, 4),
            );
            assert!(b.configure(1, range_spec(5)));
            assert!(b.configure_search(
                2,
                SearchTraits {
                    barred: true,
                    harmless: true,
                    ..Default::default()
                }
            ));
            assert!(b.configure_search(
                3,
                SearchTraits {
                    harmless: true,
                    ..Default::default()
                }
            ));
            b.prepare_targeting_index();
            let expected = (source == SIDE_ENEMY).then_some(3);
            assert_eq!(nearest_living_in_weapon_range(&b, 0, target), expected);
            assert_eq!(b.nearest_living_in_weapon_range_scan(0, target), expected);
            assert_eq!(b.nearest_hostile_living(source, 0, 0, Some(0)), expected);
            assert_eq!(b.hunt_nearest_foe(0), expected);
            assert_eq!(b.maneuver_target_valid(0, 3), expected.is_some());
        }
    }

    #[test]
    fn a_barred_building_is_passed_over_and_a_manual_attack_still_hits() {
        // Protected enemy building at dist 1; ordinary infantry at dist 3.
        // Auto-acquire must pick the farther infantry; player attack still locks the building.
        let mut b = Battle::new(
            16,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(2, SIDE_ENEMY, KIND_BASE, 1, 0),
                u(3, SIDE_ENEMY, KIND_INFANTRY, 3, 0),
            ],
            open_map(16, 4),
        );
        assert!(b.configure_search(
            2,
            SearchTraits {
                barred: true,
                ..Default::default()
            }
        ));
        assert!(b.configure(1, range_spec(5)));
        b.prepare_targeting_index();
        let pi = b.index_of(1).unwrap();
        let spatial = nearest_living_in_weapon_range(&b, pi, SIDE_ENEMY);
        let scan = b.nearest_living_in_weapon_range_scan(pi, SIDE_ENEMY);
        assert_eq!(spatial, Some(3));
        assert_eq!(spatial, scan);

        b.attack(&[1], 2);
        assert!(b.test_order_is_attack(1, 2));
    }

    #[test]
    fn secondary_land_orders_do_not_grant_passive_shore_acquisition() {
        let mut b = Battle::new(
            24,
            8,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 1, 2),
                u(2, SIDE_ENEMY, KIND_TANK, 13, 2),
                u(3, SIDE_ENEMY, KIND_TANK, 5, 2),
            ],
            open_map(24, 8),
        );
        let mut water = open_map(24, 8);
        water[2 * 24 + 1] = true;
        water[2 * 24 + 5] = true;
        b.set_surfaces(water, vec![]);
        let mut spec = ground_primary_air_secondary(7, 20);
        spec.secondary.as_mut().unwrap().targets = 1;
        assert!(b.configure(1, spec));
        b.agents[0].naval.land = 2;
        b.agents[0].naval.sea = 7;
        b.agents[2].naval.naval = true;
        b.prepare_targeting_index();
        assert_eq!(
            b.nearest_living_in_weapon_range_scan(0, SIDE_ENEMY),
            Some(3)
        );
        b.units[2].hp = 0;
        assert_eq!(b.nearest_living_in_weapon_range_scan(0, SIDE_ENEMY), None);
        assert_eq!(
            b.try_nearest_living_in_weapon_range_spatial(0, SIDE_ENEMY),
            Some(None)
        );
        assert_eq!(b.attack_slot(1, 2), Some(1));
        assert!(b.can_player_attack(&[1], 2));
        b.attack(&[1], 2);
        assert!(matches!(
            b.agents[0].order,
            super::super::Order::Attack { target: 2 }
        ));
        b.agents[0].naval.land = 0;
        assert!(b.acquisition_candidate(0, 1));
    }

    #[test]
    fn equal_air_contacts_use_insertion_order_in_both_searches() {
        let mut b = Battle::new(
            12,
            10,
            vec![
                u(1, SIDE_PLAYER, KIND_BASE, 1, 4),
                u(2, SIDE_ENEMY, KIND_TANK, 5, 5),
                u(3, SIDE_ENEMY, KIND_TANK, 5, 3),
            ],
            open_map(12, 10),
        );
        assert!(b.configure(1, range_spec(8)));
        assert!(b.set_mobility(2, MOBILITY_FLY));
        assert!(b.set_mobility(3, MOBILITY_FLY));
        b.prepare_targeting_index();
        assert_eq!(
            b.nearest_living_in_weapon_range_scan(0, SIDE_ENEMY),
            Some(2)
        );
        assert_eq!(
            b.try_nearest_living_in_weapon_range_spatial(0, SIDE_ENEMY),
            Some(Some(2))
        );
    }

    #[test]
    fn guard_range_caps_auto_both_paths_manual_keeps_weapon() {
        // Max 25 / min 8 / GuardRange 10: auto must not reach 25; explicit attack still may.
        let mut b = Battle::new(
            40,
            2,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 25, 0),
                u(3, SIDE_ENEMY, KIND_INFANTRY, 9, 0),
                u(4, SIDE_ENEMY, KIND_INFANTRY, 5, 0),
                u(5, SIDE_ENEMY, KIND_INFANTRY, 10, 0),
            ],
            open_map(40, 2),
        );
        assert!(b.configure(1, range_spec(25)));
        assert!(b.configure_ballistics(1, min_ballistics(8), Ballistics::default()));
        assert!(b.configure_guard(1, 10, false));
        b.prepare_targeting_index();
        let pi = b.index_of(1).unwrap();

        // Nearest legal auto target is id 3 at distance 9 (5 is below minimum).
        let spatial = nearest_living_in_weapon_range(&b, pi, SIDE_ENEMY);
        let scan = b.nearest_living_in_weapon_range_scan(pi, SIDE_ENEMY);
        assert_eq!(spatial, Some(3));
        assert_eq!(spatial, scan);

        // The outer ring and the far target both stay outside the search.
        b.test_set_unit_hp(3, 0);
        b.test_set_unit_hp(4, 0);
        b.invalidate_targeting_index();
        b.prepare_targeting_index();
        let spatial = nearest_living_in_weapon_range(&b, pi, SIDE_ENEMY);
        let scan = b.nearest_living_in_weapon_range_scan(pi, SIDE_ENEMY);
        assert_eq!(spatial, None);
        assert_eq!(spatial, scan);

        // The contact at the boundary is still a legal manual target.
        assert!(b.can_player_attack(&[1], 5));
        b.attack(&[1], 5);
        assert!(b.test_order_is_attack(1, 5));

        // A direct order can also use the full weapon reach.

        let ti = b.index_of(2).unwrap();
        assert!(b.in_attack_range(pi, ti, 25));
        b.attack(&[1], 2);
        assert!(b.test_order_is_attack(1, 2));
    }

    #[test]
    fn guard_zero_keeps_full_weapon_auto_both_paths() {
        let mut b = Battle::new(
            40,
            2,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 20, 0),
            ],
            open_map(40, 2),
        );
        assert!(b.configure(1, range_spec(25)));
        assert!(b.configure_guard(1, 0, false));
        b.prepare_targeting_index();
        let pi = b.index_of(1).unwrap();
        let spatial = nearest_living_in_weapon_range(&b, pi, SIDE_ENEMY);
        let scan = b.nearest_living_in_weapon_range_scan(pi, SIDE_ENEMY);
        assert_eq!(spatial, Some(2));
        assert_eq!(spatial, scan);
    }

    #[test]
    fn no_passive_blocks_new_auto_both_paths() {
        let mut b = Battle::new(
            16,
            2,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 2, 0),
            ],
            open_map(16, 2),
        );
        assert!(b.configure(1, range_spec(5)));
        assert!(b.configure_guard(1, 0, true));
        b.prepare_targeting_index();
        let pi = b.index_of(1).unwrap();
        let spatial = nearest_living_in_weapon_range(&b, pi, SIDE_ENEMY);
        let scan = b.nearest_living_in_weapon_range_scan(pi, SIDE_ENEMY);
        assert_eq!(spatial, None);
        assert_eq!(spatial, scan);

        // Explicit attack is still allowed.
        b.attack(&[1], 2);
        assert!(b.test_order_is_attack(1, 2));
    }

    #[test]
    fn skirmish_spatial_and_scan_agree_on_side_four() {
        // Side 4 is a second computer seat; both paths must find it via hostile.
        let mut b = Battle::new(
            16,
            2,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 8, 0),
                u(3, 4, KIND_INFANTRY, 2, 0),
            ],
            open_map(16, 2),
        );
        assert!(b.set_skirmish_teams(&[(0, 0), (1, 0), (4, 0)]));
        assert!(b.configure(1, range_spec(5)));
        b.prepare_targeting_index();
        let pi = b.index_of(1).unwrap();
        // Legacy side hint is ignored once configured; hostile picks nearest (id 3).
        let spatial = nearest_living_in_weapon_range(&b, pi, SIDE_ENEMY);
        let scan = b.nearest_living_in_weapon_range_scan(pi, SIDE_ENEMY);
        assert_eq!(spatial, Some(3));
        assert_eq!(spatial, scan);
    }

    #[test]
    fn skirmish_near_teammate_does_not_mask_far_hostile() {
        // Ally at Chebyshev 1 must not beat a hostile at distance 3.
        let mut b = Battle::new(
            16,
            2,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 0),
                u(3, 4, KIND_INFANTRY, 3, 0),
            ],
            open_map(16, 2),
        );
        // Player + side 1 share team 1; side 4 is independent hostile.
        assert!(b.set_skirmish_teams(&[(0, 1), (1, 1), (4, 0)]));
        assert!(b.configure(1, range_spec(5)));
        b.prepare_targeting_index();
        let pi = b.index_of(1).unwrap();
        let spatial = nearest_living_in_weapon_range(&b, pi, SIDE_ENEMY);
        let scan = b.nearest_living_in_weapon_range_scan(pi, SIDE_ENEMY);
        assert_eq!(spatial, Some(3));
        assert_eq!(spatial, scan);
    }

    #[test]
    fn limbo_cell_scan_skips_undetected_cloak() {
        use super::super::abilities::UnitAbilityBind;
        let mut b = Battle::new(
            10,
            3,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 3, 1),
                u(3, SIDE_ENEMY, KIND_INFANTRY, 4, 1),
            ],
            open_map(10, 3),
        );
        b.abilities.ensure_len(b.units().len());
        assert!(b.configure_abilities(
            2,
            UnitAbilityBind {
                cloakable: true,
                ..UnitAbilityBind::default()
            },
        ));
        b.tick_abilities();
        assert!(b.is_cloaked(2));
        let oi = b.index_of(1).unwrap();
        // Cloaked 2 at dist 2 must lose to visible 3 at dist 3.
        let hit = b
            .nearest_hostile_from_cell(oi, 5, |_| Some(()))
            .map(|(i, _)| b.units[i].id);
        assert_eq!(
            hit,
            Some(3),
            "cloaked enemy must not win limbo passive scan"
        );
    }
}
