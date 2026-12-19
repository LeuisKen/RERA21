//! Local skirmish win/loss for explicit multi-seat matches.
//! Not used for campaign / legacy 0/1.

use std::collections::HashMap;

use rera21_sim::battle::{Battle, KIND_BASE, SIDE_PLAYER};

use super::{Rules, SkirmishSeat, Techno, UnitMeta};

/// Highest skirmish owner side (computer seat 160 → side 162).
const SKIRMISH_SIDE_MAX: u8 = 162;
const SIDE_SLOTS: usize = (SKIRMISH_SIDE_MAX as usize) + 1;
/// One game-second in logic ticks; settlement cadence matches this.
const SETTLE_INTERVAL: u32 = 15;

#[derive(Clone, Copy, Default)]
struct SideLife {
    /// Normal: living, non-insignificant, not in transport.
    normal: bool,
    /// Short: living non-insignificant non-TickTank building, or any BaseUnit.
    short: bool,
}

/// Per-match skirmish settlement state (seat order + sticky defeats).
pub(super) struct Settlement {
    seats: Vec<SkirmishSeat>,
    short_game: bool,
    defeated: [bool; SIDE_SLOTS],
}

impl Default for Settlement {
    fn default() -> Self {
        Self::new(&[], false)
    }
}

impl Settlement {
    pub(super) fn new(seats: &[SkirmishSeat], short_game: bool) -> Self {
        Self {
            seats: seats.to_vec(),
            short_game,
            defeated: [false; SIDE_SLOTS],
        }
    }

    /// Called at the start of each logic step; internally gated to tick 0 and every 15 ticks.
    pub(super) fn check(
        &mut self,
        b: &mut Battle,
        rules: Option<&Rules>,
        meta: &HashMap<u32, UnitMeta>,
    ) {
        if self.seats.is_empty() || !b.skirmish_configured() || b.winner().is_some() {
            return;
        }
        let tick = b.tick_count();
        if tick != 0 && tick % SETTLE_INTERVAL != 0 {
            return;
        }

        // One forward pass: first life scan, then each seat once. After a wipe,
        // rescan only feeds later seats — never restart to rejudge earlier ones.
        let mut life = scan_life(b, rules, meta);
        let mut i = 0;
        while i < self.seats.len() {
            let side = self.seats[i].side;
            i += 1;
            if self.defeated(side) {
                continue;
            }
            if side_alive(&life, side, self.short_game) {
                continue;
            }
            self.mark_defeated(side);
            let neutrals = neutral_buildings_for(b, rules, meta, side);
            b.eliminate_skirmish_owner(side, &neutrals);
            life = scan_life(b, rules, meta);
        }

        if !self.should_end(b) {
            return;
        }
        let result = self.end_result(b);
        // TODO(compat): score-page vs end-dialog presentation differ; settle result
        // only here until a dedicated UI/score path replaces the shared finish code.
        b.finish_skirmish(result);
    }

    pub(super) fn defeated(&self, side: u8) -> bool {
        (side as usize) < SIDE_SLOTS && self.defeated[side as usize]
    }

    fn mark_defeated(&mut self, side: u8) {
        if (side as usize) < SIDE_SLOTS {
            self.defeated[side as usize] = true;
        }
    }

    /// Local solo: player defeat ends immediately; also end when no living human
    /// still participates in a hostile pair among undefeated seats.
    fn should_end(&self, b: &Battle) -> bool {
        if self.defeated(SIDE_PLAYER) {
            return true;
        }
        for seat in &self.seats {
            if seat.cpu != 0 || self.defeated(seat.side) {
                continue;
            }
            for other in &self.seats {
                if self.defeated(other.side) {
                    continue;
                }
                if b.hostile(seat.side, other.side) {
                    return false;
                }
            }
        }
        true
    }

    /// Dialog result: 0 if the local player is not defeated or still has an undefeated ally.
    fn end_result(&self, b: &Battle) -> u8 {
        if !self.defeated(SIDE_PLAYER) {
            return 0;
        }
        let ally_lives = self.seats.iter().any(|s| {
            s.side != SIDE_PLAYER && !self.defeated(s.side) && b.allied(SIDE_PLAYER, s.side)
        });
        if ally_lives { 0 } else { 1 }
    }
}

fn side_alive(life: &[SideLife], side: u8, short_game: bool) -> bool {
    let Some(slot) = life.get(side as usize) else {
        return false;
    };
    if short_game { slot.short } else { slot.normal }
}

/// One pass over on-map units plus limbo passengers; O(units), not seats×units.
fn scan_life(
    b: &Battle,
    rules: Option<&Rules>,
    meta: &HashMap<u32, UnitMeta>,
) -> [SideLife; SIDE_SLOTS] {
    let mut life = [SideLife::default(); SIDE_SLOTS];
    for u in b.units() {
        if u.hp <= 0 || (u.side as usize) >= SIDE_SLOTS {
            continue;
        }
        // Roster units are on-map (not limbo cargo).
        apply_unit(&mut life[u.side as usize], u.id, u.kind, false, rules, meta);
    }
    for (_carrier, u) in b.passengers() {
        if u.hp <= 0 || (u.side as usize) >= SIDE_SLOTS {
            continue;
        }
        apply_unit(&mut life[u.side as usize], u.id, u.kind, true, rules, meta);
    }
    life
}

fn apply_unit(
    slot: &mut SideLife,
    id: u32,
    kind: u8,
    in_transport: bool,
    rules: Option<&Rules>,
    meta: &HashMap<u32, UnitMeta>,
) {
    let techno = techno_of(rules, meta, id);
    // Never treat ignore_auto as insignificant.
    let insignificant = techno.is_some_and(|t| t.insignificant);
    let tick_tank = techno.is_some_and(|t| t.tick_tank);
    let type_id = meta.get(&id).and_then(|m| m.type_id.as_deref());
    let base_unit = type_id.is_some_and(|tid| is_base_unit(rules, tid));

    if !insignificant && !in_transport {
        slot.normal = true;
    }
    if kind == KIND_BASE && !insignificant && !tick_tank {
        slot.short = true;
    }
    // Short-game BaseUnit: counts even while carried or marked insignificant.
    if base_unit {
        slot.short = true;
    }
}

fn techno_of<'a>(
    rules: Option<&'a Rules>,
    meta: &HashMap<u32, UnitMeta>,
    id: u32,
) -> Option<&'a Techno> {
    let type_id = meta.get(&id)?.type_id.as_deref()?;
    rules?.get(type_id)
}

fn is_base_unit(rules: Option<&Rules>, type_id: &str) -> bool {
    rules.is_some_and(|r| {
        r.base_units
            .iter()
            .any(|id| id.eq_ignore_ascii_case(type_id))
    })
}

/// Own buildings that become neutral on wipe: Wall, or Returnable+NeedsEngineer+!CanBeOccupied.
fn neutral_buildings_for(
    b: &Battle,
    rules: Option<&Rules>,
    meta: &HashMap<u32, UnitMeta>,
    side: u8,
) -> Vec<u32> {
    let mut out = Vec::new();
    for u in b.units() {
        if u.hp <= 0 || u.side != side || u.kind != KIND_BASE {
            continue;
        }
        let Some(t) = techno_of(rules, meta, u.id) else {
            continue;
        };
        if t.wall || (t.returnable && t.needs_engineer && !t.can_be_occupied) {
            out.push(u.id);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rules::Sections;
    use rera21_sim::battle::{KIND_INFANTRY, KIND_TANK, Unit, default_hp};
    use std::collections::BTreeMap;

    fn sections(entries: &[(&str, &[(&str, &str)])]) -> Sections {
        let mut map = BTreeMap::new();
        for &(name, pairs) in entries {
            map.insert(
                name.to_string(),
                pairs
                    .iter()
                    .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                    .collect(),
            );
        }
        map
    }

    fn settle_rules() -> Rules {
        Rules::new(&sections(&[
            ("General", &[("BaseUnit", "AMCV,SMCV,PCV")]),
            ("InfantryTypes", &[("0", "E1"), ("1", "DOG")]),
            ("VehicleTypes", &[("0", "AMCV"), ("1", "MTNK")]),
            (
                "BuildingTypes",
                &[
                    ("0", "GACNST"),
                    ("1", "GAPILL"),
                    ("2", "GAWALL"),
                    ("3", "GAROIL"),
                    ("4", "TICKB"),
                ],
            ),
            ("E1", &[("Strength", "100")]),
            ("DOG", &[("Strength", "50"), ("Insignificant", "yes")]),
            ("AMCV", &[("Strength", "1000")]),
            ("MTNK", &[("Strength", "300"), ("Insignificant", "yes")]),
            (
                "GACNST",
                &[
                    ("Strength", "1000"),
                    ("ConstructionYard", "yes"),
                    ("Factory", "BuildingType"),
                ],
            ),
            ("GAPILL", &[("Strength", "400"), ("CanBeOccupied", "yes")]),
            ("GAWALL", &[("Strength", "100"), ("Wall", "yes")]),
            (
                "GAROIL",
                &[
                    ("Strength", "800"),
                    ("Returnable", "yes"),
                    ("NeedsEngineer", "yes"),
                ],
            ),
            ("TICKB", &[("Strength", "800"), ("TickTank", "yes")]),
        ]))
    }

    fn open(w: i32, h: i32) -> Vec<bool> {
        vec![false; (w * h) as usize]
    }

    fn u(id: u32, side: u8, kind: u8, x: i32, y: i32, hp: i32) -> Unit {
        Unit {
            id,
            side,
            kind,
            x,
            y,
            hp,
        }
    }

    fn meta(pairs: &[(u32, &str)]) -> HashMap<u32, UnitMeta> {
        pairs
            .iter()
            .map(|&(id, tid)| {
                (
                    id,
                    UnitMeta {
                        type_id: Some(tid.to_string()),
                        max_hp: None,
                        sight: None,
                    },
                )
            })
            .collect()
    }

    fn seat(side: u8, team: u8, cpu: u8) -> SkirmishSeat {
        SkirmishSeat { side, team, cpu }
    }

    fn managed(units: Vec<Unit>, seats: &[(u8, u8)]) -> Battle {
        let mut b = Battle::new(16, 16, units, open(16, 16));
        assert!(b.set_skirmish_teams(seats));
        b.manage_skirmish_end();
        assert!(b.winner().is_none());
        b
    }

    #[test]
    fn normal_vs_short_diverge_on_tick_tank_and_base_unit() {
        let rules = settle_rules();
        // Player keeps a real construction yard so short-game self-survival holds
        // while enemy TickTank / insignificant BaseUnit diverge.
        let units = vec![
            u(1, 0, KIND_BASE, 0, 0, default_hp(KIND_BASE)),
            u(2, 1, KIND_BASE, 8, 0, default_hp(KIND_BASE)),
        ];
        let m = meta(&[(1, "GACNST"), (2, "TICKB")]);
        let seats = [seat(0, 0, 0), seat(1, 0, 2)];

        let mut normal_b = managed(units.clone(), &[(0, 0), (1, 0)]);
        let mut normal = Settlement::new(&seats, false);
        normal.check(&mut normal_b, Some(&rules), &m);
        assert!(!normal.defeated(0), "player yard keeps self alive");
        assert!(!normal.defeated(1), "normal keeps TickTank building");
        assert!(normal_b.winner().is_none());

        let mut short_b = managed(units, &[(0, 0), (1, 0)]);
        let mut short = Settlement::new(&seats, true);
        short.check(&mut short_b, Some(&rules), &m);
        assert!(!short.defeated(0), "player yard keeps self alive in short");
        assert!(short.defeated(1), "short drops TickTank-only side");
        assert_eq!(short_b.winner(), Some(SIDE_PLAYER));

        // Insignificant AMCV: normal dead, short alive via BaseUnit.
        let base_units = vec![
            u(1, 0, KIND_BASE, 0, 0, default_hp(KIND_BASE)),
            u(2, 1, KIND_TANK, 8, 0, default_hp(KIND_TANK)),
        ];
        let insig_rules = Rules::new(&sections(&[
            ("General", &[("BaseUnit", "AMCV")]),
            ("BuildingTypes", &[("0", "GACNST")]),
            ("VehicleTypes", &[("0", "AMCV")]),
            (
                "GACNST",
                &[
                    ("Strength", "1000"),
                    ("ConstructionYard", "yes"),
                    ("Factory", "BuildingType"),
                ],
            ),
            ("AMCV", &[("Strength", "1000"), ("Insignificant", "yes")]),
        ]));
        let bm = meta(&[(1, "GACNST"), (2, "AMCV")]);
        let mut n2 = managed(base_units.clone(), &[(0, 0), (1, 0)]);
        let mut sn = Settlement::new(&seats, false);
        sn.check(&mut n2, Some(&insig_rules), &bm);
        assert!(!sn.defeated(0), "player yard keeps self alive");
        assert!(sn.defeated(1), "normal ignores insignificant BaseUnit");

        let mut s2 = managed(base_units, &[(0, 0), (1, 0)]);
        let mut ss = Settlement::new(&seats, true);
        ss.check(&mut s2, Some(&insig_rules), &bm);
        assert!(!ss.defeated(0), "player yard keeps self alive in short");
        assert!(!ss.defeated(1), "short keeps insignificant BaseUnit");
        assert!(s2.winner().is_none());
    }

    #[test]
    fn per_seat_wipe_order_and_sticky_defeat() {
        let rules = settle_rules();
        let units = vec![
            u(1, 0, KIND_INFANTRY, 0, 0, default_hp(KIND_INFANTRY)),
            u(2, 1, KIND_INFANTRY, 4, 0, 0), // already dead
            u(4, 4, KIND_INFANTRY, 8, 0, 0), // already dead
        ];
        let m = meta(&[(1, "E1"), (2, "E1"), (4, "E1")]);
        let seats = [seat(0, 0, 0), seat(1, 0, 2), seat(4, 0, 2)];
        let mut b = managed(units, &[(0, 0), (1, 0), (4, 0)]);
        let mut s = Settlement::new(&seats, false);
        s.check(&mut b, Some(&rules), &m);
        assert!(s.defeated(1));
        assert!(s.defeated(4));
        assert!(!s.defeated(0));
        assert_eq!(b.winner(), Some(SIDE_PLAYER));
        // Sticky: second check must not revive.
        s.check(&mut b, Some(&rules), &m);
        assert!(s.defeated(1) && s.defeated(4));
        assert_eq!(b.winner(), Some(SIDE_PLAYER));
    }

    #[test]
    fn ally_alive_player_defeat_still_ends_with_result_zero() {
        let rules = settle_rules();
        let units = vec![
            u(1, 0, KIND_INFANTRY, 0, 0, 0), // player dead
            u(2, 1, KIND_INFANTRY, 2, 0, default_hp(KIND_INFANTRY)), // ally
            u(4, 4, KIND_INFANTRY, 8, 0, default_hp(KIND_INFANTRY)), // foe
        ];
        let m = meta(&[(1, "E1"), (2, "E1"), (4, "E1")]);
        let seats = [seat(0, 1, 0), seat(1, 1, 2), seat(4, 0, 2)];
        let mut b = managed(units, &[(0, 1), (1, 1), (4, 0)]);
        let mut s = Settlement::new(&seats, false);
        s.check(&mut b, Some(&rules), &m);
        assert!(s.defeated(0), "player marked defeated");
        assert!(!s.defeated(1), "ally still alive");
        assert!(!s.defeated(4));
        // Solo rule: player defeat ends even with living ally; dialog result stays 0.
        assert_eq!(b.winner(), Some(SIDE_PLAYER));
        assert!(s.defeated(0));
    }

    #[test]
    fn simultaneous_wipe_yields_loss_result() {
        let rules = settle_rules();
        let units = vec![
            u(1, 0, KIND_INFANTRY, 0, 0, 0),
            u(2, 1, KIND_INFANTRY, 4, 0, 0),
        ];
        let m = meta(&[(1, "E1"), (2, "E1")]);
        let seats = [seat(0, 0, 0), seat(1, 0, 2)];
        let mut b = managed(units, &[(0, 0), (1, 0)]);
        let mut s = Settlement::new(&seats, false);
        s.check(&mut b, Some(&rules), &m);
        assert!(s.defeated(0) && s.defeated(1));
        assert_eq!(b.winner(), Some(1), "no living ally → result 1");
    }

    #[test]
    fn tick_zero_and_fifteen_gates() {
        let rules = settle_rules();
        let units = vec![
            u(1, 0, KIND_INFANTRY, 0, 0, default_hp(KIND_INFANTRY)),
            u(2, 1, KIND_INFANTRY, 8, 0, 0),
        ];
        let m = meta(&[(1, "E1"), (2, "E1")]);
        let seats = [seat(0, 0, 0), seat(1, 0, 2)];

        // First tick settles immediately.
        let mut b0 = managed(units.clone(), &[(0, 0), (1, 0)]);
        let mut s0 = Settlement::new(&seats, false);
        s0.check(&mut b0, Some(&rules), &m);
        assert!(s0.defeated(1));
        assert_eq!(b0.winner(), Some(SIDE_PLAYER));

        // Off-cadence: skip tick-0 check, advance to 7, must not settle yet.
        let mut b = managed(units, &[(0, 0), (1, 0)]);
        let mut s = Settlement::new(&seats, false);
        for _ in 0..7 {
            b.tick();
        }
        assert_eq!(b.tick_count(), 7);
        s.check(&mut b, Some(&rules), &m);
        assert!(!s.defeated(1), "tick 7 is off cadence");
        assert!(b.winner().is_none());

        while b.tick_count() < 15 {
            b.tick();
        }
        assert_eq!(b.tick_count(), 15);
        s.check(&mut b, Some(&rules), &m);
        assert!(s.defeated(1), "tick 15 settles");
        assert_eq!(b.winner(), Some(SIDE_PLAYER));
    }

    #[test]
    fn unconfigured_and_empty_settlement_are_noops() {
        let rules = settle_rules();
        let units = vec![
            u(1, 0, KIND_INFANTRY, 0, 0, default_hp(KIND_INFANTRY)),
            u(2, 1, KIND_INFANTRY, 4, 0, default_hp(KIND_INFANTRY)),
        ];
        let m = meta(&[(1, "E1"), (2, "E1")]);
        let mut b = Battle::new(8, 8, units, open(8, 8));
        assert!(b.winner().is_none());
        // Legacy unconfigured: settlement must not intervene.
        let mut s = Settlement::new(&[seat(0, 0, 0), seat(1, 0, 2)], false);
        s.check(&mut b, Some(&rules), &m);
        assert!(!s.defeated(1));
        assert!(b.winner().is_none());

        let mut empty = Settlement::default();
        empty.check(&mut b, Some(&rules), &m);
        assert!(empty.seats.is_empty());
        assert!(b.winner().is_none());
    }

    #[test]
    fn default_matches_new_empty_and_cargo_skipped_for_normal() {
        let d = Settlement::default();
        assert!(d.seats.is_empty());
        assert!(!d.short_game);
        assert!(!d.defeated(0) && !d.defeated(SKIRMISH_SIDE_MAX));
        assert!(!d.defeated(255), "side past SIDE_SLOTS is not defeated");

        let rules = settle_rules();
        // Player keeps only insignificant MTNK + boarded E1 → normal treats cargo as absent.
        let mut b = managed(
            vec![
                u(1, 0, KIND_INFANTRY, 0, 0, default_hp(KIND_INFANTRY)),
                u(2, 0, KIND_TANK, 1, 0, default_hp(KIND_TANK)),
                u(3, 1, KIND_INFANTRY, 8, 0, default_hp(KIND_INFANTRY)),
            ],
            &[(0, 0), (1, 0)],
        );
        assert!(b.board(&[(1, 1)], 2, 5, 1));
        assert!(b.passengers().any(|(c, u)| c == 2 && u.id == 1));
        let m = meta(&[(1, "E1"), (2, "MTNK"), (3, "E1")]);
        let seats = [seat(0, 0, 0), seat(1, 0, 2)];
        let mut s = Settlement::new(&seats, false);
        s.check(&mut b, Some(&rules), &m);
        assert!(s.defeated(0), "cargo-only + insignificant carrier → defeat");
        assert!(!s.defeated(1));
        assert_eq!(b.winner(), Some(1));
    }

    #[test]
    fn neutral_list_walls_and_returnable_engineer_buildings() {
        // Insignificant wall/oil so the owner fails survival, but wipe still neutrals them.
        let wipe_rules = Rules::new(&sections(&[
            ("InfantryTypes", &[("0", "E1")]),
            (
                "BuildingTypes",
                &[("0", "GAWALL"), ("1", "GAROIL"), ("2", "GAPILL")],
            ),
            ("E1", &[("Strength", "100")]),
            (
                "GAWALL",
                &[
                    ("Strength", "100"),
                    ("Wall", "yes"),
                    ("Insignificant", "yes"),
                ],
            ),
            (
                "GAROIL",
                &[
                    ("Strength", "800"),
                    ("Returnable", "yes"),
                    ("NeedsEngineer", "yes"),
                    ("Insignificant", "yes"),
                ],
            ),
            (
                "GAPILL",
                &[
                    ("Strength", "400"),
                    ("CanBeOccupied", "yes"),
                    ("Insignificant", "yes"),
                ],
            ),
        ]));
        let units = vec![
            u(1, 0, KIND_INFANTRY, 0, 0, default_hp(KIND_INFANTRY)),
            u(2, 1, KIND_BASE, 4, 0, default_hp(KIND_BASE)),
            u(3, 1, KIND_BASE, 6, 0, default_hp(KIND_BASE)),
            u(4, 1, KIND_BASE, 8, 0, default_hp(KIND_BASE)),
            u(5, 1, KIND_INFANTRY, 10, 0, 0),
        ];
        let m = meta(&[
            (1, "E1"),
            (2, "GAWALL"),
            (3, "GAROIL"),
            (4, "GAPILL"),
            (5, "E1"),
        ]);
        let seats = [seat(0, 0, 0), seat(1, 0, 2)];
        let mut b = managed(units, &[(0, 0), (1, 0)]);
        let mut s = Settlement::new(&seats, false);
        s.check(&mut b, Some(&wipe_rules), &m);
        assert!(s.defeated(1));
        assert_eq!(
            b.units().iter().find(|x| x.id == 2).map(|x| x.side),
            Some(3),
            "wall → neutral"
        );
        assert_eq!(
            b.units().iter().find(|x| x.id == 3).map(|x| x.side),
            Some(3),
            "returnable engineer → neutral"
        );
        assert!(
            b.units().iter().all(|x| x.id != 4),
            "CanBeOccupied building is destroyed, not neutralized"
        );
    }
}
