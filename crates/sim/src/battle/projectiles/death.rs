//! A lethal transition may start another blast before the current one
//! has finished visiting its receivers. Keep those cursors off the call stack.
use super::{Battle, CrashPayload, Flight};
use crate::battle::{Unit, VeteranLevel, WarheadEffects};
use alloc::vec::Vec;
use core::ops::Range;

pub(super) struct Trigger {
    unit: Unit,
    position: [i32; 3],
    deck: bool,
    payload: CrashPayload,
}

struct Visit {
    round: Flight,
    effects: WarheadEffects,
    impact: usize,
    base: usize,
    receivers: Range<usize>,
}

#[derive(Default)]
pub(super) struct Chain {
    active: bool,
    pub(super) pending: Vec<Trigger>,
    suspended: Vec<Visit>,
}

impl Battle {
    /// The current numbered mount arms the death trigger. Merely having a
    /// configured payload does not arm a vehicle carrying a different gunner.
    pub(in crate::battle) fn explodes_on_loss(&self, ui: usize) -> bool {
        self.abilities.rows.get(ui).is_some_and(|r| r.explodes)
            || self.agents[ui].ballistics[usize::from(self.is_braced(ui))].suicide
    }

    pub(super) fn suicide_release(&mut self, ui: usize) {
        let unit = self.units[ui];
        let strength = self.unit_max_hp(ui);
        if self.power_damage(unit.id, strength, 0, unit.side, true) > 0 && self.units[ui].hp <= 0 {
            self.combat_fell(ui, 1);
        }
    }

    pub(in crate::battle) fn resolving_death_weapon(&self) -> bool {
        self.projectiles.deaths.active
    }

    pub(in crate::battle) fn fire_death_weapon(&mut self, ui: usize) {
        if !self.explodes_on_loss(ui) {
            return;
        }
        let Some(row) = self.abilities.rows.get(ui) else {
            return;
        };
        let mode = self.agents[ui].gunner_mode().unwrap_or(0);
        let elite = row.veteran.level == VeteranLevel::Elite;
        let Some(payload) = self
            .death_payloads
            .get(&(row.type_key, mode))
            .and_then(|pair| pair[usize::from(elite)])
        else {
            return;
        };
        let position = self.object_center_256(ui);
        let deck = self.surface_position_at(ui).1;
        let mut unit = self.units[ui];
        unit.x = (position[0] + 128).div_euclid(256);
        unit.y = (position[1] + 128).div_euclid(256);
        self.resolve_death_chain(unit, position, deck, payload);
    }

    pub(super) fn resolve_death_chain(
        &mut self,
        unit: Unit,
        position: [i32; 3],
        deck: bool,
        payload: CrashPayload,
    ) {
        let trigger = Trigger {
            unit,
            position,
            deck,
            payload,
        };
        if self.projectiles.deaths.active {
            self.projectiles.deaths.pending.push(trigger);
            return;
        }
        self.projectiles.deaths.active = true;
        self.ensure_occupancy();
        let mut current = self.open_death_blast(trigger);
        loop {
            if let Some(next) = self.projectiles.deaths.pending.pop() {
                self.projectiles.deaths.suspended.push(current);
                current = self.open_death_blast(next);
                continue;
            }
            if !current.receivers.is_empty() {
                self.damage_receivers(
                    &current.round,
                    &mut current.receivers,
                    current.effects,
                    false,
                    Some(current.impact),
                );
                continue;
            }
            self.projectiles.candidates.truncate(current.base);
            let round = &current.round;
            if !current.effects.psychedelic && !current.effects.psychic_damage {
                self.apply_terrain_damage(round, round.aim_x, round.aim_y);
            }
            if !self.projectiles.debris_profiles.is_empty() {
                self.admit_impact_debris(round, round.contact_point, round.aim_x, round.aim_y);
            }
            if let Some(next) = self.projectiles.deaths.pending.pop() {
                current = self.open_death_blast(next);
            } else if let Some(parent) = self.projectiles.deaths.suspended.pop() {
                current = parent;
            } else {
                break;
            }
        }
        self.projectiles.deaths.active = false;
    }

    fn open_death_blast(&mut self, trigger: Trigger) -> Visit {
        let Trigger {
            unit,
            position,
            deck,
            payload,
        } = trigger;
        let round = Self::death_round(unit, position, deck, payload);
        let (x, y) = (unit.x, unit.y);
        let impact = self.open_impact(&round, x, y, false);
        if let Some((level, radius)) = payload.radiation {
            self.create_rad_site_256(x, y, level, radius);
        }
        let effects = payload.effects;
        let receivers = self.blast_receivers(&round, (x, y), false, effects);
        Visit {
            round,
            effects,
            impact,
            base: receivers.start,
            receivers,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::battle::{KIND_BASE, KIND_TANK, SIDE_ENEMY, SIDE_PLAYER, UnitAbilityBind};
    use crate::combat::debris::Blast;
    use alloc::vec;

    fn unit(id: u32, x: i32, y: i32) -> Unit {
        Unit {
            id,
            x,
            y,
            kind: KIND_TANK,
            side: SIDE_PLAYER,
            hp: 100,
        }
    }

    fn payload(damage: i32, radius: u16) -> CrashPayload {
        CrashPayload {
            blast: Blast {
                damage,
                spread_256: radius * 256,
                edge_1000: 1000,
                verses: [1000; 11],
                affects_allies: true,
                ..Default::default()
            },
            impact_id: 13,
            anim: [1; 16],
            ..Default::default()
        }
    }

    fn bind(b: &mut Battle, id: u32, explodes: bool) {
        assert!(b.configure_abilities(
            id,
            UnitAbilityBind {
                type_key: 1,
                explodes,
                ..Default::default()
            }
        ));
    }

    #[test]
    fn foundation_blast_uses_its_true_center_and_creates_one_radiation_site() {
        let plant = Unit {
            kind: KIND_BASE,
            ..unit(1, 1, 1)
        };
        let mut b = Battle::new(
            9,
            7,
            vec![plant, unit(2, 5, 3), unit(3, 8, 3)],
            vec![false; 63],
        );
        b.set_campaign(true);
        assert!(b.reserve_structure(1, 4, 4));
        bind(&mut b, 1, true);
        let mut p = payload(50, 3);
        p.radiation = Some((500, 768));
        b.bind_death_payloads(1, 0, [Some(p); 2]);
        b.detonate_power(
            SIDE_ENEMY,
            0,
            (1, 1),
            payload(150, 1).blast,
            WarheadEffects::default(),
        );
        assert_eq!(b.units[1].hp, 50);
        assert_eq!(b.units[2].hp, 100);
        assert_eq!(b.rad_site_level_at(3, 3), 500);
        assert_eq!(b.rad_site_level_at(1, 1), 0);
        assert_eq!(b.impacts().len(), 1);
        let hit = b.impacts()[0];
        assert_eq!((hit.from, hit.tx, hit.ty, hit.anim), (1, 3, 3, p.anim));
        assert_eq!(hit.effect.projectile_position.unwrap()[..2], [640, 640]);
        assert_eq!((hit.effect.profile, hit.effect.damage), (13, 50));
    }

    #[test]
    fn lethal_power_before_movement_keeps_the_detonation_and_wounds_for_one_tick() {
        let mut b = Battle::new(
            5,
            1,
            vec![unit(1, 0, 0), unit(2, 1, 0), unit(3, 4, 0)],
            vec![false; 5],
        );
        b.set_campaign(true);
        bind(&mut b, 1, true);
        b.bind_death_payloads(1, 0, [Some(payload(50, 1)); 2]);
        b.tick_with_environment(|b| {
            b.detonate_power(
                SIDE_ENEMY,
                0,
                (0, 0),
                payload(150, 1).blast,
                WarheadEffects::default(),
            );
        });
        assert!(b.impacts().iter().any(|s| s.from == 1));
        assert!(b.hits().iter().any(|s| s.from == 1 && s.to == 2));
        assert!(b.campaign_health_changes().iter().any(|v| v.0 == 2));
        b.tick();
        assert!(!b.impacts().iter().any(|s| s.from == 1));
    }

    #[test]
    fn guard_recognizes_an_exploding_enemy_without_chasing_its_dead_body() {
        use crate::battle::{CombatDamage, Order};
        for (source_side, can_reply, scatter) in [
            (SIDE_PLAYER, true, false),
            (SIDE_PLAYER, false, true),
            (SIDE_ENEMY, true, true),
        ] {
            let source = Unit {
                side: source_side,
                ..unit(1, 2, 4)
            };
            let guard = Unit {
                side: SIDE_ENEMY,
                ..unit(2, 4, 4)
            };
            let mut b = Battle::new(9, 9, vec![source, guard, unit(3, 8, 8)], vec![false; 81]);
            b.set_campaign(true);
            b.scenario_ground_guard(2, 26);
            b.set_combat_damage(CombatDamage {
                guard_retaliate: can_reply,
                ..Default::default()
            });
            bind(&mut b, 1, true);
            b.bind_death_payloads(1, 0, [Some(payload(20, 3)); 2]);
            b.detonate_power(
                SIDE_ENEMY,
                0,
                (2, 4),
                payload(150, 1).blast,
                WarheadEffects::default(),
            );
            assert_eq!(b.units[1].hp, 80);
            assert_eq!(b.retaliation_source(1, 1, source_side), None);
            assert_eq!(matches!(b.agents[1].order, Order::Move { .. }), scatter);
            if !scatter {
                assert_eq!(b.agents[1].order, Order::Idle);
                b.scatter_on_wound(1, 1, source_side);
                assert!(matches!(b.agents[1].order, Order::Move { .. }));
            }
        }
    }

    #[test]
    fn chain_reactions_resume_the_outer_blast_and_never_revisit_dead_units() {
        let units = (0..256).map(|x| unit(x as u32 + 1, x, 0)).collect();
        let mut b = Battle::new(256, 1, units, vec![false; 256]);
        b.set_campaign(true);
        for id in 1..=256 {
            bind(&mut b, id, true);
        }
        b.bind_death_payloads(1, 0, [Some(payload(100, 1)); 2]);
        b.detonate_power(
            SIDE_ENEMY,
            0,
            (0, 0),
            payload(150, 2).blast,
            WarheadEffects::default(),
        );
        assert!(b.units.iter().all(|u| u.hp <= 0));
        assert_eq!(b.impacts().len(), 256);
        assert!(
            b.impacts()
                .iter()
                .enumerate()
                .all(|(i, s)| s.from == i as u32 + 1)
        );
        assert_eq!(b.hits().len(), 256);
        assert!(b.projectiles.candidates.is_empty());
        assert!(b.projectiles.deaths.pending.is_empty());
        assert!(b.projectiles.deaths.suspended.is_empty());
    }

    #[test]
    fn suicide_is_a_self_hit_not_a_second_blast_on_the_aimed_cell() {
        let mut b = Battle::new(
            5,
            1,
            vec![unit(1, 1, 0), unit(2, 2, 0), unit(3, 4, 0)],
            vec![false; 5],
        );
        b.set_campaign(true);
        bind(&mut b, 1, false);
        bind(&mut b, 2, false);
        b.bind_death_payloads(1, 0, [Some(payload(150, 1)); 2]);
        b.agents[0].ballistics[0].suicide = true;
        b.agents[1].ballistics[1].suicide = true;
        b.suicide_release(0);
        assert!(b.units[0].hp <= 0 && b.units[1].hp <= 0);
        assert_eq!(b.units[2].hp, 100);
        assert_eq!(b.impacts().len(), 1);
        assert_eq!((b.impacts()[0].from, b.impacts()[0].tx), (1, 1));
        assert!(b.projectiles.flights.is_empty());
    }
}
