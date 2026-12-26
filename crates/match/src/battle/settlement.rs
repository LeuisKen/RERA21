//! Local skirmish win/loss for explicit multi-seat matches.
//! Not used for campaign / legacy 0/1.
//!
//! Owns wipe cadence, sticky defeats, and player lifecycle entry points
//! (resign / drop / observe / reconnect / stalemate). Seat `side` and `team`
//! stay independent — team is never used as a side alias.

#[path = "players.rs"]
mod players;

pub use players::{ExitKind, LifeEvent};
pub(super) use players::{
    Players, RedistributePlan, STALEMATE_GRACE_TICKS, SeatLife, StalemateClock,
};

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

/// A decision is final, but its announcement still belongs to live simulation.
struct Decision {
    result: u8,
    at: u32,
    defeated: Vec<u8>,
}

/// Per-match skirmish settlement state (seat order + sticky defeats + lifecycle).
pub(super) struct Settlement {
    seats: Vec<SkirmishSeat>,
    short_game: bool,
    defeated: [bool; SIDE_SLOTS],
    players: Players,
    savour_ticks: u32,
    decision: Option<Decision>,
}

impl Default for Settlement {
    fn default() -> Self {
        Self::new(&[], false)
    }
}

impl Settlement {
    pub(super) fn new(seats: &[SkirmishSeat], short_game: bool) -> Self {
        let roster: Vec<(u8, u8, u8)> = seats.iter().map(|s| (s.side, s.team, s.cpu)).collect();
        Self {
            seats: seats.to_vec(),
            short_game,
            defeated: [false; SIDE_SLOTS],
            players: Players::from_seats(&roster, false, true),
            savour_ticks: 0,
            decision: None,
        }
    }

    /// MP dialog flags for locked-ally asset handoff (`MustAlly` && !`AllyChangeAllowed`).
    pub(super) fn set_mp_dialog(&mut self, must_ally: bool, ally_change_allowed: bool) {
        self.players.set_mp_dialog(must_ally, ally_change_allowed);
    }

    pub(super) fn players(&self) -> &Players {
        &self.players
    }

    pub(super) fn players_mut(&mut self) -> &mut Players {
        &mut self.players
    }

    pub(super) fn set_savour_delay(&mut self, ticks: u32) {
        self.savour_ticks = ticks;
    }

    pub(super) fn savour_delay(&self) -> u32 {
        self.savour_ticks
    }

    pub(super) fn announcement(&self) -> Option<u8> {
        self.decision.as_ref().map(|d| d.result)
    }

    pub(super) fn announced_defeats(&self) -> &[u8] {
        self.decision
            .as_ref()
            .map_or(&[], |d| d.defeated.as_slice())
    }

    /// Test the real turn counter after each complete step, including in a
    /// fast-forward batch. Rendering and polling cannot shorten the delay.
    pub(super) fn complete_if_due(&mut self, b: &mut Battle) {
        if self
            .decision
            .as_ref()
            .is_some_and(|d| b.tick_count().wrapping_sub(d.at) >= self.savour_ticks)
        {
            self.finish(b);
        }
    }

    /// Called at the start of each logic step.
    /// Stalemate advances every tick; wipe scan runs on tick 0 / every 15 ticks
    /// (or immediately when stalemate force-defeat is armed).
    pub(super) fn check(
        &mut self,
        b: &mut Battle,
        rules: Option<&Rules>,
        meta: &HashMap<u32, UnitMeta>,
    ) {
        if self.seats.is_empty() || !b.skirmish_configured() || b.winner().is_some() {
            return;
        }

        if self.decision.is_some() {
            return;
        }

        // Sync local player credits into the lifecycle ledger each step.
        // AI purses are mirrored by the session (`sync_side_funds`) before / after economy.
        self.players.set_credits(SIDE_PLAYER, b.credits());
        // Baseline NotifyTick order: countdown / warn first, then credit+factory clears.
        self.players.tick_stalemate();
        let factories = factory_owners(b, rules, meta, &self.seats);
        for seat in &self.seats {
            let side = seat.side;
            let credits = self.players.seat(side).credits;
            let has_factory = factories.get(usize::from(side)).copied().unwrap_or(false);
            self.players
                .stalemate_mut()
                .note_factory_credit(side, credits, has_factory);
        }

        let tick = b.tick_count();
        let force = self.players.stalemate().force_defeat_now();
        if !force && tick != 0 && tick % SETTLE_INTERVAL != 0 {
            return;
        }

        // One forward pass: first life scan, then each seat once. After a wipe,
        // rescan only feeds later seats — never restart to rejudge earlier ones.
        let mut life = scan_life(b, rules, meta);
        let mut defeated = Vec::new();
        let mut i = 0;
        while i < self.seats.len() {
            let side = self.seats[i].side;
            i += 1;
            if self.defeated(side) {
                continue;
            }
            let alive = !force && side_alive(&life, side, self.short_game);
            if alive {
                continue;
            }
            let kind = if force {
                ExitKind::Stalemate
            } else {
                ExitKind::Wipe
            };
            self.mark_defeated_kind(side, kind, b);
            defeated.push(side);
            let neutrals = neutral_buildings_for(b, rules, meta, side);
            b.eliminate_skirmish_owner(side, &neutrals);
            life = scan_life(b, rules, meta);
        }

        if self.should_end(b) {
            if self.savour_ticks == 0 {
                self.finish(b);
            } else {
                self.decision = Some(Decision {
                    result: self.end_result(b),
                    at: b.tick_count(),
                    defeated,
                });
            }
        }
    }

    /// Resign entry for [`super::actions::ExternalActions::resign`].
    /// Redistributes when MP dialog locks allies; then wipes remaining assets.
    pub(super) fn resign(
        &mut self,
        b: &mut Battle,
        rules: Option<&Rules>,
        meta: &HashMap<u32, UnitMeta>,
        side: u8,
    ) -> bool {
        if self.seats.is_empty() || !b.skirmish_configured() || b.winner().is_some() {
            return false;
        }
        if self.defeated(side) {
            return false;
        }
        let (plan, ok) = self.players.resign(side);
        if !ok {
            return false;
        }
        self.apply_exit_assets(b, rules, meta, side, &plan);
        // Assets gone → sticky defeat immediately (observe also marks in Players::observe).
        if !side_alive(&scan_life(b, rules, meta), side, self.short_game) {
            self.mark_defeated_kind(side, ExitKind::Resign, b);
        }
        if self.should_end(b) {
            self.finish(b);
        }
        true
    }

    /// Drop / leave entry for [`super::actions::ExternalActions::drop_player`].
    pub(super) fn drop_player(
        &mut self,
        b: &mut Battle,
        rules: Option<&Rules>,
        meta: &HashMap<u32, UnitMeta>,
        side: u8,
    ) -> bool {
        if self.seats.is_empty() || !b.skirmish_configured() || b.winner().is_some() {
            return false;
        }
        if self.defeated(side) {
            return false;
        }
        let (plan, ok) = self.players.drop_player(side);
        if !ok {
            return false;
        }
        self.apply_exit_assets(b, rules, meta, side, &plan);
        if !side_alive(&scan_life(b, rules, meta), side, self.short_game) {
            self.mark_defeated_kind(side, ExitKind::Drop, b);
        }
        if self.should_end(b) {
            self.finish(b);
        }
        true
    }

    /// Observe-game: wipe, resign, defeat, promote observer.
    pub(super) fn observe(
        &mut self,
        b: &mut Battle,
        rules: Option<&Rules>,
        meta: &HashMap<u32, UnitMeta>,
        side: u8,
    ) -> bool {
        if self.seats.is_empty() || !b.skirmish_configured() || b.winner().is_some() {
            return false;
        }
        if !self.players.observe(side) {
            return false;
        }
        let neutrals = neutral_buildings_for(b, rules, meta, side);
        b.eliminate_skirmish_owner(side, &neutrals);
        self.sync_defeated_bit(side);
        if self.should_end(b) {
            self.finish(b);
        }
        true
    }

    /// Stall reconnect: clear dropped and promote observer when still a combatant.
    pub(super) fn reconnect(&mut self, side: u8) -> bool {
        self.players.reconnect(side)
    }

    /// Stalemate activity: a unit left a production queue.
    pub(super) fn note_produce(&mut self) {
        self.players.stalemate_mut().on_produce();
    }

    /// Stalemate activity: a building was placed (`wall` skips the clear).
    pub(super) fn note_place_building(&mut self, wall: bool) {
        self.players.stalemate_mut().on_place_building(wall);
    }

    /// Stalemate activity: a building was destroyed.
    pub(super) fn note_destroy_building(
        &mut self,
        owner_neutral: bool,
        owner_defeated: bool,
        wall: bool,
        insignificant: bool,
        friendly_fire: bool,
    ) {
        self.players.stalemate_mut().on_destroy_building(
            owner_neutral,
            owner_defeated,
            wall,
            insignificant,
            friendly_fire,
        );
    }

    /// Stalemate activity: building ownership flipped away from an ally.
    pub(super) fn note_owner_change(
        &mut self,
        building: bool,
        prev_neutral: bool,
        still_allied: bool,
    ) {
        self.players
            .stalemate_mut()
            .on_owner_change(building, prev_neutral, still_allied);
    }

    pub(super) fn defeated(&self, side: u8) -> bool {
        (side as usize) < SIDE_SLOTS && self.defeated[side as usize]
    }

    fn mark_defeated_kind(&mut self, side: u8, kind: ExitKind, b: &Battle) {
        if (side as usize) >= SIDE_SLOTS || self.defeated[side as usize] {
            return;
        }
        // Sticky bit first so hostility scans exclude this seat.
        self.defeated[side as usize] = true;
        let promote = self.human_hostility_remains(b);
        let _ = self.players.mark_defeated(side, kind, promote);
    }

    fn sync_defeated_bit(&mut self, side: u8) {
        if (side as usize) < SIDE_SLOTS {
            self.defeated[side as usize] = true;
        }
    }

    /// True when an undefeated hostile pair still includes at least one human.
    fn human_hostility_remains(&self, b: &Battle) -> bool {
        for seat in &self.seats {
            if self.defeated(seat.side) {
                continue;
            }
            for other in &self.seats {
                if other.side == seat.side || self.defeated(other.side) {
                    continue;
                }
                if !b.hostile(seat.side, other.side) {
                    continue;
                }
                if seat.cpu == 0 || other.cpu == 0 {
                    return true;
                }
            }
        }
        false
    }

    /// Wipe remaining assets after an optional redistribute plan.
    ///
    /// When locked-ally handoff is armed, on-map units move to the beneficiary and
    /// player-bank credits sync to [`Battle`] for side 0. Residue (incl. limbo on
    /// non-campaign sides) still goes through eliminate.
    fn apply_exit_assets(
        &mut self,
        b: &mut Battle,
        rules: Option<&Rules>,
        meta: &HashMap<u32, UnitMeta>,
        side: u8,
        plan: &RedistributePlan,
    ) {
        if plan.enabled {
            // Donor credits already cleared in Players; keep sim bank in lockstep.
            if side == SIDE_PLAYER {
                b.set_economy(0);
            }
            for i in 0..plan.ally_len as usize {
                let ally = plan.allies[i];
                if ally != SIDE_PLAYER {
                    continue;
                }
                let mut add = plan.credit_each;
                if i == 0 {
                    add = add.saturating_add(plan.credit_rem);
                }
                b.set_economy(b.credits().saturating_add(add));
            }
            let _ = b.skirmish_transfer_assets(side, plan.beneficiary);
        }
        let neutrals = neutral_buildings_for(b, rules, meta, side);
        b.eliminate_skirmish_owner(side, &neutrals);
    }

    fn finish(&mut self, b: &mut Battle) {
        self.collect_scores(b);
        let result = self
            .decision
            .take()
            .map_or_else(|| self.end_result(b), |d| d.result);
        b.finish_skirmish(result);
        for seat in &self.seats {
            if !self.defeated(seat.side) {
                let value = self.players.seat(seat.side).score;
                self.players.add_score(seat.side, b.victory_bonus(value));
            }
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
    for (i, u) in b.units().iter().enumerate() {
        if u.hp <= 0 || (u.side as usize) >= SIDE_SLOTS || b.rocket_aircraft_at(i) {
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
    // An object that searches skip still counts here unless it is insignificant.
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

/// Resolve the stalemate factory gate in one roster pass. Skip map-owned
/// buildings and stop looking up types once a seat has a live producer.
fn factory_owners(
    b: &Battle,
    rules: Option<&Rules>,
    meta: &HashMap<u32, UnitMeta>,
    seats: &[SkirmishSeat],
) -> [bool; SIDE_SLOTS] {
    let mut owners = [false; SIDE_SLOTS];
    if rules.is_none() || seats.is_empty() {
        return owners;
    }
    let mut wanted = [false; SIDE_SLOTS];
    for seat in seats {
        if let Some(slot) = wanted.get_mut(usize::from(seat.side)) {
            *slot = true;
        }
    }
    let mut remaining = seats.len();
    for u in b.units() {
        if u.kind != KIND_BASE || u.hp <= 0 {
            continue;
        }
        let side = usize::from(u.side);
        if side >= SIDE_SLOTS || !wanted[side] || owners[side] {
            continue;
        }
        let Some(t) = techno_of(rules, meta, u.id) else {
            continue;
        };
        if t.construction_yard || !t.factory.is_empty() {
            owners[side] = true;
            remaining -= 1;
            if remaining == 0 {
                break;
            }
        }
    }
    owners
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
    fn factory_gate_tracks_living_producers_by_owner_in_sparse_seat_order() {
        let rules = Rules::new(&sections(&[
            (
                "BuildingTypes",
                &[("0", "YARD"), ("1", "BARRACKS"), ("2", "DEPOT")],
            ),
            ("YARD", &[("Strength", "100"), ("ConstructionYard", "yes")]),
            (
                "BARRACKS",
                &[("Strength", "100"), ("Factory", "InfantryType")],
            ),
            ("DEPOT", &[("Strength", "100")]),
        ]));
        let seats = [seat(162, 4, 2), seat(0, 3, 0), seat(1, 3, 2), seat(7, 4, 2)];
        let roster = vec![
            u(9, 7, KIND_BASE, 0, 0, 100),
            u(2, 1, KIND_TANK, 1, 0, 100),
            u(3, 0, KIND_BASE, 2, 0, 100),
            u(4, 0, KIND_BASE, 3, 0, 100),
            u(5, 1, KIND_BASE, 4, 0, 0),
            u(6, 3, KIND_BASE, 5, 0, 100),
            u(7, 162, KIND_BASE, 6, 0, 100),
            u(8, 7, KIND_BASE, 7, 0, 100),
        ];
        let m = meta(&[
            (2, "YARD"),
            (3, "YARD"),
            (4, "BARRACKS"),
            (5, "YARD"),
            (6, "YARD"),
            (7, "BARRACKS"),
            (8, "DEPOT"),
        ]);
        let b = Battle::new(8, 1, roster, open(8, 1));
        let actual = factory_owners(&b, Some(&rules), &m, &seats);
        let mut expected = [false; SIDE_SLOTS];
        expected[0] = true;
        expected[162] = true;
        assert_eq!(actual, expected);
        // The yard alone and a pure producer both count, even with their
        // seats in the reverse order to the unit roster.
        let single = meta(&[(3, "YARD"), (7, "BARRACKS")]);
        assert_eq!(
            factory_owners(&b, Some(&rules), &single, &seats[..2]),
            expected
        );
        assert_eq!(factory_owners(&b, None, &m, &seats), [false; SIDE_SLOTS]);
        assert_eq!(
            factory_owners(&b, Some(&rules), &m, &[]),
            [false; SIDE_SLOTS]
        );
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
    fn announcing_multiple_eliminations_does_not_consume_the_life_ledger() {
        let seats = [seat(0, 0, 0), seat(4, 0, 2), seat(1, 0, 2)];
        let units = vec![
            u(1, 0, KIND_INFANTRY, 0, 0, default_hp(KIND_INFANTRY)),
            u(2, 1, KIND_INFANTRY, 4, 0, 0),
            u(4, 4, KIND_INFANTRY, 8, 0, 0),
        ];
        let mut b = managed(units, &[(0, 0), (1, 0), (4, 0)]);
        let mut s = Settlement::new(&seats, false);
        s.set_savour_delay(90);
        let rules = settle_rules();
        let m = meta(&[(1, "E1"), (2, "E1"), (4, "E1")]);
        s.check(&mut b, Some(&rules), &m);
        assert_eq!(s.announced_defeats(), &[4, 1]);
        let events = s.players_mut().drain_events();
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e, LifeEvent::Defeated { .. }))
                .count(),
            2
        );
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
    fn the_outcome_is_announced_once_and_simulation_continues_for_the_rule_delay() {
        let rules = settle_rules();
        let m = meta(&[(1, "E1"), (2, "E1")]);
        let seats = [seat(0, 0, 0), seat(1, 0, 2)];
        for result in [0u8, 1u8] {
            let units = vec![
                u(1, 0, KIND_INFANTRY, 0, 0, if result == 0 { 100 } else { 0 }),
                u(2, 1, KIND_INFANTRY, 8, 0, if result == 1 { 100 } else { 0 }),
            ];
            let mut b = managed(units, &[(0, 0), (1, 0)]);
            let mut s = Settlement::new(&seats, false);
            s.set_savour_delay(90);
            s.check(&mut b, Some(&rules), &m);
            for step in 0..90 {
                assert_eq!(s.announcement(), Some(result));
                assert_eq!(b.tick_count(), step);
                assert_eq!(b.winner(), None);
                s.check(&mut b, Some(&rules), &m);
                s.complete_if_due(&mut b);
                b.tick();
                s.complete_if_due(&mut b);
            }
            assert_eq!(s.announcement(), None);
            assert_eq!(b.tick_count(), 90);
            assert_eq!(b.winner(), Some(result));
        }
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

    #[test]
    fn resign_wipes_and_marks_defeated() {
        let rules = settle_rules();
        let units = vec![
            u(1, 0, KIND_INFANTRY, 0, 0, default_hp(KIND_INFANTRY)),
            u(2, 1, KIND_INFANTRY, 8, 0, default_hp(KIND_INFANTRY)),
        ];
        let m = meta(&[(1, "E1"), (2, "E1")]);
        let seats = [seat(0, 0, 0), seat(1, 0, 2)];
        let mut b = managed(units, &[(0, 0), (1, 0)]);
        let mut s = Settlement::new(&seats, false);
        assert!(s.resign(&mut b, Some(&rules), &m, 1));
        assert!(s.defeated(1));
        assert!(s.players().seat(1).resigned);
        assert_eq!(b.winner(), Some(SIDE_PLAYER));
    }

    #[test]
    fn observe_promotes_observer_and_ends_solo() {
        let rules = settle_rules();
        let units = vec![
            u(1, 0, KIND_INFANTRY, 0, 0, default_hp(KIND_INFANTRY)),
            u(2, 1, KIND_INFANTRY, 8, 0, default_hp(KIND_INFANTRY)),
        ];
        let m = meta(&[(1, "E1"), (2, "E1")]);
        let seats = [seat(0, 0, 0), seat(1, 0, 2)];
        let mut b = managed(units, &[(0, 0), (1, 0)]);
        let mut s = Settlement::new(&seats, false);
        assert!(s.observe(&mut b, Some(&rules), &m, 1));
        assert!(s.defeated(1));
        assert!(s.players().seat(1).observer);
        assert_eq!(b.winner(), Some(SIDE_PLAYER));
    }

    #[test]
    fn drop_then_reconnect_clears_dropped() {
        let rules = settle_rules();
        let units = vec![
            u(1, 0, KIND_INFANTRY, 0, 0, default_hp(KIND_INFANTRY)),
            u(2, 1, KIND_INFANTRY, 4, 0, default_hp(KIND_INFANTRY)),
            u(4, 4, KIND_INFANTRY, 8, 0, default_hp(KIND_INFANTRY)),
        ];
        let m = meta(&[(1, "E1"), (2, "E1"), (4, "E1")]);
        let seats = [seat(0, 0, 0), seat(1, 0, 0), seat(4, 0, 2)];
        let mut b = managed(units, &[(0, 0), (1, 0), (4, 0)]);
        let mut s = Settlement::new(&seats, false);
        assert!(s.drop_player(&mut b, Some(&rules), &m, 1));
        assert!(s.players().seat(1).dropped || s.defeated(1));
        // Reconnect after leave: sticky defeat / observer, dropped cleared.
        if s.players().seat(1).dropped {
            assert!(s.reconnect(1));
            assert!(!s.players().seat(1).dropped);
        }
        assert!(s.defeated(1) || s.players().seat(1).observer);
    }

    #[test]
    fn factory_income_on_warning_tick_preserves_warning_and_resets_grace() {
        let rules = settle_rules();
        let units = vec![
            u(1, 0, KIND_BASE, 0, 0, 1000),
            u(2, 1, KIND_BASE, 8, 0, 400),
        ];
        let m = meta(&[(1, "GACNST"), (2, "GAPILL")]);
        let seats = [seat(0, 0, 0), seat(1, 0, 2)];
        let mut b = managed(units, &[(0, 0), (1, 0)]);
        let mut s = Settlement::new(&seats, false);
        b.set_economy(100);
        s.players_mut().stalemate_mut().countdown = 3;
        s.check(&mut b, Some(&rules), &m);
        assert_eq!(s.players().stalemate().countdown_ticks(), 2);

        // Spending by the producer and income for a seat without a factory
        // must both leave the countdown running.
        b.tick();
        b.set_economy(75);
        s.players_mut().set_credits(1, 50);
        s.check(&mut b, Some(&rules), &m);
        assert_eq!(s.players().stalemate().countdown_ticks(), 1);
        assert!(s.players_mut().drain_events().is_empty());

        b.tick();
        b.set_economy(76);
        s.check(&mut b, Some(&rules), &m);
        assert_eq!(
            s.players_mut().drain_events(),
            &[LifeEvent::StalemateWarning]
        );
        assert!(!s.players().stalemate().is_stale());
        assert_eq!(
            s.players().stalemate().countdown_ticks(),
            STALEMATE_GRACE_TICKS
        );
        assert!(b.winner().is_none());
    }

    #[test]
    fn ai_income_with_a_yard_prevents_force_defeat_on_the_last_tick() {
        let rules = settle_rules();
        let units = vec![
            u(1, 0, KIND_BASE, 0, 0, 400),
            u(2, 1, KIND_BASE, 8, 0, 1000),
        ];
        let m = meta(&[(1, "GAPILL"), (2, "GACNST")]);
        let seats = [seat(1, 0, 2), seat(0, 0, 0)];
        let mut b = managed(units, &[(0, 0), (1, 0)]);
        let mut s = Settlement::new(&seats, false);
        s.players_mut().set_credits(1, 100);
        s.players_mut().stalemate_mut().countdown = 1;
        s.check(&mut b, Some(&rules), &m);
        assert!(s.players().stalemate().is_stale());
        s.players_mut().clear_events();

        b.tick();
        s.players_mut().stalemate_mut().countdown = 1;
        s.players_mut().set_credits(1, 101);
        s.check(&mut b, Some(&rules), &m);
        assert!(!s.players().stalemate().is_stale());
        assert!(!s.defeated(0) && !s.defeated(1));
        assert!(b.winner().is_none());
        assert!(s.players_mut().drain_events().is_empty());
    }

    #[test]
    fn stalemate_force_defeats_on_zero_countdown() {
        let rules = settle_rules();
        let units = vec![
            u(1, 0, KIND_INFANTRY, 0, 0, default_hp(KIND_INFANTRY)),
            u(2, 1, KIND_INFANTRY, 8, 0, default_hp(KIND_INFANTRY)),
        ];
        let m = meta(&[(1, "E1"), (2, "E1")]);
        let seats = [seat(0, 0, 0), seat(1, 0, 2)];
        let mut b = managed(units, &[(0, 0), (1, 0)]);
        let mut s = Settlement::new(&seats, false);
        s.players_mut().stalemate_mut().stale = true;
        s.players_mut().stalemate_mut().countdown = 0;
        s.check(&mut b, Some(&rules), &m);
        assert!(s.defeated(0) && s.defeated(1));
        assert!(b.winner().is_some());
    }

    #[test]
    fn seat_team_not_collapsed_into_side() {
        let seats = [seat(0, 7, 0), seat(4, 7, 2)];
        let s = Settlement::new(&seats, false);
        assert_eq!(s.players().seat(0).team, 7);
        assert_eq!(s.players().seat(4).team, 7);
        assert_eq!(s.players().seat(0).cpu, 0);
        assert_eq!(s.players().seat(4).cpu, 2);
        assert_ne!(0, 4, "side identity stays distinct from shared team");
    }
}
