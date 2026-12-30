//! Stationary terrain camouflage. Movement, contact reveal and weapon flash
//! are independent. Only a new disguise consumes a scenario random number.

use super::{AbilityPulse, Battle, DisguiseState, KIND_INFANTRY};

impl Battle {
    pub fn terrain_disguise(&self, id: u32) -> Option<&DisguiseState> {
        if self.abilities.disguise_visits.is_empty() {
            return None;
        }
        let state = &self.abilities.rows.get(self.index_of(id)?)?.disguise;
        state.has_terrain().then_some(state)
    }

    /// Current mobile terrain forms, excluding casualties and boarded units.
    pub fn disguised_vehicles(
        &self,
    ) -> impl Iterator<Item = (&super::super::Unit, &DisguiseState)> {
        self.abilities.disguise_visits.iter().filter_map(|&id| {
            let i = self.index_of(id)?;
            let state = &self.abilities.rows.get(i)?.disguise;
            (self.units[i].hp > 0 && state.has_terrain()).then_some((&self.units[i], state))
        })
    }

    pub fn terrain_fire_at(&self, actor: u32, target: u32) -> bool {
        let (Some(ai), Some(ti)) = (self.index_of(actor), self.index_of(target)) else {
            return false;
        };
        self.select_engage_weapon(ai, ti)
            .is_some_and(|(slot, _)| self.agents[ai].ballistics[usize::from(slot)].terrain_fire)
    }

    pub(in crate::battle) fn abilities_on_wound(&mut self, ui: usize, amount: i32) {
        if amount <= 0 {
            return;
        }
        if let Some(row) = self.abilities.rows.get_mut(ui)
            && row.disguise.when_still
            && !row.disguise.perma
        {
            row.disguise.blocked_until =
                self.tick.saturating_add((amount as u32).saturating_mul(2));
        }
        self.abilities_on_damage(ui);
    }

    fn disguise_contact(&self, i: usize) -> bool {
        let unit = self.units[i];
        let upper = self.unit_on_bridge(unit.id);
        for dy in -1..=1 {
            for dx in -1..=1 {
                if (dx, dy) == (0, 0) {
                    continue;
                }
                let Some(cell) = self.cell_index(unit.x + dx, unit.y + dy) else {
                    continue;
                };
                let Some(mark) = self.deck_mark(cell, upper).checked_sub(1) else {
                    continue;
                };
                // A vehicle entering a cell can temporarily cover its first
                // infantryman. Resolve that layer only, including its subslots.
                let infantry = |&ui: &usize| {
                    self.units
                        .get(ui)
                        .is_some_and(|u| u.hp > 0 && u.kind == KIND_INFANTRY)
                };
                let first = Some(mark as usize)
                    .filter(infantry)
                    .or_else(|| self.covered_crush_target(cell, upper).filter(infantry))
                    .or_else(|| {
                        let slots = if upper {
                            &self.deck_traffic.get(&cell)?.slots
                        } else {
                            self.occ_subs.sub_slots(unit.x + dx, unit.y + dy)?
                        };
                        slots
                            .slots()
                            .iter()
                            .copied()
                            .filter(|&id| id != 0)
                            .filter_map(|id| self.index_of(id))
                            .find(infantry)
                    });
                if first.is_some_and(|other| !self.declared_ally(i, other)) {
                    return true;
                }
            }
        }
        false
    }

    // A stationary guard updates its appearance as part of its own visit.
    // Its pick precedes the next guard's deadline on the shared scenario RNG.
    pub(in crate::battle) fn visit_guard_disguise(&mut self, i: usize) {
        if self.abilities.disguise_visits.is_empty()
            || self.units[i].kind != super::KIND_TANK
            || !self.abilities.rows.get(i).is_some_and(|row| {
                let d = &row.disguise;
                d.can_disguise
                    && d.when_still
                    && !d.perma
                    && !d.active
                    && self.tick >= d.blocked_until
            })
        {
            return;
        }
        self.ensure_occupancy();
        self.visit_vehicle_form(i);
    }

    pub(in crate::battle) fn visit_disguises(&mut self) {
        for n in 0..self.abilities.disguise_visits.len() {
            let id = self.abilities.disguise_visits[n];
            let Some(i) = self.index_of(id) else { continue };
            if self.units[i].hp > 0 {
                self.visit_vehicle_form(i);
            }
        }
    }

    fn visit_vehicle_form(&mut self, i: usize) {
        let id = self.units[i].id;
        let choices = self.abilities.globals.mirage_len;
        let agent = &self.agents[i];
        let moving = agent.move_cooldown != 0
            || agent.ground_handoff
            || agent.body.and_then(|body| body.drive_heading()).is_some();
        let contact = !moving && !self.tick.is_multiple_of(8) && self.disguise_contact(i);
        let state = self.abilities.rows[i].disguise;
        let active = if moving || contact {
            let d = &mut self.abilities.rows[i].disguise;
            if contact {
                d.blocked_until = self.tick.saturating_add(u32::from(d.blink_ticks));
            }
            if !d.reveal() {
                return;
            }
            false
        } else {
            if state.active
                || !state.when_still
                || choices == 0
                || self.tick < state.blocked_until
                || self.factory_delivering(i)
                || self.facility_contact(id)
                || self.boarding_destination(id).is_some()
            {
                return;
            }
            let picked = self.scenario_rng.range(0..=choices - 1) + 1;
            self.abilities.rows[i]
                .disguise
                .acquire_terrain(picked, self.tick);
            true
        };
        self.abilities
            .pulses
            .push(AbilityPulse::DisguiseChanged { id, active });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::battle::{Ballistics, KIND_TANK, Order, Unit, UnitAbilityBind, UnitSpec};
    use alloc::vec;

    fn scene(infantry: bool) -> Battle {
        let mut b = Battle::new(
            10,
            6,
            vec![
                Unit {
                    id: 1,
                    side: 0,
                    x: 1,
                    y: 3,
                    kind: KIND_TANK,
                    hp: 200,
                },
                Unit {
                    id: 2,
                    side: 1,
                    x: 4,
                    y: 3,
                    kind: KIND_TANK,
                    hp: 200,
                },
                Unit {
                    id: 3,
                    side: 0,
                    x: 5,
                    y: 2,
                    kind: if infantry { KIND_INFANTRY } else { KIND_TANK },
                    hp: 100,
                },
            ],
            vec![false; 60],
        );
        let mut globals = *b.ability_globals();
        globals.mirage_len = 23;
        globals.disguise_blink_ticks = 20;
        b.set_ability_globals(globals);
        assert!(b.configure_abilities(
            2,
            UnitAbilityBind {
                can_disguise: true,
                disguise_when_still: true,
                ..UnitAbilityBind::default()
            }
        ));
        b.ensure_occupancy();
        b.tick_abilities();
        b
    }

    #[test]
    fn mirage_uses_scenario_draws_only_on_acquisition_and_observes_motion() {
        let mut b = scene(false);
        let mut expected = b.scenario_rng.clone();
        let first = expected.range(0..=22) + 1;
        b.agents[1].order = Order::Attack { target: 1 };
        b.visit_disguises();
        assert_eq!(b.terrain_disguise(2).unwrap().as_type, first);
        assert!(!b.auto_target_visible(0, 1));
        assert!(b.tracked_target_visible(0, 1));
        b.agents[1].cooldown = 30;
        b.visit_disguises();
        assert_eq!(b.terrain_disguise(2).unwrap().as_type, first);
        b.agents[1].order = Order::Idle;
        b.agents[1].move_cooldown = 2;
        b.visit_disguises();
        assert!(!b.is_disguised(2));
        b.agents[1].move_cooldown = 0;
        b.visit_disguises();
        assert_eq!(
            b.terrain_disguise(2).unwrap().as_type,
            expected.range(0..=22) + 1
        );
        assert_eq!(b.scenario_rng.next_u32(), expected.next_u32());
    }

    #[test]
    fn mirage_pick_is_interleaved_with_guard_visits() {
        let mut b = scene(false);
        b.tick = 1;
        b.scenario_ground_guard(2, 26);
        b.scenario_ground_guard(3, 26);
        let mut rng = b.scenario_rng.clone();
        let _guard = rng.range(0..=2);
        let form = rng.range(0..=22) + 1;
        let _next_guard = rng.range(0..=2);
        b.visit_ground_guard(1);
        b.visit_ground_guard(2);
        b.visit_disguises();
        assert_eq!(b.terrain_disguise(2).unwrap().as_type, form);
        assert_eq!(b.scenario_rng, rng);
    }

    #[test]
    fn contact_uses_the_camouflaged_owners_alliance_and_covered_infantry() {
        let mut b = scene(true);
        b.set_campaign(true);
        b.assign_mission_house(2, 9);
        b.assign_mission_house(3, 7);
        b.configure_mission_houses(Some(6), [(9, 7)]);
        assert!(!b.disguise_contact(1));
        b.configure_mission_houses(Some(6), [(7, 9)]);
        assert!(b.disguise_contact(1));
        let cell = b.cell_index(5, 2).unwrap();
        b.occ_covered.insert(cell, 3);
        b.set_layer_mark(cell, crate::battle::MOBILITY_LAND, 1);
        assert!(b.disguise_contact(1));
    }

    #[test]
    fn mirage_infantry_probe_preserves_the_last_contact_deadline() {
        let mut b = scene(true);
        b.tick = 8;
        b.visit_disguises();
        assert!(b.is_disguised(2));
        b.tick = 9;
        b.visit_disguises();
        assert!(!b.is_disguised(2));
        b.tick = 10;
        b.visit_disguises();
        b.units[2].side = 1;
        b.tick = 29;
        b.visit_disguises();
        assert!(!b.is_disguised(2));
        b.tick = 30;
        b.visit_disguises();
        assert!(b.is_disguised(2));
    }

    #[test]
    fn mirage_damage_and_actual_shot_have_separate_deadlines() {
        let mut b = scene(false);
        b.tick = 3;
        b.visit_disguises();
        let original = *b.terrain_disguise(2).unwrap();
        assert!(b.configure(
            2,
            UnitSpec {
                max_hp: 200,
                targets: 1,
                range_256: 7 * 256,
                damage: 10,
                rof: 70,
                speed: 4,
                armor: 0,
                verses: [1000; 11],
                secondary: None,
            }
        ));
        assert!(b.configure_ballistics(
            2,
            Ballistics {
                disguise_flash_ticks: 15,
                ..Ballistics::default()
            },
            Ballistics::default()
        ));
        b.agents[1].order = Order::Attack { target: 1 };
        b.resolve_combat();
        let state = b.terrain_disguise(2).unwrap();
        assert_eq!(state.flash_until, 18);
        assert_eq!(state.as_type, original.as_type);
        assert_eq!(state.acquired_at, original.acquired_at);
        assert!(!b.auto_target_visible(0, 1));
        assert_eq!(b.power_damage(2, 7, 1, 0, false), 7);
        assert!(!b.is_disguised(2));
        b.tick = 16;
        b.visit_disguises();
        assert!(!b.is_disguised(2));
        b.tick = 17;
        b.visit_disguises();
        assert!(b.is_disguised(2));
    }
}
