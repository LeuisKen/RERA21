//! The uplink changes the local map on acquisition and loss. Only ordinary
//! exploration is shared on alliance changes. Radar availability is independent.
use super::{ExploredPlane, ScreenSight, SightSource, VisionState};
use crate::battle::{Battle, BattleSession, KIND_BASE, SIDE_PLAYER, facilities};
use crate::mission::{SightEffect, Survey};

#[derive(Default)]
pub(in crate::battle) struct SatelliteSight {
    online: bool,
    gaps: Vec<Gap>,
    next: Vec<Gap>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Gap {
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

    /// Called before painting local sight. A unit in direct view can reveal
    /// terrain inside a gap, even when it masks the rest of the satellite feed.
    pub(in crate::battle) fn sync_satellite(&mut self) -> Option<Vec<(u64, usize)>> {
        if self.vision.is_none() || self.local_is_observer() {
            return None;
        }
        self.sync_foreign_grid(false);
        let (Some(battle), Some(world), Some(screen)) = (
            self.battle.as_ref(),
            self.vision.as_mut(),
            self.screen_sight.as_mut(),
        ) else {
            return None;
        };
        let fed = self.satellite.sync(battle, world, screen);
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

impl SatelliteSight {
    /// Return whether a change left the satellite online. None is no change
    /// of the satellite picture.
    fn sync(
        &mut self,
        battle: &Battle,
        world: &mut VisionState,
        screen: &mut ScreenSight,
    ) -> Option<bool> {
        let online = battle.spy_sat_active(battle.human_side());
        self.next.clear();
        for (ui, radius) in battle.active_gap_sites() {
            let unit = &battle.units()[ui];
            if unit.side == battle.human_side() || battle.allied(battle.human_side(), unit.side) {
                continue;
            }
            let Some([x, y, z]) = battle.sight_origin(ui) else {
                continue;
            };
            let shift = ((i64::from(z) * 15 + 52) / 104 / 30) as i32;
            self.next.push(Gap {
                visit: battle.sight_visit_order(ui),
                x,
                y,
                shift,
                radius,
            });
        }
        let transition = online != self.online;
        if !transition && self.next == self.gaps {
            return None;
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
    fn paint(
        self,
        layer: &mut VisionState,
        projected: bool,
        reveal: bool,
        overlap: Option<&ExploredPlane>,
    ) {
        let shift = if projected { self.shift } else { 0 };
        let (x, y) = (self.x - shift, self.y - shift);
        let r = i32::from(self.radius);
        let limit = (i64::from(r) + 1).pow(2) - 1;
        let mut changed = false;
        for row in (y - r).max(0)..=(y + r).min(layer.height - 1) {
            // A generator covers distances strictly smaller than radius + 1.
            let dx = (limit - i64::from(row - y).pow(2)).isqrt() as i32;
            let lo = (x - dx).max(0);
            let hi = (x + dx).min(layer.width - 1);
            if lo <= hi {
                let base = row as usize * layer.width as usize;
                let start = base + lo as usize;
                let end = base + hi as usize;
                if let Some(shared) = overlap {
                    for i in start..=end {
                        if !shared.get(i) {
                            changed |= layer.explored.set(i, false);
                        }
                    }
                } else {
                    changed |= layer.explored.apply_span(start, end, reveal);
                }
            }
        }
        if changed {
            layer.bump();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn satellite_loss_replays_registration_order_then_live_movement_on_both_planes() {
        let battle = Battle::new(24, 24, vec![], vec![false; 24 * 24]);
        let field = Gap {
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
