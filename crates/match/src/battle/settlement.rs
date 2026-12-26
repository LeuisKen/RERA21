//! Local skirmish win/loss for explicit multi-seat matches.
//! Not used for campaign / legacy 0/1.
//!
//! Owns wipe cadence, sticky defeats, and player lifecycle entry points
//! (resign / drop / observe / reconnect / stalemate). Seat `side` and `team`
//! stay independent — team is never used as a side alias.

#[path = "players.rs"]
mod players;

pub use players::{ExitKind, LifeEvent};
pub(super) use players::{Players, RedistributePlan};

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
        if !force && tick != 0 && !tick.is_multiple_of(SETTLE_INTERVAL) {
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
mod tests;
