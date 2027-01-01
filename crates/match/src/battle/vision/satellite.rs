//! The uplink changes the local map on acquisition and loss. Only ordinary
//! exploration is shared on alliance changes. Radar availability is independent.
use super::{ExploredPlane, ScreenSight, SightSource, VisionBank, VisionState};
use crate::battle::{Battle, BattleSession, KIND_BASE, SIDE_PLAYER, facilities};
use crate::mission::{SightEffect, Survey};

#[derive(Default)]
pub(in crate::battle) struct SatelliteSight {
    online: bool,
    gaps: Vec<Gap>,
    next: Vec<Gap>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Gap {
    owner: u8,
    id: u32,
    visit: u64,
    x: i32,
    y: i32,
    shift: i32,
    radius: u16,
}

impl BattleSession {
    pub fn satellite_online(&self) -> bool {
        self.satellite.online
    }

    /// Resolve power and site geometry once, before visiting individual viewers.
    pub(in crate::battle) fn sync_gap_fields(&mut self) {
        if self.vision.is_some() {
            self.sync_foreign_grid(false);
        }
        if let (Some(battle), Some(bank)) = (&self.battle, self.bindings.vision_bank_mut()) {
            bank.sync_gap_sites(battle, |side| {
                side == SIDE_PLAYER || self.humans.contains_key(&side)
            });
        }
    }

    /// Called before painting local sight. A unit in direct view can reveal
    /// terrain inside a gap, even when it masks the rest of the satellite feed.
    pub(in crate::battle) fn sync_satellite(&mut self) -> Option<Vec<(u64, usize)>> {
        if self.vision.is_none() || self.local_is_observer() {
            return None;
        }
        let (Some(battle), Some(world), Some(screen), Some(bank)) = (
            self.battle.as_ref(),
            self.vision.as_mut(),
            self.screen_sight.as_mut(),
            self.bindings.vision_bank_mut(),
        ) else {
            return None;
        };
        let fed = self.satellite.sync(battle, world, screen, bank);
        if fed == Some(true) {
            self.survey_objects(Survey::Feed);
        }
        if fed == Some(false) {
            // Do not let a later alliance merge restore pre-loss exploration.
            self.bindings.apply_side_sight(self.actor(), false);
            if !self.satellite.gaps.is_empty() {
                return Some(Vec::new());
            }
        }
        None
    }

    /// Controllers own skirmish grids. In a campaign fold the building list
    /// once per step, before any tower scans, even when there is no satellite.
    pub(in crate::battle) fn sync_foreign_grid(&mut self, centers: bool) {
        let (Some(battle), Some(rules)) = (self.battle.as_mut(), self.rules.as_ref()) else {
            return;
        };
        let mut owners = [false; 256];
        let mut found = false;
        let mut register = |side: u8| {
            if side != SIDE_PLAYER {
                owners[usize::from(side)] = true;
                found = true;
            }
        };
        if centers {
            battle.begin_house_grid();
            for unit in battle.units().iter().filter(|u| u.kind == KIND_BASE) {
                register(unit.side);
            }
        } else {
            for (ui, _) in battle.gap_sites() {
                register(battle.units()[ui].side);
            }
        }
        if !found {
            return;
        }
        if self.mission.is_none() {
            for (&side, human) in &self.humans {
                if core::mem::take(&mut owners[usize::from(side)]) {
                    let factory = if side == battle.human_side() {
                        &self.factory
                    } else {
                        &human.factory
                    };
                    battle.detection_set_power(side, factory.control_powered());
                }
            }
            for opponent in &self.opponents {
                let side = opponent.side();
                if core::mem::take(&mut owners[usize::from(side)]) {
                    battle.detection_set_power(side, opponent.grid_online());
                }
            }
        }
        if !owners.contains(&true) {
            return;
        }
        let mut balance = [0i64; 256];
        let mut fold = |battle: &mut Battle, ui: usize, unit: crate::battle::Unit| {
            // A new building counts from its placement, before it is finished.
            let side = usize::from(unit.side);
            if !owners[side] || unit.hp <= 0 {
                return;
            }
            let Some(meta) = self.unit_meta.get(&unit.id) else {
                return;
            };
            let Some(t) = meta.type_id.as_deref().and_then(|id| rules.get(id)) else {
                return;
            };
            let net = if t.power > 0
                && self.facilities.absorber_loaded(unit.id, &self.unit_meta) == Some(true)
            {
                self.facilities
                    .absorb_power_output(battle, &self.unit_meta, unit.id)
            } else if t.power > 0 {
                facilities::facility_scaled_power(
                    t.power,
                    0,
                    battle.grid_health(ui),
                    meta.max_hp.unwrap_or(unit.hp),
                )
            } else {
                t.power
            };
            let net = match battle.mission_house_at(ui) {
                Some(slot) if centers => battle.add_house_power(slot, net),
                Some(slot) if net > 0 && battle.mission_blacked_out(slot) => 0,
                _ => net,
            };
            balance[side] += i64::from(net);
        };
        for i in 0..battle.units().len() {
            let unit = battle.units()[i];
            if unit.kind == KIND_BASE {
                fold(battle, i, unit);
            }
        }
        for (side, own) in owners.into_iter().enumerate() {
            if own {
                battle.detection_set_power(side as u8, balance[side] >= 0);
            }
        }
    }
}

impl VisionBank {
    pub(super) fn sync_gap_sites(&mut self, battle: &Battle, human: impl Fn(u8) -> bool) {
        let mut changed = false;
        let mut count = 0;
        for (ui, radius) in battle.active_gap_sites() {
            let Some([x, y, z]) = battle.sight_origin(ui) else {
                continue;
            };
            let unit = &battle.units()[ui];
            let site = Gap {
                owner: unit.side,
                id: unit.id,
                visit: battle.sight_visit_order(ui),
                x,
                y,
                shift: ScreenSight::height_shift(z),
                radius,
            };
            if self.gap_sites.get(count) != Some(&site) {
                self.gap_sites.truncate(count);
                self.gap_sites.push(site);
                changed = true;
            }
            count += 1;
        }
        changed |= count != self.gap_sites.len();
        self.gap_sites.truncate(count);
        // Human layers are refreshed with their private views. Other seats
        // can still donate explored cells on a later alliance change.
        let mut hide = |gap: Gap| {
            for (side, layer) in &mut self.layers {
                if !human(*side) && gap.hostile(battle, *side) {
                    gap.paint(layer, false, false, None);
                }
            }
        };
        if changed {
            for &gap in &self.gap_sites {
                hide(gap);
            }
        } else {
            for gap in Gap::sweep(&self.gap_sites, battle) {
                hide(gap);
            }
        }
    }
}

impl SatelliteSight {
    /// Return whether a change left the satellite online. None is no change
    /// of the satellite picture.
    fn sync(
        &mut self,
        battle: &Battle,
        world: &mut VisionState,
        screen: &mut ScreenSight,
        bank: &mut VisionBank,
    ) -> Option<bool> {
        let side = battle.human_side();
        let online = battle.spy_sat_active(side);
        self.next.clear();
        self.next.extend(
            bank.gap_sites
                .iter()
                .copied()
                .filter(|g| g.hostile(battle, side)),
        );
        let shared = bank.ensure(side);
        let transition = online != self.online;
        if !transition && self.next == self.gaps {
            // A scout may have uncovered cells since the last pulse. Reapply
            // only the emitting hostile fields, then let current observers
            // repaint their sight. The uplink itself has not changed.
            for gap in Gap::sweep(&self.gaps, battle) {
                gap.paint(world, false, false, None);
                gap.paint(&mut screen.plane, true, false, None);
                gap.paint(shared, false, false, None);
            }
            return None;
        }
        // Shared exploration never receives the satellite feed. Hide newly
        // powered fields here too, before live observers refresh all planes.
        for gap in &self.next {
            gap.paint(shared, false, false, None);
        }
        for (layer, projected) in [(world, false), (&mut screen.plane, true)] {
            if transition {
                layer.apply_effect(if online {
                    SightEffect::RevealAll
                } else {
                    SightEffect::Reset
                });
            } else if online {
                // A removed field uncovers its former disk. Paint all surviving
                // disks afterwards so overlapping emitters never leak.
                for gap in &self.gaps {
                    gap.paint(layer, projected, true, None);
                }
            }
            if transition && !online {
                continue;
            }
            for gap in &self.next {
                gap.paint(layer, projected, false, None);
            }
        }
        self.online = online;
        std::mem::swap(&mut self.gaps, &mut self.next);
        (online || transition).then_some(online)
    }
}

impl VisionState {
    pub(super) fn reveal_counted(
        &mut self,
        start: usize,
        end: usize,
        shared: &mut ExploredPlane,
    ) -> bool {
        for index in start..=end {
            if self.explored.get(index) {
                shared.set(index, true);
            }
        }
        self.explored.or_span(start, end)
    }
}

impl SatelliteSight {
    /// On a full reset, sight sources and fields visit cells in object order.
    /// A field hides a single earlier look. Overlapping observers preserve
    /// sight, and a later look uncovers a hidden cell. A scratch bit per cell
    /// distinguishes one look from multiple looks, only during this rebuild.
    pub(in crate::battle) fn rebuild(
        &self,
        battle: &Battle,
        world: &mut VisionState,
        screen: &mut ScreenSight,
        sources: &[SightSource],
        mut order: Vec<(u64, usize)>,
    ) {
        let n = sources.len();
        debug_assert_eq!(screen.sources.len(), n);
        order.extend(
            self.gaps
                .iter()
                .enumerate()
                .map(|(i, gap)| (gap.visit, n + i)),
        );
        order.sort_unstable();
        let mut overlap = ExploredPlane::new(world.width, world.height);
        for &(_, i) in &order {
            if let Some(source) = sources.get(i) {
                world.paint_observer(*source, Some(&mut overlap));
            } else {
                self.gaps[i - n].paint(world, false, false, Some(&overlap));
            }
        }
        world.bump();
        world.painted.extend_from_slice(sources);
        overlap.fill_all(false);
        for &(_, i) in &order {
            if i < n {
                screen.paint_counted(battle, i, &mut overlap);
            } else {
                self.gaps[i - n].paint(&mut screen.plane, true, false, Some(&overlap));
            }
        }
        // Commit the actual source list so unchanged observers don't paint
        // over the reconstructed field on the next step. Motion still reveals.
        screen.finish(true);
    }
}

impl Gap {
    fn hostile(self, battle: &Battle, viewer: u8) -> bool {
        self.owner != viewer && !battle.allied(viewer, self.owner)
    }

    fn sweep<'a>(sites: &'a [Self], battle: &'a Battle) -> impl Iterator<Item = Self> + 'a {
        battle
            .gap_pulses()
            .iter()
            .filter(|p| p.powered)
            .filter_map(|pulse| {
                sites
                    .binary_search_by_key(&pulse.id, |gap| gap.id)
                    .ok()
                    .map(|i| sites[i])
            })
    }

    fn paint(
        self,
        layer: &mut VisionState,
        projected: bool,
        reveal: bool,
        overlap: Option<&ExploredPlane>,
    ) {
        let shift = if projected { self.shift } else { 0 };
        layer.paint_gap_disk(self.x - shift, self.y - shift, self.radius, reveal, overlap);
    }
}

impl VisionState {
    /// The alliance bank, world and projected shroud use the same open disk.
    /// Temporary firing visibility remains independent of explored terrain.
    pub(super) fn paint_gap_disk(
        &mut self,
        x: i32,
        y: i32,
        radius: u16,
        reveal: bool,
        overlap: Option<&ExploredPlane>,
    ) -> bool {
        let r = i32::from(radius);
        let limit = (i64::from(r) + 1).pow(2) - 1;
        let mut changed = false;
        for row in (y - r).max(0)..=(y + r).min(self.height - 1) {
            // A generator covers distances strictly smaller than radius + 1.
            let dx = (limit - i64::from(row - y).pow(2)).isqrt() as i32;
            let lo = (x - dx).max(0);
            let hi = (x + dx).min(self.width - 1);
            if lo <= hi {
                let base = row as usize * self.width as usize;
                let start = base + lo as usize;
                let end = base + hi as usize;
                if let Some(shared) = overlap {
                    for i in start..=end {
                        if !shared.get(i) {
                            changed |= self.explored.set(i, false);
                        }
                    }
                } else {
                    changed |= self.explored.apply_span(start, end, reveal);
                }
            }
        }
        if changed {
            self.bump();
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gap_repower_between_sweeps_clears_both_alliance_donors_before_live_sight() {
        let emitter = crate::battle::Unit {
            id: 1,
            side: 1,
            x: 12,
            y: 12,
            hp: 500,
            kind: KIND_BASE,
        };
        let mut battle = Battle::new(24, 24, vec![emitter], vec![false; 24 * 24]);
        assert!(battle.set_skirmish_seats([(0, 1, false), (1, 2, true), (4, 1, true)]));
        assert!(battle.configure_gap(1, 5, false));
        let mut bank = VisionBank::new(24, 24);
        let mut sight = SatelliteSight::default();
        let mut world = VisionState::new(24, 24);
        let mut screen = ScreenSight::new(24, 24, true);
        let source = SightSource::observer(9, 12, 1);
        for online in [true, false, true] {
            assert!(battle.detection_set_power(1, online));
            assert!(battle.gap_pulses().is_empty());
            bank.sync_gap_sites(&battle, |side| side == 0);
            sight.sync(&battle, &mut world, &mut screen, &mut bank);
            if !online {
                for layer in [&mut world, &mut screen.plane, bank.ensure(0)] {
                    layer.apply_effect(SightEffect::RevealAll);
                }
                bank.ensure(4).apply_effect(SightEffect::RevealAll);
            }
            world.refresh_from(&[source]);
            screen.sources.clear();
            screen.sources.push((source, 0));
            screen.refresh(&battle);
            bank.refresh_side(0, &[source]);
        }
        for side in [0, 4] {
            assert!(!bank.get(side).unwrap().is_explored(12, 12));
        }
        bank.sync_shared(0, &[0, 4]);
        world.merge_explored_from(bank.get(0).unwrap());
        for layer in [&world, &screen.plane, bank.get(0).unwrap()] {
            assert!(!layer.is_explored(12, 12));
            assert!(layer.is_explored(9, 12));
        }
    }

    #[test]
    fn gap_refresh_projects_height_for_each_hostile_viewer_only() {
        let emitter = crate::battle::Unit {
            id: 1,
            side: 1,
            x: 12,
            y: 12,
            hp: 500,
            kind: KIND_BASE,
        };
        let mut battle = Battle::new(24, 24, vec![emitter], vec![false; 24 * 24]);
        let mut terrain = rera21_sim::map::terrain::Grid::default();
        terrain.resize(24, 24);
        terrain.get_mut(12, 12).unwrap().z = 4;
        assert!(battle.bind_terrain(terrain));
        let seats = [(0, 1, false), (1, 2, false), (4, 1, false), (5, 2, false)];
        assert!(battle.set_skirmish_seats(seats));
        assert!(battle.configure_gap(1, 2, false));
        assert!(battle.detection_set_power(1, true));
        battle.tick_detection();
        for (side, team, _) in seats {
            if side != 0 {
                assert!(battle.register_human_bank(side, 1000));
            }
            assert!(battle.select_human(side));
            let mut sight = SatelliteSight::default();
            let mut world = VisionState::new(24, 24);
            let mut screen = ScreenSight::new(24, 24, true);
            let mut bank = VisionBank::new(24, 24);
            bank.sync_gap_sites(&battle, |_| true);
            sight.sync(&battle, &mut world, &mut screen, &mut bank);
            // Reopen both layers after registration, then consume the pulse
            // through the unchanged-field path.
            world.apply_effect(SightEffect::RevealAll);
            screen.plane.apply_effect(SightEffect::RevealAll);
            bank.ensure(side).apply_effect(SightEffect::RevealAll);
            assert_eq!(
                sight.sync(&battle, &mut world, &mut screen, &mut bank),
                None
            );
            assert_eq!(bank.get(side).unwrap().is_explored(14, 14), team == 2);
            assert_eq!(world.is_explored(14, 14), team == 2);
            assert!(world.is_explored(8, 8));
            assert_eq!(screen.plane.is_explored(8, 8), team == 2);
            assert!(screen.plane.is_explored(14, 14));
        }
    }

    #[test]
    fn satellite_loss_replays_registration_order_then_live_movement_on_both_planes() {
        let battle = Battle::new(24, 24, vec![], vec![false; 24 * 24]);
        let field = Gap {
            owner: 1,
            id: 1,
            x: 12,
            y: 12,
            radius: 6,
            shift: 0,
            visit: 3,
        };
        let satellite = SatelliteSight {
            gaps: vec![field],
            ..Default::default()
        };
        let source = SightSource {
            x: 12,
            y: 12,
            radius: 2,
            footprint_w: 1,
            footprint_h: 1,
        };
        for (order, expected) in [
            (vec![(1, 0)], false),
            (vec![(4, 0)], true),
            (vec![(1, 0), (2, 1)], true),
            (vec![(1, 0), (4, 1)], true),
        ] {
            let mut world = VisionState::new(24, 24);
            let mut screen = ScreenSight::new(24, 24, true);
            let mut sources = vec![source; order.len()];
            screen.sources.extend(sources.iter().map(|&s| (s, 0)));
            satellite.rebuild(&battle, &mut world, &mut screen, &sources, order);
            for layer in [&world, &screen.plane] {
                assert_eq!(layer.is_explored(12, 12), expected);
            }
            let revision = screen.plane.revision();
            world.refresh_from(&sources);
            screen.sources.clear();
            screen.sources.extend(sources.iter().map(|&s| (s, 0)));
            screen.refresh(&battle);
            assert_eq!(screen.plane.revision(), revision);
            for layer in [&world, &screen.plane] {
                assert_eq!(layer.is_explored(12, 12), expected);
            }
            sources[0].x += 1;
            world.refresh_from(&sources);
            screen.sources.clear();
            screen.sources.extend(sources.iter().map(|&s| (s, 0)));
            screen.refresh(&battle);
            assert!(world.is_explored(12, 12));
            assert!(screen.plane.is_explored(12, 12));
        }
    }
}
