//! A launched passenger has one live roster entry and no ground occupancy.
//! The projectile owns its motion. The next object update resolves contact.

use super::{Battle, Flight};
use crate::battle::KIND_INFANTRY;

#[derive(Clone, Copy)]
pub(super) struct Landing {
    from: u32,
    host: u32,
    launched: u32,
    origin: (i32, i32),
    damage: i32,
    slot: u8,
    connected: bool,
}

impl Battle {
    /// Called both for weapon selection and again when committing queued fire.
    pub(in crate::battle) fn can_launch_parasite(&self, ai: usize, ti: usize, slot: u8) -> bool {
        if !self.agents[ai].ballistics[usize::from(slot)].limbo_launch {
            return true;
        }
        let source = self.stance_weapon_source(ai, slot);
        !self.warhead_effects(self.units[ai].id, source).parasite
            || (ai != ti && !self.units[ai].in_parasite_limbo() && self.parasite_target_ok(ti))
    }

    pub(super) fn boarding_contact(&mut self, flight: Flight, hit: bool) {
        // A proximity fuse can trigger over the launch-time aim point.
        // Boarding follows the original live host, never a cell occupant.
        let connected = hit
            && self.index_of(flight.to_id).is_some_and(|i| {
                let target = self.units[i];
                target.hp > 0 && !target.in_parasite_limbo() && target.kind == KIND_INFANTRY
            });
        let landing = Landing {
            from: flight.from_id,
            host: flight.to_id,
            launched: flight.missile.map_or_else(
                || flight.due_tick.saturating_sub(u32::from(flight.flight)),
                |m| m.launched,
            ),
            origin: (flight.from_x, flight.from_y),
            damage: flight.damage,
            slot: flight.slot,
            connected,
        };
        if connected {
            self.projectiles.landings.push(landing);
        } else {
            self.land_boarder(landing);
        }
    }

    pub(super) fn resolve_landings(&mut self) {
        if self.projectiles.landings.is_empty() {
            return;
        }
        self.ensure_occupancy();
        for i in 0..self.projectiles.landings.len() {
            self.land_boarder(self.projectiles.landings[i]);
        }
        self.projectiles.landings.clear();
    }

    /// The attacker is back on the ground, in the place of its victim, before
    /// anything the victim sets off goes off.
    fn land_boarder(&mut self, landing: Landing) {
        self.defer_death_chain(|b| b.place_boarder(landing));
    }

    fn place_boarder(&mut self, landing: Landing) {
        self.finish_boarding(landing.host, landing.launched);
        self.set_boarding_infantry(landing.from, false);
        let Some(ai) = self.index_of(landing.from) else {
            return;
        };
        let source = self.units[ai];
        if source.hp <= 0 || !source.in_parasite_limbo() {
            return;
        }
        let mut destination = landing.origin;
        let mut spot = self.unit_sub_cell(source.id);
        let mut deck = self.unit_on_bridge(source.id);
        let mut facing = None;
        let mut replaced = false;
        if landing.connected
            && let Some(ti) = self.index_of(landing.host)
            && self.units[ti].kind == KIND_INFANTRY
            && self.parasite_target_ok(ti)
        {
            let victim = self.units[ti];
            let target_deck = self.unit_on_bridge(victim.id);
            let target_spot = self.unit_sub_cell(victim.id);
            let target_facing = self.body_yaw32(victim.id);
            self.warhead_hit(ai, ti, landing.damage, landing.slot, None);
            if self.units[ti].hp <= 0 {
                self.occ_clear_unit_cells(ti);
                destination = (victim.x, victim.y);
                deck = target_deck;
                spot = target_spot;
                facing = target_facing;
                replaced = true;
            }
        }
        // A lost lock returns to the release site. Never displace another
        // occupant or search for an unrelated host at the impact coordinate.
        let (x, y) = destination;
        let Some(cell) = self.cell_index(x, y) else {
            self.units[ai].hp = 0;
            return;
        };
        if !replaced && !self.passable_for(x, y, source.id) {
            self.units[ai].hp = 0;
            return;
        }
        self.write_bridge_flag(ai, deck);
        if source.kind == KIND_INFANTRY && self.infantry_claim_at(source.id, x, y, spot).is_none() {
            self.units[ai].hp = 0;
            return;
        }
        (self.units[ai].x, self.units[ai].y) = destination;
        let mode = self.unit_occ_mode(ai);
        if deck && self.high_deck_at(cell) {
            let lane = self.deck_traffic.entry(cell).or_default();
            if lane.id == 0 {
                lane.id = source.id;
            }
        } else if self.layer_mark(cell, mode) == 0 {
            self.set_layer_mark(cell, mode, ai as u32 + 1);
        }
        if let Some(yaw) = facing {
            self.set_landed_heading(ai, yaw);
        }
        self.agents[ai].reentered = core::num::NonZeroU32::new(self.tick);
        self.invalidate_targeting_index();
        if replaced {
            self.on_cell_entered(ai, landing.origin, destination);
            self.pickup_on_landing(ai);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::battle::{
        Ballistics, SIDE_ENEMY, SIDE_PLAYER, StatusBind, TARGETS_GROUND, Unit, UnitSpec,
        WarheadEffects,
    };
    use alloc::vec;

    fn pair() -> Battle {
        let mut battle = Battle::new(
            7,
            5,
            vec![
                Unit {
                    id: 1,
                    side: SIDE_PLAYER,
                    kind: KIND_INFANTRY,
                    hp: 100,
                    x: 2,
                    y: 2,
                },
                Unit {
                    id: 2,
                    side: SIDE_ENEMY,
                    kind: KIND_INFANTRY,
                    hp: 125,
                    x: 3,
                    y: 2,
                },
            ],
            vec![false; 35],
        );
        assert!(battle.configure_catalog_unit(
            1,
            Some(42),
            UnitSpec {
                max_hp: 100,
                targets: TARGETS_GROUND,
                range_256: 384,
                damage: 30,
                rof: 30,
                speed: 0,
                armor: 0,
                verses: [1000; 11],
                secondary: None,
            }
        ));
        assert!(battle.configure_status(
            1,
            StatusBind {
                drainable: true,
                organic: true,
                ..Default::default()
            }
        ));
        assert!(battle.configure_ballistics(
            1,
            Ballistics {
                limbo_launch: true,
                style: 2,
                speed_256: 76,
                turn: 8,
                arm: 2,
                acceleration_q8: 768,
                ..Ballistics::default()
            },
            Ballistics::default()
        ));
        assert!(battle.configure_warhead(
            1,
            0,
            WarheadEffects {
                parasite: true,
                infantry_death: 1,
                ..WarheadEffects::default()
            }
        ));
        battle.ensure_occupancy();
        for (id, x) in [(1, 2), (2, 3)] {
            battle.infantry_release_at(id, x, 2);
            assert_eq!(battle.infantry_claim_at(id, x, 2, Some(2)), Some(2));
        }
        battle
    }

    fn launch(battle: &mut Battle) {
        battle.collect_shot(0, 2, 3, 2);
        assert!(battle.fire_shot(0, 0, 1));
    }

    fn step(battle: &mut Battle) {
        battle.tick += 1;
        battle.tick_status();
        battle.advance_projectiles();
        battle.visit_projectiles(0);
    }

    #[test]
    fn boarding_uses_guided_motion_then_replaces_the_victim_on_the_next_update() {
        let mut battle = pair();
        for (id, raw) in [(1, 64), (2, 192)] {
            assert!(battle.configure_body_turn(id, 0));
            assert!(battle.seed_body_yaw(id, raw));
        }
        let inherited = battle.body_yaw32(2).unwrap();
        assert_ne!(battle.body_yaw32(1), Some(inherited));
        let origin = battle.surface_position_at(0).0;
        launch(&mut battle);
        assert_eq!(battle.boarding_infantry_type(1, SIDE_PLAYER), Some(42));
        assert_eq!(battle.boarding_infantry_type(1, SIDE_ENEMY), None);
        assert_eq!(battle.layer_mark(16, crate::battle::MOBILITY_LAND), 0);
        for travel in [4, 11, 21, 34, 50, 69, 91, 116, 144, 175] {
            let sample = battle.missile_samples().next().unwrap();
            assert_eq!(sample.position, [origin[0] + travel, origin[1], origin[2]]);
            assert!(battle.units[0].in_parasite_limbo());
            assert_eq!(battle.units[1].hp, 125);
            step(&mut battle);
        }
        assert_eq!(battle.missile_samples().count(), 0);
        assert!(battle.units[0].in_parasite_limbo());
        assert_eq!(battle.units[1].hp, 125);
        step(&mut battle);
        assert_eq!(battle.units[1].hp, 0);
        assert_eq!((battle.units[0].x, battle.units[0].y), (3, 2));
        assert_eq!(battle.layer_mark(17, crate::battle::MOBILITY_LAND), 1);
        assert_eq!(battle.unit_sub_cell(1), Some(2));
        assert_eq!(battle.boarding_infantry_type(1, SIDE_PLAYER), None);
        assert!(!battle.is_infested(2));
        assert_eq!(battle.infantry_body_yaw32(1), Some(inherited));
        assert_eq!(battle.scripted_body_yaw32(1), None);
        step(&mut battle);
        assert_eq!(battle.infantry_body_yaw32(1), Some(inherited));
        battle.note_turret_body_step(0, 1, 0);
        assert_eq!(battle.infantry_body_yaw32(1), None);
        assert_ne!(battle.body_yaw32(1), Some(inherited));
    }

    #[test]
    fn the_attacker_stands_in_the_blast_its_victim_sets_off() {
        use crate::battle::{CombatDamage, CrashPayload, UnitAbilityBind};
        let mut battle = pair();
        battle.set_combat_damage(CombatDamage {
            ivan_damage: 450,
            ..Default::default()
        });
        let effects = WarheadEffects {
            ivan_bomb: true,
            ..Default::default()
        };
        battle.bind_death_payloads(
            1,
            0,
            [Some(CrashPayload {
                effects,
                ..Default::default()
            }); 2],
        );
        let bind = UnitAbilityBind {
            type_key: 1,
            explodes: true,
            ..Default::default()
        };
        assert!(battle.configure_abilities(2, bind));
        launch(&mut battle);
        for _ in 0..11 {
            assert!(battle.units[0].hp > 0);
            step(&mut battle);
        }
        assert!(battle.units.iter().all(|u| u.hp <= 0));
        assert_eq!((battle.units[0].x, battle.units[0].y), (3, 2));
        assert_eq!(battle.impacts().len(), 1);
    }

    #[test]
    fn boarding_respects_immunity_and_prevents_a_second_reservation() {
        let mut battle = pair();
        assert!(battle.configure_status(
            2,
            StatusBind {
                parasiteable: false,
                drainable: true,
                organic: true,
                ..Default::default()
            }
        ));
        assert!(!battle.can_launch_parasite(0, 1, 0));
        assert!(!battle.warhead_hit(0, 1, 30, 0, None).applied_special);
        assert_eq!(battle.units[1].hp, 125);
        assert!(battle.configure_status(
            2,
            StatusBind {
                drainable: true,
                organic: true,
                ..Default::default()
            }
        ));
        assert!(battle.can_launch_parasite(0, 1, 0));
        assert!(battle.status_parasite_boarding(2, true));
        assert!(!battle.can_launch_parasite(0, 1, 0));
        for _ in 1..20 {
            step(&mut battle);
        }
        assert!(!battle.can_launch_parasite(0, 1, 0));
        step(&mut battle);
        assert!(battle.can_launch_parasite(0, 1, 0));
        assert!(battle.status_parasite_boarding(2, true));
        battle.finish_boarding(2, 0);
        assert!(!battle.can_launch_parasite(0, 1, 0));
    }

    #[test]
    fn boarding_follows_the_live_host_and_rechecks_immunity_after_contact() {
        let mut battle = pair();
        launch(&mut battle);
        for _ in 0..9 {
            step(&mut battle);
        }
        battle.occ_clear_unit_cells(1);
        battle.units[1].x = 4;
        assert_eq!(battle.infantry_claim_at(2, 4, 2, Some(3)), Some(3));
        battle.set_layer_mark(18, crate::battle::MOBILITY_LAND, 2);
        step(&mut battle);
        step(&mut battle);
        assert_eq!(battle.units[1].hp, 0);
        assert_eq!(battle.units[0].x, 4);
        assert_eq!(battle.unit_sub_cell(1), Some(3));

        let mut protected = pair();
        launch(&mut protected);
        for _ in 0..10 {
            step(&mut protected);
        }
        assert!(protected.status_set_invulnerable(2, 30));
        step(&mut protected);
        assert_eq!(protected.units[1].hp, 125);
        assert_eq!((protected.units[0].x, protected.units[0].y), (2, 2));
        assert!(!protected.is_infested(2));
    }

    #[test]
    fn boarding_lost_host_restores_release_occupancy_without_a_second_kill() {
        let mut battle = pair();
        launch(&mut battle);
        battle.units[1].hp = 0;
        for _ in 0..20 {
            step(&mut battle);
            if !battle.units[0].in_parasite_limbo() {
                break;
            }
        }
        assert_eq!((battle.units[0].x, battle.units[0].y), (2, 2));
        assert_eq!(battle.layer_mark(16, crate::battle::MOBILITY_LAND), 1);
        assert_eq!(battle.units[0].hp, 100);
        assert!(!battle.is_infested(2));
    }
}
